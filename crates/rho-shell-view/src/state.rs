//! A shell's state as its host tells it: the fold of the host's frames
//! into [`ShellState`], refusing any frame that does not fit what is held.
//! Every client's projection of a shell starts from this.

use crate::protocol::{
    MAX_ACTIVE_PAGERS, MAX_PAGER_BYTES, MAX_PAGER_LINES, MAX_STYLE_SPANS, ShellExecutionState,
    ShellServerFrame, ShellState, ShellStyleSpan,
};

/// What a frame did to the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Changed,
    /// The shell process exited; the stream closes after this.
    Exited {
        status: Option<i32>,
    },
}

/// A frame that does not fit the state held: the stream is not to be
/// believed any more, and the client lets go of it as disconnected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

impl ShellState {
    /// Folds one of the host's frames in. `Accepted` resolves a submission
    /// on the connection and changes nothing here.
    pub fn apply(&mut self, frame: ShellServerFrame) -> Result<Applied, Broken> {
        match frame {
            // Connection IO consumes acknowledgements to resolve submissions.
            ShellServerFrame::Accepted { .. } => {}
            ShellServerFrame::Snapshot { state } => {
                if !shell_state_styles_valid(&state) {
                    return Err(Broken);
                }
                *self = state;
            }
            ShellServerFrame::ExecutionQueued { execution } => {
                if !output_styles_valid(&execution.styles, &execution.output, 0) {
                    return Err(Broken);
                }
                self.executions.push(execution);
            }
            ShellServerFrame::ExecutionStarted {
                execution,
                since,
                prompt,
                cwd,
            } => {
                if let Some(block) = self
                    .executions
                    .iter_mut()
                    .find(|block| block.execution == execution)
                {
                    block.state = ShellExecutionState::Running { since };
                    block.prompt = prompt;
                    block.cwd = cwd;
                }
            }
            ShellServerFrame::ExecutionOutput {
                execution,
                start,
                end,
                text,
                styles,
            } => {
                let Some(block) = self
                    .executions
                    .iter_mut()
                    .find(|block| block.execution == execution)
                else {
                    return Err(Broken);
                };
                let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
                    return Err(Broken);
                };
                if start > end
                    || end != block.output.len()
                    || !block.output.is_char_boundary(start)
                    || !block.output.is_char_boundary(end)
                    || !replacement_styles_valid(&styles, start, &text)
                    || !replacement_style_count_valid(&block.styles, start, styles.len())
                {
                    return Err(Broken);
                }
                block.output.replace_range(start..end, &text);
                if !replace_output_styles(&mut block.styles, start, &block.output, styles) {
                    return Err(Broken);
                }
            }
            ShellServerFrame::PagerPaused { execution, pager } => {
                if pager.execution != execution
                    || pager.execution == 0
                    || pager.pager == 0
                    || pager.page == 0
                    || pager.bytes == 0
                    || pager.bytes > MAX_PAGER_BYTES
                    || pager.lines > MAX_PAGER_LINES
                {
                    return Err(Broken);
                }
                if let Some(existing) = self
                    .pagers
                    .iter_mut()
                    .find(|item| item.execution == execution && item.pager == pager.pager)
                {
                    *existing = pager;
                } else if self.pagers.len() < MAX_ACTIVE_PAGERS {
                    self.pagers.push(pager);
                } else {
                    return Err(Broken);
                }
            }
            ShellServerFrame::PagerResumed { execution, pager }
            | ShellServerFrame::PagerFinished { execution, pager } => {
                self.pagers
                    .retain(|item| item.execution != execution || item.pager != pager);
            }
            ShellServerFrame::ExecutionFinished { execution, status } => {
                if let Some(block) = self
                    .executions
                    .iter_mut()
                    .find(|block| block.execution == execution)
                {
                    block.state = ShellExecutionState::Finished { status };
                }
            }
            ShellServerFrame::ExecutionFailed { execution } => {
                if let Some(block) = execution.and_then(|execution| {
                    self.executions
                        .iter_mut()
                        .find(|block| block.execution == execution)
                }) {
                    block.state = ShellExecutionState::Failed;
                }
            }
            ShellServerFrame::TerminalOutput {
                start,
                end,
                text,
                styles,
            } => {
                let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
                    return Err(Broken);
                };
                let output = &mut self.terminal_output;
                if start > end
                    || end != output.len()
                    || !output.is_char_boundary(start)
                    || !output.is_char_boundary(end)
                    || !replacement_styles_valid(&styles, start, &text)
                    || !replacement_style_count_valid(&self.terminal_styles, start, styles.len())
                {
                    return Err(Broken);
                }
                output.replace_range(start..end, &text);
                if !replace_output_styles(&mut self.terminal_styles, start, output, styles) {
                    return Err(Broken);
                }
            }
            ShellServerFrame::Prompt { prompt, cwd } => {
                self.prompt = prompt;
                self.cwd = cwd;
            }
            ShellServerFrame::Exited { status } => return Ok(Applied::Exited { status }),
        }
        Ok(Applied::Changed)
    }
}

pub(crate) fn replace_output_styles(
    current: &mut Vec<ShellStyleSpan>,
    replacement_start: usize,
    output: &str,
    incoming: Vec<ShellStyleSpan>,
) -> bool {
    if !output_styles_valid(&incoming, output, replacement_start)
        || !replacement_style_count_valid(current, replacement_start, incoming.len())
    {
        return false;
    }
    current.retain(|span| usize::try_from(span.end).is_ok_and(|end| end <= replacement_start));
    current.extend(incoming);
    true
}

