//! The island in the page: a Blitz custom widget in an `<object>` element
//! that draws the worker's last frame and passes its input events on.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyrender::{RenderContext, Scene};
use blitz_dom::Widget;
use blitz_dom::node::{ComputedStyles, TextInk};
use blitz_traits::events::UiEvent;
use blitz_traits::shell::{ColorScheme, ShellProvider, Viewport};
use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::dioxus_html::geometry::PixelsRect;
use dioxus_native::prelude::*;
use futures::StreamExt as _;

use super::worker::{IslandControl, IslandFrame, IslandUpdate, spawn_island};
use super::{IslandLook, IslandTarget, MockBlock, MockCause, MockPayload, TargetAction};
use crate::{Images, Picker};

/// The width an island is laid out at before its element is first
/// painted, and the height `vh` units refer to: the user's screen, in
/// logical px.
const FIRST_WIDTH: u32 = 640;
const WINDOW_HEIGHT: u32 = 832;

/// What the widget and the handle share on the window's thread.
struct Shared {
    /// `None` once the component that started the island has gone, which
    /// ended its worker.
    control: Option<IslandControl>,
    frame: Option<IslandFrame>,
    /// The element's width, the height of the box it fills if it fills
    /// one, and the scale, as last sent to the worker.
    size: (u32, Option<u32>, f32),
}

/// One island, as the screen that shows it holds it. Cheap to copy.
#[derive(Clone, Copy, PartialEq)]
pub struct IslandHandle {
    shared: CopyValue<Rc<RefCell<Shared>>>,
    /// The island's content height in CSS px; 0 until its first frame.
    height: Signal<f32>,
    /// Bumped on every frame, so a hint mode re-reads the targets.
    generation: Signal<u64>,
    stopped: Signal<Option<String>>,
    mounted: Signal<Option<Rc<MountedData>>>,
    /// What holds the island's focus, as of its last frame.
    focused: Signal<Option<TargetAction>>,
    /// Counts the frames in which the reader pressed in the island.
    presses: Signal<u64>,
}

/// Where what an island's script sends goes (`rho.send`), with what made
/// it send it: `None` for an island that may not talk back, whose words
/// are dropped.
pub type Said = Option<Box<dyn FnMut(MockPayload, MockCause)>>;

/// Starts an island, once, for the component calling it, in the
/// [`IslandLook`] the app provides as a context, its images drawn from
/// the app's [`Images`] context, its words going to `said`. The island lives as
/// long as the component: when the component leaves the page, the island's
/// worker ends, its script with it, and the same block shown again starts
/// afresh from its source.
pub fn use_island(block: impl FnOnce() -> MockBlock, said: impl FnOnce() -> Said) -> IslandHandle {
    let handle = use_hook(|| {
        let shell = try_consume_context::<Arc<dyn ShellProvider>>();
        let look = consume_context::<IslandLook>();
        let images = consume_context::<Images>();
        let viewport = Viewport::new(FIRST_WIDTH, WINDOW_HEIGHT, 1.0, ColorScheme::Dark);
        let (control, mut updates) = spawn_island(block(), viewport, look, images);
        let mut said = said();
        let shared = Rc::new(RefCell::new(Shared {
            control: Some(control),
            frame: None,
            size: (FIRST_WIDTH, None, 1.0),
        }));
        let mut height = Signal::new(0.0f32);
        let mut generation = Signal::new(0u64);
        let mut stopped = Signal::new(None);
        let mut focused = Signal::new(None);
        let mut presses = Signal::new(0u64);
        let from_worker = shared.clone();
        spawn(async move {
            while let Some(update) = updates.next().await {
                match update {
                    IslandUpdate::Frame(frame) => {
                        if *height.peek() != frame.height {
                            height.set(frame.height);
                        }
                        generation.set(frame.generation);
                        if *focused.peek() != frame.focused {
                            focused.set(frame.focused);
                        }
                        if frame.pressed {
                            *presses.write() += 1;
                        }
                        from_worker.borrow_mut().frame = Some(frame);
                        if let Some(shell) = &shell {
                            shell.request_redraw();
                        }
                    }
                    IslandUpdate::Said(payload, cause) => {
                        if let Some(said) = &mut said {
                            said(payload, cause);
                        }
                    }
                    IslandUpdate::Stopped(reason) => {
                        // Its last frame stays, to be read; nothing in it
                        // can be picked.
                        if let Some(frame) = &mut from_worker.borrow_mut().frame {
                            frame.targets.clear();
                        }
                        focused.set(None);
                        stopped.set(Some(reason));
                    }
                }
            }
        });
        IslandHandle {
            shared: CopyValue::new(shared),
            height,
            generation,
            stopped,
            mounted: Signal::new(None),
            focused,
            presses,
        }
    });
    use_drop(move || {
        let shared = handle.shared.peek().clone();
        shared.borrow_mut().control = None;
    });
    handle
}

