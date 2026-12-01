//! The live view of a page: Chrome's surfaces as they arrive, and the
//! user's keys, clicks and wheel sent to the site.
//!
//! Input the page cannot take yet (its tab is still being brought to the
//! window) waits in a [`QueuedInput`] and replays in order once the page
//! is painted, or is dropped when another page took the window meanwhile.
//!
//! The page shares the window's clipboard: a paste chord waits for the
//! window's clipboard, which is offered to Chrome first, so the site pastes
//! what the user copied anywhere; keys typed meanwhile follow it in order. What
//! the window's input method composes goes to the site as composed text.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyrender::{AntiAliasing, PaintScene as _, Scene};
use blitz_dom::Widget;
use blitz_traits::events::{
    BlitzImeEvent, BlitzKeyEvent, BlitzWheelDelta, MouseEventButton, UiEvent,
};
use blitz_traits::shell::ClipboardRequest;
use dioxus_native::prelude::*;
use keyboard_types::{Code, Modifiers};
use kurbo::{Affine, Rect};
use peniko::{Fill, ImageBrush, ImageQuality};
use rho_browser::browser::{Browser, Pixels};
use rho_browser::{InputReplayState, PageId, QueuedInput, QueuedInputEvent};
use rho_browser_wayland::{
    Composed, PointerAxisDirection, PointerAxisFrame, PointerAxisSource, SceneNode,
};
use rho_gui_frame::Mode;

use super::Browsing;
use crate::keys::evdev;
use crate::place::PaintTimes;

/// The pixels a wheel line moves, as libinput counts a wheel click.
const LINE: f64 = 15.0;

/// Whether `key` pastes in a site: `ctrl-v`, `ctrl-shift-v` or
/// `shift-insert`, where the keys are.
fn is_paste(key: &BlitzKeyEvent) -> bool {
    let chord = key.modifiers & (Modifiers::CONTROL | Modifiers::SHIFT | Modifiers::ALT);
    match key.code {
        Code::KeyV => chord == Modifiers::CONTROL || chord == Modifiers::CONTROL | Modifiers::SHIFT,
        Code::Insert => chord == Modifiers::SHIFT,
        _ => false,
    }
}

/// How long a paste chord waits for the window's clipboard before the
/// next key gives up on it.
const PASTE_PATIENCE: Duration = Duration::from_secs(1);

/// A key pressed (`true`) or let go, by its evdev code.
type KeyStroke = (u32, bool);

/// A paste chord held back until the window's clipboard answers, and the
/// keys typed meanwhile, held behind it in order.
struct Paste {
    request: ClipboardRequest,
    asked: Instant,
    keys: Vec<KeyStroke>,
}

/// The paste a page waits on, if any.
#[derive(Default)]
struct Pasting(Option<Paste>);

impl Pasting {
    /// Holds the chord `keycode` until `request` is answered.
    fn ask(&mut self, request: ClipboardRequest, keycode: u32, now: Instant) {
        self.0 = Some(Paste {
            request,
            asked: now,
            keys: vec![(keycode, true)],
        });
    }

    /// The keys to send for `key`: none while a paste waits, which holds
    /// it; all held, then it, once the paste waited too long; else it.
    fn key(&mut self, key: KeyStroke, now: Instant) -> Vec<KeyStroke> {
        let Some(paste) = &mut self.0 else {
            return vec![key];
        };
        paste.keys.push(key);
        if now.duration_since(paste.asked) < PASTE_PATIENCE {
            return Vec::new();
        }
        self.0.take().map(|paste| paste.keys).unwrap_or_default()
    }

    /// The keys held behind the paste `request` answers, if it is the one
    /// waited on.
    fn answer(&mut self, request: Option<ClipboardRequest>) -> Option<Vec<KeyStroke>> {
        let paste = self.0.take_if(|paste| request == Some(paste.request))?;
        Some(paste.keys)
    }

