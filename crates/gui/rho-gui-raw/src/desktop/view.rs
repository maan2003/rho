//! The live view of a desktop: its newest picture fitted into the place,
//! and the user's keys, clicks and wheel sent back to the app.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use anyrender::{AntiAliasing, PaintScene as _, Scene};
use blitz_dom::Widget;
use blitz_traits::events::{BlitzImeEvent, BlitzWheelDelta, MouseEventButton, UiEvent};
use blitz_traits::shell::ClipboardRequest;
use dioxus_native::prelude::*;
use kurbo::{Affine, Rect};
use peniko::{Color, Fill, ImageBrush, ImageQuality};
use rho_desktop_proto::{FrameId, Input};
use rho_gui_frame::Mode;

use super::Live;
use super::draw::RED;
use crate::place::{PaintTimes, repaint};

/// What shows around a picture that does not fill the place.
const MAT: Color = Color::from_rgb8(0x16, 0x16, 0x16);

/// The pixels a wheel line moves.
const LINE: f64 = 15.0;

/// The widget painting a [`Live`] desktop.
pub struct View {
    live: Rc<RefCell<Live>>,
    generation: Signal<u64>,
    mode: Signal<Mode>,
    /// Where the picture was last painted, in the place's CSS pixels,
    /// with the picture's size: what a pointer position maps through.
    fitted: Option<(Rect, (u32, u32))>,
    /// The newest picture painted, which the host hears was presented.
    painted: Option<FrameId>,
    paint_times: PaintTimes,
}

impl View {
    pub fn new(live: Rc<RefCell<Live>>, generation: Signal<u64>, mode: Signal<Mode>) -> Self {
        Self {
            live,
            generation,
            mode,
            fitted: None,
            painted: None,
            paint_times: PaintTimes::new("desktop view scene"),
        }
    }

    fn live(&self) -> bool {
        *self.mode.peek() == Mode::Insert
    }

    /// The app's pixel under `(x, y)`, in the place's CSS pixels; none
    /// off the picture, or before the first.
    fn position(&self, x: f64, y: f64) -> Option<(u32, u32)> {
        let (rect, (width, height)) = self.fitted?;
        if !rect.contains(kurbo::Point::new(x, y)) || rect.width() <= 0.0 || rect.height() <= 0.0 {
            return None;
        }
        let x = ((x - rect.x0) / rect.width() * width as f64) as u32;
        let y = ((y - rect.y0) / rect.height() * height as f64) as u32;
        Some((x.min(width - 1), y.min(height - 1)))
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

/// The lines drawn on a held picture, in its pixels: four wide, a dot
/// where the pen only touched.
fn paint_strokes(scene: &mut Scene, transform: Affine, strokes: &[Vec<(u32, u32)>]) {
    let red = Color::from_rgba8(RED[0], RED[1], RED[2], RED[3]);
    for stroke in strokes {
        let Some(&(x, y)) = stroke.first() else {
            continue;
        };
        if stroke.len() == 1 {
            let dot = kurbo::Circle::new((x as f64, y as f64), 2.0);
            scene.fill(
                Fill::NonZero,
                transform,
                red,
                None,
                &dot,
                AntiAliasing::Enabled,
            );
            continue;
        }
        let mut path = kurbo::BezPath::new();
        path.move_to((x as f64, y as f64));
        for &(x, y) in &stroke[1..] {
            path.line_to((x as f64, y as f64));
        }
        let line = kurbo::Stroke::new(4.0)
            .with_caps(kurbo::Cap::Round)
            .with_join(kurbo::Join::Round);
        scene.stroke(&line, transform, red, None, &path, AntiAliasing::Enabled);
    }
}

/// The largest rect of `picture`'s shape that fits `place`, centred.
pub(crate) fn fit(place: (f64, f64), picture: (u32, u32)) -> Rect {
    let (width, height) = (picture.0 as f64, picture.1 as f64);
    let ratio = (place.0 / width).min(place.1 / height);
    let size = (width * ratio, height * ratio);
    let origin = ((place.0 - size.0) / 2.0, (place.1 - size.1) / 2.0);
    Rect::new(origin.0, origin.1, origin.0 + size.0, origin.1 + size.1)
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
        let place = Rect::new(0.0, 0.0, width as f64, height as f64);
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            MAT,
            None,
            &place,
            AntiAliasing::Disabled,
        );
        let live = self.live.borrow();
        // Drawing, the picture held still and its lines; live, the newest.
        let (pixels, strokes) = match (&live.drawing, &live.picture) {
            (Some(drawing), _) => (&drawing.frozen, drawing.strokes.as_slice()),
            (None, Some(picture)) => (&picture.pixels, &[][..]),
            (None, None) => return Arc::new(scene),
        };
        let size = (pixels.width, pixels.height);
        let rect = fit((width as f64, height as f64), size);
        self.fitted = Some((rect.scale_from_origin(1.0 / scale), size));
        let ratio = rect.width() / size.0 as f64;
        let transform = Affine::translate((rect.x0, rect.y0)) * Affine::scale(ratio);
        let brush = ImageBrush::new(pixels.clone()).with_quality(ImageQuality::Medium);
        scene.fill(
            Fill::NonZero,
            transform,
            brush.as_ref(),
            None,
            &Rect::new(0.0, 0.0, size.0 as f64, size.1 as f64),
            AntiAliasing::Disabled,
        );
        paint_strokes(&mut scene, transform, strokes);
        if live.drawing.is_none()
            && let Some(picture) = &live.picture
            && self.painted.is_none_or(|painted| picture.id > painted)
        {
            // A picture painted again (the place repainted for another
            // reason) is no news to the host.
            self.painted = Some(picture.id);
            picture.presented();
        }
        self.paint_times.record(started.elapsed());
        Arc::new(scene)
    }

