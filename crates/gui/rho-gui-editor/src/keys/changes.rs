//! The change list `g;` and `g,` go through, as Zed's vim kept it
//! (`ChangeList`, `push_to_change_list`): after each edit, where the
//! selections' heads were, one entry while edits stay on the same lines.

use parley_code_editor::CodeEditor;

/// The entries, oldest first, as runs of the editor's marks
/// ([`CodeEditor::marks`]), which move with the text: the change list is
/// all the marks there are.
#[derive(Clone, Debug, Default)]
pub(crate) struct ChangeList {
    /// How many marks each entry takes.
    lens: Vec<usize>,
    /// The entry `g;` or `g,` went to last; none since an edit.
    position: Option<usize>,
}

impl ChangeList {
    /// After an edit that left the heads at `heads`: a new entry, or the
    /// last one moved when every head stays on the line of its head there.
    pub(crate) fn push(&mut self, editor: &mut CodeEditor, heads: Vec<usize>) {
        self.position = None;
        let rope = editor.rope();
        let mut marks = editor.marks().to_vec();
        let last = self.lens.last().map(|&len| &marks[marks.len() - len..]);
        let same_lines = last.is_some_and(|last| {
            last.len() == heads.len()
                && last
                    .iter()
                    .zip(&heads)
                    .all(|(&a, &b)| rope.line_of_offset(a) == rope.line_of_offset(b))
        });
        match same_lines {
            true => marks.truncate(marks.len() - heads.len()),
            false => self.lens.push(heads.len()),
        }
        marks.extend(heads);
        editor.set_marks(marks);
    }

    /// `g;` (`older`) and `g,`: the entry `count` older or newer than the
    /// last one gone to, or than the newest; `None` with no edits yet.
    pub(crate) fn go(
        &mut self,
        editor: &CodeEditor,
        older: bool,
        count: usize,
    ) -> Option<Vec<usize>> {
        let last = self.lens.len().checked_sub(1)?;
        let from = self.position.unwrap_or(last + 1);
        let to = match older {
            true => from.saturating_sub(count),
            false => (from + count).min(last),
        };
        self.position = Some(to);
        let start: usize = self.lens[..to].iter().sum();
        Some(editor.marks()[start..start + self.lens[to]].to_vec())
    }
}