    fn request(&self) -> Option<ClipboardRequest> {
        self.0.as_ref().map(|paste| paste.request)
    }
}

/// What the site holds from this screen, and what waits for it.
pub(crate) struct Guest {
    page: PageId,
    keys: HashSet<u32>,
    buttons: HashSet<u32>,
    queued: Option<QueuedInput>,
    pointer: (f64, f64),
}

impl Guest {
    pub(crate) fn new(page: PageId) -> Self {
        Self {
            page,
            keys: HashSet::new(),
            buttons: HashSet::new(),
            queued: None,
            pointer: (0.0, 0.0),
        }
    }

    /// Lets go of every key the site holds from this screen.
    pub(crate) fn release_keys(&mut self, browser: &Browser) {
        for keycode in self.keys.drain() {
            browser.key(self.page, keycode, false);
        }
    }

    /// Lets go of everything: the window lost the keyboard.
    fn release_input(&mut self, browser: &Browser) {
        self.queued = None;
        self.release_keys(browser);
        for button in self.buttons.drain() {
            browser.pointer_button(self.page, button, false);
        }
    }

    fn queue(&mut self, generation: u64, event: QueuedInputEvent) {
        if self
            .queued
            .as_ref()
            .is_none_or(|queued| queued.generation != generation)
        {
            self.queued = Some(QueuedInput {
                generation,
                events: Vec::new(),
            });
        }
        if self
            .queued
            .as_mut()
            .is_some_and(|queued| queued.push(event).is_err())
        {
            self.queued = None;
        }
    }

    /// Queues `event` when the page cannot take it now, taking the window
    /// for it if need be. Answers whether it was queued (or dropped).
    fn wait(&mut self, browser: &mut Browser, event: QueuedInputEvent) -> bool {
        if self.queued.is_none() && browser.presents(self.page) {
            return false;
        }
        if let Some(generation) = self
            .queued
            .as_ref()
            .map(|queued| queued.generation)
            .or_else(|| browser.claim_for_input(self.page))
        {
            self.queue(generation, event);
        }
        true
    }

    fn key_down(&mut self, browser: &mut Browser, keycode: u32) {
        if self.keys.contains(&keycode) {
            return;
        }
        let event = QueuedInputEvent::Key {
            keycode,
            pressed: true,
        };
        if !self.wait(browser, event) && browser.key(self.page, keycode, true) {
            self.keys.insert(keycode);
        }
    }

    fn key_up(&mut self, browser: &Browser, keycode: u32) {
        if let Some(queued) = &mut self.queued {
            match queued.record_key_release(keycode) {
                Ok(true) => return,
                Ok(false) => {}
                Err(_) => {
                    self.queued = None;
                    return;
                }
            }
        }
        if self.keys.remove(&keycode) {
            browser.key(self.page, keycode, false);
        }
    }

    fn motion(&mut self, browser: &Browser, position: (f64, f64)) {
        self.pointer = position;
        if let Some(generation) = self.queued.as_ref().map(|queued| queued.generation) {
            return self.queue(generation, QueuedInputEvent::Motion { position });
        }
        browser.pointer_motion(self.page, position.0, position.1);
    }

    fn button_down(&mut self, browser: &mut Browser, button: u32, position: (f64, f64)) {
        self.pointer = position;
        let event = QueuedInputEvent::Button {
            position,
            button,
            pressed: true,
        };
        if self.wait(browser, event) {
            return;
        }
        browser.pointer_motion(self.page, position.0, position.1);
        if browser.pointer_button(self.page, button, true) {
            self.buttons.insert(button);
        }
    }

    fn button_up(&mut self, browser: &Browser, button: u32, position: (f64, f64)) {
        if let Some(queued) = &mut self.queued {
            match queued.record_release(button, position) {
                Ok(true) => return,
                Ok(false) => {}
                Err(_) => {
                    self.queued = None;
                    return;
                }
            }
        }
        if self.buttons.remove(&button) {
            browser.pointer_button(self.page, button, false);
        }
    }

