//! What the screens share: moving a cursor by keys, and keeping it in view.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dioxus_native::prelude::dioxus_html::geometry::PixelsVector2D;
use dioxus_native::prelude::*;

/// A cursor move the keys ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    By(isize),
    First,
    Last,
}

impl Move {
    /// The move `key` asks for in `NOR`: `j`/`k` and the arrows one,
    /// `ctrl-d`/`ctrl-u` and page keys `page` at a time, `g`/`G` and
    /// `home`/`end` to the ends.
    pub fn of(key: &KeyboardData, page: isize) -> Option<Self> {
        let modifiers = key.modifiers();
        let ctrl = modifiers.ctrl();
        if modifiers.alt() || modifiers.meta() {
            return None;
        }
        Some(match key.key() {
            Key::Character(c) if ctrl && c == "d" => Self::By(page),
            Key::Character(c) if ctrl && c == "u" => Self::By(-page),
            _ if ctrl => return None,
            Key::Character(c) if c == "j" => Self::By(1),
            Key::Character(c) if c == "k" => Self::By(-1),
            Key::Character(c) if c == "g" => Self::First,
            Key::Character(c) if c == "G" => Self::Last,
            Key::Named(NamedKey::ArrowDown) => Self::By(1),
            Key::Named(NamedKey::ArrowUp) => Self::By(-1),
            Key::Named(NamedKey::PageDown) => Self::By(page),
            Key::Named(NamedKey::PageUp) => Self::By(-page),
            Key::Named(NamedKey::Home) => Self::First,
            Key::Named(NamedKey::End) => Self::Last,
            _ => return None,
        })
    }

    /// Where a cursor at `at` among `len` items goes; `None` with none.
    pub fn apply(self, at: usize, len: usize) -> Option<usize> {
        let last = len.checked_sub(1)?;
        let at = at.min(last);
        Some(match self {
            Self::By(step) => at.saturating_add_signed(step).min(last),
            Self::First => 0,
            Self::Last => last,
        })
    }
}

/// A scrolling element and the items in it the keys move to, by name.
#[derive(Clone, Copy, PartialEq)]
pub struct Scroller {
    view: CopyValue<Option<Rc<MountedData>>>,
    items: CopyValue<Rc<RefCell<HashMap<String, Rc<MountedData>>>>>,
}

impl Scroller {
    pub fn use_new() -> Self {
        use_hook(|| Self {
            view: CopyValue::new(None),
            items: CopyValue::new(Rc::default()),
        })
    }

    pub fn mounted(&self, view: Rc<MountedData>) {
        let mut slot = self.view;
        *slot.write() = Some(view);
    }

    pub fn item(&self, name: String, item: Rc<MountedData>) {
        self.items.read().borrow_mut().insert(name, item);
    }

    /// Scrolls the least that brings the item named `name` into view.
    pub fn reveal(&self, name: &str) {
        let (Some(view), Some(item)) = (
            self.view.read().clone(),
            self.items.read().borrow().get(name).cloned(),
        ) else {
            return;
        };
        spawn(async move {
            let (Ok(frame), Ok(item), Ok(offset)) = (
                view.get_client_rect().await,
                item.get_client_rect().await,
                view.get_scroll_offset().await,
            ) else {
                return;
            };
            let top = item.min_y() - frame.min_y() + offset.y;
            let bottom = top + item.height();
            let y = if top < offset.y {
                top
            } else if bottom > offset.y + frame.height() {
                (bottom - frame.height()).min(top)
            } else {
                return;
            };
            let _ = view
                .scroll(PixelsVector2D::new(offset.x, y), ScrollBehavior::Instant)
                .await;
        });
    }

    /// Scrolls to the end of the content.
    pub fn to_end(&self) {
        let Some(view) = self.view.read().clone() else {
            return;
        };
        spawn(async move {
            let (Ok(size), Ok(offset)) =
                (view.get_scroll_size().await, view.get_scroll_offset().await)
            else {
                return;
            };
            let _ = view
                .scroll(
                    PixelsVector2D::new(offset.x, size.height),
                    ScrollBehavior::Instant,
                )
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A move never leaves the items, and a page past an end stops there.
    #[test]
    fn a_move_stays_among_the_items() {
        assert_eq!(Move::By(1).apply(2, 3), Some(2));
        assert_eq!(Move::By(-10).apply(2, 3), Some(0));
        assert_eq!(Move::By(10).apply(0, 3), Some(2));
        assert_eq!(Move::Last.apply(usize::MAX, 4), Some(3));
        assert_eq!(Move::First.apply(0, 0), None);
    }
}