impl IslandHandle {
    /// What a reader can act on in the island, with rects relative to its
    /// element in CSS px. Reading it follows the island's frames.
    pub fn targets(&self) -> Vec<IslandTarget> {
        let _ = (self.generation)();
        let shared = self.shared.read().clone();
        let shared = shared.borrow();
        shared
            .frame
            .as_ref()
            .map(|frame| frame.targets.clone())
            .unwrap_or_default()
    }

    /// Activates target `index` of [`IslandHandle::targets`]: presses it,
    /// or puts the island's focus in a field.
    pub fn activate(&self, index: usize) {
        let shared = self.shared.read().clone();
        let shared = shared.borrow();
        let Some(frame) = &shared.frame else {
            return;
        };
        if index < frame.targets.len()
            && let Some(control) = &shared.control
        {
            control.activate(frame.generation, index);
        }
    }

    /// What holds the island's focus, as of its last frame: a field
    /// ([`TargetAction::Focus`]) or a control to press.
    pub fn focused(&self) -> Option<TargetAction> {
        (self.focused)()
    }

    /// [`IslandHandle::focused`], without following it.
    pub fn focused_now(&self) -> Option<TargetAction> {
        *self.focused.peek()
    }

    /// Counts the frames in which the reader pressed in the island, by a
    /// click or a pick; reading it follows them.
    pub fn presses(&self) -> u64 {
        (self.presses)()
    }

    /// Presses the control that holds the island's focus.
    pub fn press(&self) {
        if let Some(control) = &self.shared.read().borrow().control {
            control.press();
        }
    }

    /// Nothing in the island holds the focus any more.
    pub fn blur(&self) {
        if let Some(control) = &self.shared.read().borrow().control {
            control.blur();
        }
    }

    /// Whether the island's element is in the window yet. Reading it
    /// follows it.
    pub fn mounted(&self) -> bool {
        self.mounted.read().is_some()
    }

    /// The keys go to the island: its element takes the window's focus,
    /// and the island's own focus gets what is typed.
    pub fn take_keys(&self) {
        if let Some(element) = self.mounted.peek().clone() {
            spawn(async move {
                let _ = element.set_focus(true).await;
            });
        }
    }

    /// Where the island's element is in the window, once it is mounted.
    pub(crate) async fn client_rect(&self) -> Option<PixelsRect> {
        let element = self.mounted.peek().clone()?;
        element.get_client_rect().await.ok()
    }

    /// The island's content height in CSS px, 0 until its first frame.
    /// Reading it follows it.
    pub fn height(&self) -> f32 {
        (self.height)()
    }