    fn axis(&mut self, browser: &mut Browser, position: (f64, f64), frame: PointerAxisFrame) {
        self.pointer = position;
        if self.wait(browser, QueuedInputEvent::Axis { position, frame }) {
            return;
        }
        browser.pointer_motion(self.page, position.0, position.1);
        browser.pointer_axis(self.page, frame);
    }

    fn leave(&mut self, browser: &Browser) {
        if let Some(generation) = self.queued.as_ref().map(|queued| queued.generation) {
            return self.queue(generation, QueuedInputEvent::Leave);
        }
        browser.pointer_leave(self.page);
    }

    /// Input that waited replays once the page is painted.
    fn replay(&mut self, browser: &Browser) {
        let Some(generation) = self.queued.as_ref().map(|queued| queued.generation) else {
            return;
        };
        match browser.replay(self.page, generation) {
            InputReplayState::Waiting => {}
            InputReplayState::Cancel => self.queued = None,
            InputReplayState::Ready => {
                let queued = self.queued.take().expect("checked above");
                for event in queued.events {
                    self.replay_one(browser, event);
                }
            }
        }
    }

    fn replay_one(&mut self, browser: &Browser, event: QueuedInputEvent) {
        let page = self.page;
        match event {
            QueuedInputEvent::Motion { position } => {
                browser.pointer_motion(page, position.0, position.1);
            }
            QueuedInputEvent::Button {
                position,
                button,
                pressed,
            } => {
                browser.pointer_motion(page, position.0, position.1);
                if pressed {
                    if browser.pointer_button(page, button, true) {
                        self.buttons.insert(button);
                    }
                } else if self.buttons.remove(&button) {
                    browser.pointer_button(page, button, false);
                }
            }
            QueuedInputEvent::Axis { position, frame } => {
                browser.pointer_motion(page, position.0, position.1);
                browser.pointer_axis(page, frame);
            }
            QueuedInputEvent::Leave => browser.pointer_leave(page),
            // No pinch reaches a Blitz window.
            QueuedInputEvent::Pinch { .. } => {}
            QueuedInputEvent::Key { keycode, pressed } => {
                if pressed {
                    if !self.keys.contains(&keycode) && browser.key(page, keycode, true) {
                        self.keys.insert(keycode);
                    }
                } else if self.keys.remove(&keycode) {
                    browser.key(page, keycode, false);
                }
            }
        }
    }
}

/// evdev's buttons.
fn button_code(button: MouseEventButton) -> Option<u32> {
    match button {
        MouseEventButton::Main => Some(0x110),
        MouseEventButton::Secondary => Some(0x111),
        MouseEventButton::Auxiliary => Some(0x112),
        MouseEventButton::Fourth | MouseEventButton::Fifth => None,
    }
}

/// A wheel turn as a Wayland axis frame: a wheel's lines as clicks of
/// 120ths, a touchpad's pixels as a continuous scroll. Both point the way
/// Wayland does, down and right positive.
fn axis_frame(delta: BlitzWheelDelta, time: u32) -> PointerAxisFrame {
    let (source, value, v120) = match delta {
        BlitzWheelDelta::Lines(x, y) => (
            PointerAxisSource::Wheel,
            (-x * LINE, -y * LINE),
            (
                Some((-x * 120.0).round() as i32),
                Some((-y * 120.0).round() as i32),
            ),
        ),
        BlitzWheelDelta::Pixels(x, y) => (PointerAxisSource::Continuous, (-x, -y), (None, None)),
    };
    PointerAxisFrame {
        time,
        source,
        value,
        v120,
        stop: (false, false),
        relative_direction: (
            PointerAxisDirection::Identical,
            PointerAxisDirection::Identical,
        ),
    }
}

