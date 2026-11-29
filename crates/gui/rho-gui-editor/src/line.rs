//! The prompt's line: a one-line editor the frame types its prompts on
//! (`rho_gui_frame::Line`), which edits as rho-gui's minibuffer did.

use dioxus_native::prelude::{ModifiersInteraction as _, *};
use rho_gui_frame::Line;

use crate::{Command, EditCommand, Editor, Height, Movement, Options, TextEditor, use_editor};

/// The prompt's line, one for the window. It never holds the focus, which
/// stays on the screen under the prompt: the frame hands it its keys.
#[derive(Clone, Copy)]
pub struct PromptLine(TextEditor);

/// Makes the prompt's line, once, at the window's root, which gives it to
/// `rho_gui_frame::use_frame_root`.
pub fn use_prompt_line() -> PromptLine {
    PromptLine(use_editor(|| Options {
        unfocused: true,
        ..Options::new("", Height::Line)
    }))
}

impl Line for PromptLine {
    fn text(&self) -> String {
        self.0.text()
    }

    fn start(&self, text: &str) {
        let mut editor = self.0;
        let core = editor.core.read().clone();
        {
            let crate::widget::Core { editor, cx, .. } = &mut *core.borrow_mut();
            // The editor's own: the undo history starts again too, even
            // when the text is what it was.
            editor.set_text(text);
            editor.select(cx, text.len(), text.len());
        }
        editor.after_change(&core, true);
    }

    /// The minibuffer's keys before the editor's: `ctrl-a` to the start of
    /// the line, `ctrl-u` clears it, `ctrl-w` deletes the word before the
    /// caret.
    fn key(&self, key: &KeyboardData) -> bool {
        let mut editor = self.0;
        let modifiers = key.modifiers();
        let ctrl = modifiers.contains(Modifiers::CONTROL)
            && !modifiers.intersects(Modifiers::ALT | Modifiers::SHIFT | Modifiers::META);
        match key.key() {
            Key::Character(c) if ctrl && c == "a" => {
                editor.run(Command::Move(Movement::LineStart));
            }
            Key::Character(c) if ctrl && c == "u" => {
                editor.run(Command::SelectAll);
                editor.run(Command::Edit(EditCommand::DeleteSelection));
            }
            Key::Character(c) if ctrl && c == "w" => {
                let caret = editor.caret();
                let start = word_start(&editor.text()[..caret]);
                editor.select(start, caret);
                editor.run(Command::Edit(EditCommand::DeleteSelection));
            }
            _ => return editor.write_key(key),
        }
        true
    }

    fn view(&self) -> Element {
        rsx! { Editor { editor: self.0, caret: true } }
    }
}

/// Where `ctrl-w` deletes back to, given the text before the caret: the
/// start of the word before it, past the spaces after that word.
fn word_start(before: &str) -> usize {
    let before = before.trim_end();
    before
        .char_indices()
        .rev()
        .find_map(|(at, c)| c.is_whitespace().then_some(at + c.len_utf8()))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use dioxus_native::prelude::dioxus_html::{HasKeyboardData, ModifiersInteraction};
    use dioxus_native::prelude::*;
    use rho_gui_frame::Line as _;

    use super::{PromptLine, use_prompt_line};

    /// A key as the window gets it.
    struct Pressed(Key, Modifiers);

    impl ModifiersInteraction for Pressed {
        fn modifiers(&self) -> Modifiers {
            self.1
        }
    }

    impl HasKeyboardData for Pressed {
        fn key(&self) -> Key {
            self.0.clone()
        }

        fn code(&self) -> Code {
            Code::Unidentified
        }

        fn location(&self) -> Location {
            Location::Standard
        }

        fn is_auto_repeating(&self) -> bool {
            false
        }

        fn is_composing(&self) -> bool {
            false
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    fn chord(key: Key, modifiers: Modifiers) -> KeyboardData {
        KeyboardData::new(Pressed(key, modifiers))
    }

    fn window() -> Element {
        let line = use_prompt_line();
        use_context_provider(|| line);
        rsx! {}
    }

    /// Edits where the caret is, as rho-gui's minibuffer did: `ctrl-a` is
    /// the line's start, not all of it, and `alt` with a letter types
    /// nothing.
    #[test]
    fn the_prompt_line_edits_at_its_caret() {
        let mut dom = VirtualDom::new(window);
        dom.rebuild_in_place();
        let line: PromptLine = dom.in_scope(ScopeId::APP, consume_context);
        let press = |keys: &[(Key, Modifiers)]| {
            for (key, modifiers) in keys {
                dom.in_runtime(|| line.key(&chord(key.clone(), *modifiers)));
            }
        };
        let none = Modifiers::empty();
        let ctrl = Modifiers::CONTROL;
        let named = |key: NamedKey| (Key::Named(key), none);
        let typed = |text: &str| -> Vec<(Key, Modifiers)> {
            text.chars()
                .map(|c| (Key::Character(c.to_string()), none))
                .collect()
        };
        let text = || dom.in_runtime(|| line.text());
        dom.in_runtime(|| line.start("one two"));
        // Typed at the caret, which starts at the end.
        press(&typed("x"));
        assert_eq!(text(), "one twox");
        press(&[named(NamedKey::Backspace), named(NamedKey::ArrowLeft)]);
        press(&typed("_"));
        assert_eq!(text(), "one tw_o");
        press(&[named(NamedKey::Home)]);
        press(&typed("["));
        press(&[named(NamedKey::End)]);
        press(&typed("]"));
        assert_eq!(text(), "[one tw_o]");
        press(&[(Key::Character("a".into()), ctrl), named(NamedKey::Delete)]);
        assert_eq!(text(), "one tw_o]");
        press(&[
            (Key::Named(NamedKey::ArrowRight), ctrl),
            named(NamedKey::Delete),
        ]);
        assert_eq!(text(), "onetw_o]");
        press(&[(Key::Character("z".into()), ctrl)]);
        assert_eq!(text(), "one tw_o]");
        press(&[(Key::Character("f".into()), Modifiers::ALT)]);
        assert_eq!(text(), "one tw_o]");
        // `ctrl-w` takes the word before the caret and the spaces after it.
        press(&[named(NamedKey::End)]);
        press(&typed(" three  "));
        press(&[(Key::Character("w".into()), ctrl)]);
        assert_eq!(text(), "one tw_o] ");
        // `ctrl-u` clears the line, not only what is before the caret.
        press(&[named(NamedKey::Home), (Key::Character("u".into()), ctrl)]);
        assert_eq!(text(), "");
        // Started again, there is nothing to undo, even on the same text.
        dom.in_runtime(|| line.start(""));
        press(&[(Key::Character("z".into()), ctrl)]);
        assert_eq!(text(), "");
    }
}