fn replacement_style_count_valid(
    current: &[ShellStyleSpan],
    replacement_start: usize,
    incoming_len: usize,
) -> bool {
    let retained = current.partition_point(|span| span.end <= replacement_start as u64);
    retained.saturating_add(incoming_len) <= MAX_STYLE_SPANS
}

fn replacement_styles_valid(
    styles: &[ShellStyleSpan],
    replacement_start: usize,
    replacement: &str,
) -> bool {
    if styles.len() > MAX_STYLE_SPANS {
        return false;
    }
    let Some(replacement_end) = replacement_start.checked_add(replacement.len()) else {
        return false;
    };
    let mut previous_end = replacement_start;
    for span in styles {
        let (Ok(start), Ok(end)) = (usize::try_from(span.start), usize::try_from(span.end)) else {
            return false;
        };
        if start < previous_end
            || start >= end
            || end > replacement_end
            || !replacement.is_char_boundary(start - replacement_start)
            || !replacement.is_char_boundary(end - replacement_start)
        {
            return false;
        }
        previous_end = end;
    }
    true
}

fn shell_state_styles_valid(state: &ShellState) -> bool {
    state.pagers.len() <= MAX_ACTIVE_PAGERS
        && state.pagers.iter().enumerate().all(|(index, pager)| {
            pager.execution != 0
                && pager.pager != 0
                && pager.page != 0
                && pager.bytes != 0
                && pager.bytes <= MAX_PAGER_BYTES
                && pager.lines <= MAX_PAGER_LINES
                && !state.pagers[..index].iter().any(|previous| {
                    previous.execution == pager.execution && previous.pager == pager.pager
                })
        })
        && output_styles_valid(&state.terminal_styles, &state.terminal_output, 0)
        && state
            .executions
            .iter()
            .all(|execution| output_styles_valid(&execution.styles, &execution.output, 0))
}

pub(crate) fn output_styles_valid(
    styles: &[ShellStyleSpan],
    output: &str,
    minimum_start: usize,
) -> bool {
    if styles.len() > MAX_STYLE_SPANS {
        return false;
    }
    let mut previous_end = minimum_start;
    for span in styles {
        let (Ok(start), Ok(end)) = (usize::try_from(span.start), usize::try_from(span.end)) else {
            return false;
        };
        if start < minimum_start
            || start < previous_end
            || start >= end
            || end > output.len()
            || !output.is_char_boundary(start)
            || !output.is_char_boundary(end)
        {
            return false;
        }
        previous_end = end;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ShellColor, ShellTextStyle};

    fn indexed(index: u8) -> ShellTextStyle {
        ShellTextStyle {
            foreground: Some(ShellColor::Indexed(index)),
            ..Default::default()
        }
    }

    #[test]
    fn shell_snapshot_rejects_invalid_pagers() {
        let pager = crate::protocol::ShellPager {
            execution: 1,
            pager: 1,
            page: 1,
            lines: 24,
            bytes: 100,
        };
        let mut state = crate::protocol::ShellState {
            pagers: vec![pager.clone()],
            ..Default::default()
        };
        assert!(shell_state_styles_valid(&state));

        state.pagers.push(pager);
        assert!(!shell_state_styles_valid(&state));
        state.pagers.truncate(1);
        state.pagers[0].bytes = crate::protocol::MAX_PAGER_BYTES + 1;
        assert!(!shell_state_styles_valid(&state));
    }

    #[test]
    fn output_style_tail_replaces_old_ranges() {
        let mut current = vec![
            ShellStyleSpan {
                start: 0,
                end: 2,
                style: indexed(1),
            },
            ShellStyleSpan {
                start: 2,
                end: 4,
                style: indexed(2),
            },
        ];
        let incoming = vec![ShellStyleSpan {
            start: 2,
            end: 4,
            style: indexed(3),
        }];
        assert!(replace_output_styles(&mut current, 2, "abλ", incoming));
        assert_eq!(current.len(), 2);
        assert_eq!(current[0].style, indexed(1));
        assert_eq!(current[1].style, indexed(3));
    }

    #[test]
    fn output_style_tail_rejects_invalid_utf8_ranges() {
        let invalid = vec![ShellStyleSpan {
            start: 3,
            end: 4,
            style: indexed(1),
        }];
        assert!(!replace_output_styles(
            &mut Vec::new(),
            2,
            "abλ",
            invalid.clone(),
        ));
        assert!(!replacement_styles_valid(&invalid, 2, "λ"));
    }

    #[test]
    fn output_style_tail_rejects_combined_span_overflow() {
        let mut current = (0..MAX_STYLE_SPANS)
            .map(|index| ShellStyleSpan {
                start: index as u64,
                end: index as u64 + 1,
                style: indexed((index % 2) as u8),
            })
            .collect::<Vec<_>>();
        let incoming = vec![ShellStyleSpan {
            start: MAX_STYLE_SPANS as u64,
            end: MAX_STYLE_SPANS as u64 + 1,
            style: indexed(2),
        }];
        let output = "x".repeat(MAX_STYLE_SPANS + 1);
        assert!(!replace_output_styles(
            &mut current,
            MAX_STYLE_SPANS,
            &output,
            incoming,
        ));
    }
}