/// Where a surface goes, in device pixels, and how its source part of the
/// buffer maps onto it.
fn placement(node: &SceneNode, scale: f64) -> (Rect, Affine) {
    let place = Rect::new(
        node.origin.0 * scale,
        node.origin.1 * scale,
        (node.origin.0 + node.destination.0) * scale,
        (node.origin.1 + node.destination.1) * scale,
    );
    let ((sx, sy), (sw, sh)) = node.source;
    let (sw, sh) = (sw.max(1.0), sh.max(1.0));
    let transform = Affine::translate((place.x0, place.y0))
        * Affine::scale_non_uniform(place.width() / sw, place.height() / sh)
        * Affine::translate((-sx, -sy));
    (place, transform)
}

/// The widget painting a page.
pub struct View {
    browsing: Browsing,
    guest: Rc<RefCell<Guest>>,
    mode: Signal<Mode>,
    paste: Pasting,
    /// Each buffer as an image, made once: the renderer keeps what it
    /// made of an image by the image's identity.
    images: HashMap<u64, (Arc<Vec<u8>>, peniko::ImageData)>,
    started: Instant,
    paint_times: PaintTimes,
}

impl View {
    pub(crate) fn new(browsing: Browsing, guest: Rc<RefCell<Guest>>, mode: Signal<Mode>) -> Self {
        Self {
            browsing,
            guest,
            mode,
            paste: Pasting::default(),
            images: HashMap::new(),
            started: Instant::now(),
            paint_times: PaintTimes::new("page view scene"),
        }
    }

    fn image(&mut self, buffer_id: u64, pixels: &Pixels) -> peniko::ImageData {
        if let Some((bgra, image)) = self.images.get(&buffer_id)
            && Arc::ptr_eq(bgra, &pixels.bgra)
        {
            return image.clone();
        }
        let image = peniko::ImageData {
            data: peniko::Blob::new(pixels.bgra.clone()),
            format: peniko::ImageFormat::Bgra8,
            alpha_type: peniko::ImageAlphaType::Alpha,
            width: pixels.width,
            height: pixels.height,
        };
        self.images
            .insert(buffer_id, (pixels.bgra.clone(), image.clone()));
        image
    }

    fn live(&self) -> bool {
        *self.mode.peek() == Mode::Insert
    }

    /// Sends `keys` to the site, in order.
    fn send(guest: &mut Guest, browser: &mut Browser, keys: Vec<KeyStroke>) {
        for (keycode, pressed) in keys {
            if pressed {
                guest.key_down(browser, keycode);
            } else {
                guest.key_up(browser, keycode);
            }
        }
    }

    fn time(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }
}

impl Widget for View {
    fn paint(
        &mut self,
        _render_ctx: &mut dyn anyrender::RenderContext,
        _styles: &blitz_dom::node::ComputedStyles,
        _ink: &dyn blitz_dom::node::TextInk,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Arc<Scene> {
        let started = Instant::now();
        let mut scene = Scene::new();
        let size = (
            (width as f64 / scale).round() as u32,
            (height as f64 / scale).round() as u32,
        );
        let page = self.guest.borrow().page;
        let nodes = {
            let mut browser = self.browsing.browser.borrow_mut();
            let nodes = browser.paint(page, size, scale as f32);
            self.guest.borrow_mut().replay(&browser);
            nodes
        };
        self.images
            .retain(|buffer_id, _| nodes.iter().any(|(node, _)| node.buffer_id == *buffer_id));
        for (node, pixels) in &nodes {
            let (place, transform) = placement(node, scale);
            let image = self.image(node.buffer_id, pixels);
            let brush = ImageBrush::new(image).with_quality(ImageQuality::Medium);
            let ((sx, sy), (sw, sh)) = node.source;
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &place);
            scene.fill(
                Fill::NonZero,
                transform,
                brush.as_ref(),
                None,
                &Rect::new(sx, sy, sx + sw, sy + sh),
                AntiAliasing::Disabled,
            );
            scene.pop_layer();
        }
        self.paint_times.record(started.elapsed());
        Arc::new(scene)
    }