    /// Why the island was dropped, once it was.
    pub fn stopped(&self) -> Option<String> {
        (self.stopped)()
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct IslandProps {
    pub island: IslandHandle,
    /// The island took the DOM focus: the keys reach it now, past the
    /// screen's own.
    #[props(default)]
    pub onfocus: EventHandler<FocusEvent>,
    /// The island gave the focus up.
    #[props(default)]
    pub onblur: EventHandler<FocusEvent>,
    /// The island fills the box it is in, as a page does a window: laid
    /// out at the box's size, `vh` its height, scrolled by the wheel
    /// inside it. Otherwise it is as tall as its content.
    #[props(default)]
    pub fills: bool,
}

/// The island in the page; once dropped, its last frame with the reason
/// on a line under it (class `rho-island-stopped`).
#[component]
pub fn Island(props: IslandProps) -> Element {
    let IslandProps {
        island,
        onfocus,
        onblur,
        fills,
    } = props;
    let mut mounted = island.mounted;
    // Blitz takes the widget out of the attribute once, as the element
    // mounts.
    let widget = use_hook(|| {
        CustomWidgetAttr::new(IslandWidget {
            shared: island.shared.read().clone(),
            fills,
        })
    });
    // Its targets can be picked by keys where the screen has a picker.
    let picker = use_hook(|| {
        let picker = try_consume_context::<Picker>();
        if let Some(picker) = picker {
            picker.add(island);
        }
        picker
    });
    use_drop(move || {
        if let Some(picker) = picker {
            picker.remove(island);
        }
    });
    let stopped = (island.stopped)();
    let tabindex = if stopped.is_none() { "0" } else { "-1" };
    // A filling island is as tall as its box, otherwise as its content.
    let object_height = if fills {
        "100%".to_owned()
    } else {
        format!("{}px", (island.height)())
    };
    let labels = picker.map_or_else(Vec::new, |picker| picker.labels_on(island));
    rsx! {
        div { class: "rho-island", style: if fills { "height: 100%;" },
            object {
                style: "display: block; width: 100%; height: {object_height};",
                tabindex,
                "data": widget,
                onmounted: move |event: MountedEvent| mounted.set(Some(event.data())),
                onfocus: move |event| onfocus.call(event),
                onblur: move |event| onblur.call(event),
            }
            if let Some(reason) = stopped {
                div { class: "rho-island-stopped", "{reason}" }
            }
            for label in labels {
                span {
                    class: "rho-island-label",
                    style: "left: {label.rect.x}px; top: {label.rect.y}px;",
                    b { "{label.typed}" }
                    "{label.rest}"
                }
            }
        }
    }
}

struct IslandWidget {
    shared: Rc<RefCell<Shared>>,
    fills: bool,
}

impl Widget for IslandWidget {
    fn handle_event(&mut self, event: &UiEvent) {
        if let Some(control) = &self.shared.borrow().control {
            control.event(event.clone());
        }
    }

    fn takes_wheel(&self) -> bool {
        self.fills
    }

    fn paint(
        &mut self,
        _render_ctx: &mut dyn RenderContext,
        _styles: &ComputedStyles,
        _ink: &dyn TextInk,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Arc<Scene> {
        let mut shared = self.shared.borrow_mut();
        let size = (width, self.fills.then_some(height), scale as f32);
        if shared.size != size {
            shared.size = size;
            if let Some(control) = &shared.control {
                control.resize(size.0, size.1, size.2);
            }
        }
        shared
            .frame
            .as_ref()
            .map(|frame| frame.scene.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::island::worker::{ONE_TEST_AT_A_TIME, RUNNING};

    #[derive(Clone, Copy)]
    struct Shown(Signal<bool>);

    #[allow(non_snake_case)]
    fn App() -> Element {
        use_context_provider(|| {
            IslandLook::new(
                blitz_dom::FontContext::default(),
                "Rho Font",
                400,
                ":root {}",
            )
        });
        use_context_provider(Images::default);
        let Shown(shown) = use_context_provider(|| Shown(Signal::new(true)));
        rsx! {
            if shown() {
                Probe {}
            }
        }
    }

    /// A script that never ends of itself, kept going by its timer.
    #[allow(non_snake_case)]
    fn Probe() -> Element {
        let _ = use_island(
            || MockBlock {
                source: "setInterval(() => rho.send(1), 10)".into(),
                images: Default::default(),
            },
            || None,
        );
        rsx! { div {} }
    }

    fn running_within(limit: Duration, want: u64) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if RUNNING.load(std::sync::atomic::Ordering::SeqCst) == want {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// The island's worker runs while its component is in the page and
    /// ends, script and timers with it, the moment the component leaves:
    /// a hidden island is not kept running.
    #[test]
    fn an_island_ends_when_its_component_leaves_the_page() {
        let _alone = ONE_TEST_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut dom = VirtualDom::new(App);
        dom.rebuild_in_place();
        assert!(running_within(Duration::from_secs(5), 1), "it runs");
        let Shown(mut shown) = dom.in_scope(ScopeId::APP, consume_context);
        dom.in_runtime(|| shown.set(false));
        dom.render_immediate_to_vec();
        assert!(
            running_within(Duration::from_secs(1), 0),
            "its worker is gone"
        );
        dom.in_runtime(|| shown.set(true));
        dom.render_immediate_to_vec();
        assert!(
            running_within(Duration::from_secs(5), 1),
            "shown again, it starts afresh"
        );
    }
}
