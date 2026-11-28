//! The live view of a desktop: its newest picture fitted into the place,
//! and the user's keys, clicks and wheel sent back to the app.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use anyrender::{AntiAliasing, PaintScene as _, Scene};
use blitz_dom::Widget;
use blitz_traits::events::{BlitzWheelDelta, MouseEventButton, UiEvent};
use dioxus_native::prelude::*;
use kurbo::{Affine, Rect};
use peniko::{Color, Fill, ImageBrush, ImageQuality};
use rho_desktop_proto::{FrameId, Input};
use rho_gui2_frame::Mode;

use super::Live;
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
        width: u32,
        height: u32,
        scale: f64,
    ) -> Scene {
        let started = Instant::now();
        let mut scene = Scene::new();
        let place = Rect::new(0.0, 0.0, width as f64, height as f64);
        scene.fill(Fill::NonZero, Affine::IDENTITY, MAT, None, &place, AntiAliasing::Disabled);
        let live = self.live.borrow();
        let Some(picture) = &live.picture else {
            return scene;
        };
        let size = (picture.pixels.width, picture.pixels.height);
        let rect = fit((width as f64, height as f64), size);
        self.fitted = Some((rect.scale_from_origin(1.0 / scale), size));
        let transform = Affine::translate((rect.x0, rect.y0))
            * Affine::scale_non_uniform(
                rect.width() / size.0 as f64,
                rect.height() / size.1 as f64,
            );
        let brush = ImageBrush::new(picture.pixels.clone())
            .with_quality(ImageQuality::Medium);
        scene.fill(
            Fill::NonZero,
            transform,
            brush.as_ref(),
            None,
            &Rect::new(0.0, 0.0, size.0 as f64, size.1 as f64),
            AntiAliasing::Disabled,
        );
        // A picture painted again (the place repainted for another
        // reason) is no news to the host.
        if self.painted.is_none_or(|painted| picture.id > painted) {
            self.painted = Some(picture.id);
            picture.presented();
        }
        self.paint_times.record(started.elapsed());
        scene
    }

    fn handle_event(&mut self, event: &UiEvent) {
        let had_error = self.live.borrow().error.is_some();
        self.input(event);
        // Only an input the viewer could not take changes what shows.
        if self.live.borrow().error.is_some() != had_error {
            repaint(self.generation);
        }
    }

    /// The window lost the keyboard: the app is let go of what it held.
    fn focus_changed(&mut self, focused: bool) -> bool {
        if !focused {
            self.live.borrow_mut().release_all();
        }
        false
    }
}

impl View {
    fn input(&mut self, event: &UiEvent) {
        match event {
            // Only a key the frame passed on gets here.
            UiEvent::KeyDown(key) if self.live() => {
                let mut live = self.live.borrow_mut();
                if let Some(input) = live.held.down(key) {
                    live.send(input);
                }
            }
            UiEvent::KeyUp(key) => {
                let mut live = self.live.borrow_mut();
                if let Some(input) = live.held.up(key) {
                    live.send(input);
                }
            }
            UiEvent::PointerMove(pointer) => {
                let at = self.position(pointer.coords.client_x as f64, pointer.coords.client_y as f64);
                if at.is_some() {
                    self.live.borrow().hover(at);
                }
            }
            // A click on the app is live input again.
            UiEvent::PointerDown(pointer) => {
                let (Some((x, y)), Some(button)) = (
                    self.position(pointer.coords.client_x as f64, pointer.coords.client_y as f64),
                    button_code(pointer.button),
                ) else {
                    return;
                };
                if !self.live() {
                    self.mode.set(Mode::Insert);
                }
                let mut live = self.live.borrow_mut();
                live.hover(None);
                live.send(Input::Move { x, y });
                live.send(Input::Button {
                    button,
                    pressed: true,
                });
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
            UiEvent::Wheel(wheel) => {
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
        assert_eq!((band.x0, band.y0, band.x1, band.y1), (0.0, 87.5, 100.0, 112.5));
        let column = fit((300.0, 100.0), (50, 100));
        assert_eq!((column.x0, column.y0, column.x1, column.y1), (125.0, 0.0, 175.0, 100.0));
    }
}