    /// The wheel goes to the guest.
    fn takes_wheel(&self) -> bool {
        true
    }

    fn handle_event(&mut self, event: &UiEvent) {
        let mut browser = self.browsing.browser.borrow_mut();
        let mut guest = self.guest.borrow_mut();
        match event {
            // Only a key the frame passed on gets here.
            UiEvent::KeyDown(key) if self.live() => {
                if key.is_auto_repeating || key.is_composing {
                    return;
                }
                let Some(keycode) = evdev(key.code) else {
                    return;
                };
                // A paste chord waits for the window's clipboard; with no
                // clipboard to ask, it goes on as it is.
                if self.paste.request().is_none()
                    && is_paste(key)
                    && let Some(request) = self
                        .browsing
                        .shell
                        .as_ref()
                        .and_then(|shell| shell.request_clipboard_text().ok())
                {
                    return self.paste.ask(request, keycode, Instant::now());
                }
                let keys = self.paste.key((keycode, true), Instant::now());
                Self::send(&mut guest, &mut browser, keys);
            }
            UiEvent::KeyUp(key) => {
                let Some(keycode) = evdev(key.code) else {
                    return;
                };
                let keys = self.paste.key((keycode, false), Instant::now());
                Self::send(&mut guest, &mut browser, keys);
            }
            // The window's clipboard answered: Chrome holds it, then the
            // chord pastes it.
            UiEvent::Paste(answer) => {
                let Some(keys) = self.paste.answer(answer.request) else {
                    return;
                };
                if let Some(text) = &answer.text {
                    browser.offer_clipboard(guest.page, text);
                }
                Self::send(&mut guest, &mut browser, keys);
            }
            UiEvent::Ime(ime) if self.live() => {
                let composed = match ime {
                    BlitzImeEvent::Preedit(text, cursor) => Composed::Preedit {
                        text: text.clone(),
                        cursor: *cursor,
                    },
                    BlitzImeEvent::Commit(text) => Composed::Commit(text.clone()),
                    BlitzImeEvent::Disabled => Composed::Preedit {
                        text: String::new(),
                        cursor: None,
                    },
                    BlitzImeEvent::Enabled | BlitzImeEvent::DeleteSurrounding { .. } => return,
                };
                browser.compose(guest.page, composed);
            }
            UiEvent::PointerMove(pointer) => {
                let position = (
                    pointer.coords.client_x as f64,
                    pointer.coords.client_y as f64,
                );
                guest.motion(&browser, position);
            }
            // A click on the page gives it the keyboard again.
            UiEvent::PointerDown(pointer) => {
                let Some(button) = button_code(pointer.button) else {
                    return;
                };
                if !self.live() {
                    self.mode.set(Mode::Insert);
                }
                let position = (
                    pointer.coords.client_x as f64,
                    pointer.coords.client_y as f64,
                );
                guest.button_down(&mut browser, button, position);
            }
            UiEvent::PointerUp(pointer) => {
                if let Some(button) = button_code(pointer.button) {
                    let position = (
                        pointer.coords.client_x as f64,
                        pointer.coords.client_y as f64,
                    );
                    guest.button_up(&browser, button, position);
                }
            }
            UiEvent::PointerLeave(_) => guest.leave(&browser),
            // The wheel scrolls the page in `NOR` too, as the pointer
            // moves over it.
            UiEvent::Wheel(wheel) => {
                let position = guest.pointer;
                let frame = axis_frame(wheel.delta.clone(), self.time());
                guest.axis(&mut browser, position, frame);
            }
            _ => {}
        }
    }

    fn awaits_paste(&self) -> Option<ClipboardRequest> {
        self.paste.request()
    }

