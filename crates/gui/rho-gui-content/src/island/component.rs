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
use super::{HtmlBlock, IslandLook, IslandPicker, IslandTarget, TargetAction};

/// The width an island is laid out at before its element is first
/// painted, and the height `vh` units refer to: the user's screen, in
/// logical px.
const FIRST_WIDTH: u32 = 640;
const WINDOW_HEIGHT: u32 = 832;

/// What the widget and the handle share on the window's thread.
struct Shared {
    control: IslandControl,
    frame: Option<IslandFrame>,
    /// The element's width in device px and scale, as last sent.
    size: (u32, f32),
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

/// Starts an island, once, for the component calling it, in the
/// [`IslandLook`] the app provides as a context.
pub fn use_island(block: impl FnOnce() -> HtmlBlock) -> IslandHandle {
    use_hook(|| {
        let shell = try_consume_context::<Arc<dyn ShellProvider>>();
        let look = consume_context::<IslandLook>();
        let viewport = Viewport::new(FIRST_WIDTH, WINDOW_HEIGHT, 1.0, ColorScheme::Dark);
        let (control, mut updates) = spawn_island(block(), viewport, look);
        let shared = Rc::new(RefCell::new(Shared {
            control,
            frame: None,
            size: (FIRST_WIDTH, 1.0),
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
    })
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
        if index < frame.targets.len() {
            shared.control.activate(frame.generation, index);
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
        self.shared.read().borrow().control.press();
    }

    /// Nothing in the island holds the focus any more.
    pub fn blur(&self) {
        self.shared.read().borrow().control.blur();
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
    pub(super) async fn client_rect(&self) -> Option<PixelsRect> {
        let element = self.mounted.peek().clone()?;
        element.get_client_rect().await.ok()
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
}

/// The island in the page; once dropped, its last frame with the reason
/// on a line under it (class `rho-island-stopped`).
#[component]
pub fn Island(props: IslandProps) -> Element {
    let IslandProps {
        island,
        onfocus,
        onblur,
    } = props;
    let mut mounted = island.mounted;
    // Blitz takes the widget out of the attribute once, as the element
    // mounts.
    let widget = use_hook(|| {
        CustomWidgetAttr::new(IslandWidget {
            shared: island.shared.read().clone(),
        })
    });
    // Its targets can be picked by keys where the screen has a picker.
    let picker = use_hook(|| {
        let picker = try_consume_context::<IslandPicker>();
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
    let height = (island.height)();
    let labels = picker.map_or_else(Vec::new, |picker| picker.labels_on(island));
    rsx! {
        div { class: "rho-island",
            object {
                style: "display: block; width: 100%; height: {height}px;",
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
}

impl Widget for IslandWidget {
    fn handle_event(&mut self, event: &UiEvent) {
        self.shared.borrow().control.event(event.clone());
    }

    fn paint(
        &mut self,
        _render_ctx: &mut dyn RenderContext,
        _styles: &ComputedStyles,
        _ink: &dyn TextInk,
        width: u32,
        _height: u32,
        scale: f64,
    ) -> Arc<Scene> {
        let mut shared = self.shared.borrow_mut();
        let size = (width, scale as f32);
        if shared.size != size {
            shared.size = size;
            shared.control.resize(width, scale as f32);
        }
        shared
            .frame
            .as_ref()
            .map(|frame| frame.scene.clone())
            .unwrap_or_default()
    }
}