    /// The wheel goes to the desktop.
    fn takes_wheel(&self) -> bool {
        true
    }

    fn handle_event(&mut self, event: &UiEvent) {
        let had_error = self.live.borrow().error.is_some();
        self.input(event);
        // Only an input the viewer could not take changes what shows.
        if self.live.borrow().error.is_some() != had_error {
            repaint(self.generation);
        }
    }

    /// The answer to `ctrl-shift-v` comes here, though the page has the
    /// focus.
    fn awaits_paste(&self) -> Option<ClipboardRequest> {
        self.live.try_borrow().ok()?.paste
    }

    /// The window lost the keyboard: the app is let go of what it held.
    /// Focused, the window's input method composes for the app.
    fn focus_changed(&mut self, focused: bool) -> bool {
        if !focused {
            self.live.borrow_mut().release_all();
        }
        true
    }
}

impl View {
    fn input(&mut self, event: &UiEvent) {
        match event {
            // Only a key the frame passed on gets here.
            UiEvent::KeyDown(key) if self.live() => {
                let mut live = self.live.borrow_mut();
                if let Some(code) = live.held.down(key) {
                    live.send(Input::Physical {
                        code,
                        pressed: true,
                    });
                }
            }
            // Composed text is typed as it is done; the app shows no
            // composition.
            UiEvent::Ime(BlitzImeEvent::Commit(text)) if self.live() && !text.is_empty() => {
                self.live.borrow_mut().type_text(text.clone());
            }
            UiEvent::Paste(paste) => {
                let mut live = self.live.borrow_mut();
                if paste.request.is_none() || paste.request != live.paste {
                    return;
                }
                live.paste = None;
                if let Some(text) = paste.text().filter(|text| !text.is_empty()) {
                    live.type_text(text.to_owned());
                }
            }
            UiEvent::KeyUp(key) => {
                let mut live = self.live.borrow_mut();
                if let Some(code) = live.held.up(key) {
                    live.send(Input::Physical {
                        code,
                        pressed: false,
                    });
                }
            }
            UiEvent::PointerMove(pointer) => {
                let at = self.position(
                    pointer.coords.client_x as f64,
                    pointer.coords.client_y as f64,
                );
                let mut live = self.live.borrow_mut();
                match (&mut live.drawing, at) {
                    (Some(drawing), Some(at)) => {
                        if drawing.pen_to(at) {
                            repaint(self.generation);
                        }
                    }
                    (Some(_), None) => {}
                    (None, at) => {
                        if at.is_some() {
                            live.hover(at);
                        }
                    }
                }
            }
            // A click on the app is live input again.
            UiEvent::PointerDown(pointer) => {
                let (Some((x, y)), Some(button)) = (
                    self.position(
                        pointer.coords.client_x as f64,
                        pointer.coords.client_y as f64,
                    ),
                    button_code(pointer.button),
                ) else {
                    return;
                };
                let mut live = self.live.borrow_mut();
                if let Some(drawing) = &mut live.drawing {
                    if button == 0x110 {
                        drawing.pen_down((x, y));
                        repaint(self.generation);
                    }
                    return;
                }
                // A click gives the app the keys only while a view is open
                // to take them.
                if !self.live() && live.unreachable().is_none() {
                    self.mode.set(Mode::Insert);
                }
                live.hover(None);
                live.send(Input::Move { x, y });
                live.send(Input::Button {
                    button,
                    pressed: true,
                });
            }
            UiEvent::PointerUp(_) if self.live.borrow().drawing.is_some() => {
                if let Some(drawing) = &mut self.live.borrow_mut().drawing {
                    drawing.pen_down = false;
                }
            }
            UiEvent::PointerUp(pointer) if self.live() => {
                if let Some(button) = button_code(pointer.button) {
                    self.live.borrow_mut().send(Input::Button {
                        button,
                        pressed: false,
                    });
                }
            }
            // The wheel works on a live app in `NOR` too, as the pointer
            // does.
            UiEvent::Wheel(wheel) if self.live.borrow().drawing.is_none() => {
                let (horizontal, vertical) = match wheel.delta {
                    BlitzWheelDelta::Pixels(x, y) => (-x, -y),
                    BlitzWheelDelta::Lines(x, y) => (-x * LINE, -y * LINE),
                };
                self.live.borrow_mut().send(Input::Scroll {
                    horizontal,
                    vertical,
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fit;

    /// A wide picture in a tall place sits in a band across the middle;
    /// a tall one in a wide place, in a column.
    #[test]
    fn a_picture_fits_whole_and_centred() {
        let band = fit((100.0, 200.0), (400, 100));
        assert_eq!(
            (band.x0, band.y0, band.x1, band.y1),
            (0.0, 87.5, 100.0, 112.5)
        );
        let column = fit((300.0, 100.0), (50, 100));
        assert_eq!(
            (column.x0, column.y0, column.x1, column.y1),
            (125.0, 0.0, 175.0, 100.0)
        );
    }
}