    /// The window lost the keyboard: the site is let go of what it held.
    /// Focused, the window's input method composes for the site.
    fn focus_changed(&mut self, focused: bool) -> bool {
        if !focused {
            self.paste = Pasting::default();
            let browser = self.browsing.browser.borrow();
            self.guest.borrow_mut().release_input(&browser);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A popup drawn from the middle of its buffer at twice the scale: the
    /// source corner lands on the destination corner, and the source's far
    /// corner on the destination's.
    #[test]
    fn a_surface_maps_its_source_onto_its_place() {
        let node = SceneNode {
            surface_id: 1,
            buffer_id: 2,
            origin: (10.0, 20.0),
            destination: (100.0, 50.0),
            source: ((40.0, 30.0), (200.0, 100.0)),
        };
        let (place, transform) = placement(&node, 2.0);
        assert_eq!(
            (place.x0, place.y0, place.x1, place.y1),
            (20.0, 40.0, 220.0, 140.0)
        );
        assert_eq!(
            transform * kurbo::Point::new(40.0, 30.0),
            kurbo::Point::new(20.0, 40.0)
        );
        assert_eq!(
            transform * kurbo::Point::new(240.0, 130.0),
            kurbo::Point::new(220.0, 140.0)
        );
    }

    /// Keys typed while a paste waits go after it, in the order typed,
    /// the chord's own release among them; an answer to another request
    /// sends nothing.
    #[test]
    fn keys_typed_while_a_paste_waits_follow_it_in_order() {
        let (v, x, y) = (47, 45, 21);
        let now = Instant::now();
        let mut pasting = Pasting::default();
        assert_eq!(pasting.key((x, true), now), [(x, true)]);
        pasting.ask(ClipboardRequest::next(), v, now);
        let request = pasting.request();
        assert_eq!(pasting.key((x, true), now), []);
        assert_eq!(pasting.key((v, false), now), []);
        assert_eq!(pasting.key((x, false), now), []);
        assert_eq!(pasting.answer(Some(ClipboardRequest::next())), None);
        assert_eq!(pasting.answer(None), None);
        assert_eq!(
            pasting.answer(request),
            Some(vec![(v, true), (x, true), (v, false), (x, false)])
        );
        assert_eq!(pasting.request(), None);
        assert_eq!(pasting.key((y, true), now), [(y, true)]);
    }

    /// A clipboard that never answers holds the keys only so long: the
    /// next key after that sends the chord and all behind it.
    #[test]
    fn a_paste_left_unanswered_lets_its_keys_go_at_the_next_key() {
        let (v, x, y) = (47, 45, 21);
        let now = Instant::now();
        let mut pasting = Pasting::default();
        pasting.ask(ClipboardRequest::next(), v, now);
        let request = pasting.request();
        assert_eq!(pasting.key((x, true), now + PASTE_PATIENCE / 2), []);
        assert_eq!(
            pasting.key((y, true), now + PASTE_PATIENCE),
            [(v, true), (x, true), (y, true)]
        );
        assert_eq!(
            pasting.answer(request),
            None,
            "a late answer pastes nothing"
        );
    }

    /// A wheel turned towards the user scrolls down: Blitz counts it
    /// negative, Wayland positive, one click being 120ths and 15 pixels.
    #[test]
    fn a_wheel_click_down_is_one_wayland_click_down() {
        let frame = axis_frame(BlitzWheelDelta::Lines(0.0, -1.0), 7);
        assert_eq!(frame.source, PointerAxisSource::Wheel);
        assert_eq!(frame.value, (-0.0, 15.0));
        assert_eq!(frame.v120, (Some(0), Some(120)));
        let pad = axis_frame(BlitzWheelDelta::Pixels(3.0, 0.0), 7);
        assert_eq!(
            (pad.source, pad.value, pad.v120),
            (PointerAxisSource::Continuous, (-3.0, -0.0), (None, None))
        );
    }
}
