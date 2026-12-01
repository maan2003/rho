//! Handing the one browser window from page to page, free of the GUI.
//!
//! Chrome shows one tab at a time in its one window. A screen that shows a
//! page asks the extension to focus its tab, then waits for a frame that
//! Chrome committed after acknowledging a deliberately changed configure
//! (the frame barrier): only that frame is surely the new tab's. Input the
//! user gives meanwhile waits in a [`QueuedInput`] and replays once the
//! page is painted, or is dropped if another handoff superseded it.

use anyhow::Result;
use rho_browser_wayland::{PinchGesture, PointerAxisFrame};

use crate::PageId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandoffPhase {
    Requested,
    Focusing,
    AwaitingFrame {
        barrier: u64,
    },
    Ready,
    /// The extension rejected the focus request (for example an unknown page
    /// id). Holding the failed handoff keeps repaints from re-claiming and
    /// retrying forever; only an explicit focus starts a new generation.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PageHandoff {
    pub(crate) generation: u64,
    pub(crate) target: PageId,
    pub(crate) phase: HandoffPhase,
    pub(crate) input_generation: Option<u64>,
}

/// One transition of the page-handoff state machine. Every phase waits on an
/// external actor, so stall diagnosis needs the exact transition timeline.
#[derive(Clone, Debug)]
pub struct HandoffEvent {
    pub at: std::time::Instant,
    pub generation: u64,
    pub event: &'static str,
    pub barrier: u64,
}

const MAX_HANDOFF_EVENTS: usize = 256;
static HANDOFF_EVENTS: std::sync::Mutex<std::collections::VecDeque<HandoffEvent>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

pub(crate) fn record_handoff_event(generation: u64, event: &'static str, barrier: u64) {
    let mut ring = HANDOFF_EVENTS.lock().unwrap();
    if ring.len() >= MAX_HANDOFF_EVENTS {
        ring.pop_front();
    }
    ring.push_back(HandoffEvent {
        at: std::time::Instant::now(),
        generation,
        event,
        barrier,
    });
}

/// Returns a non-destructive copy of the bounded handoff transition ring.
pub fn snapshot_handoff_events() -> Vec<HandoffEvent> {
    HANDOFF_EVENTS.lock().unwrap().iter().cloned().collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CloseTransition {
    Inactive,
    CancelRequested,
    FreezeActive,
}

pub(crate) fn close_transition(handoff: Option<PageHandoff>, id: PageId) -> CloseTransition {
    match handoff.filter(|handoff| handoff.target == id) {
        None => CloseTransition::Inactive,
        Some(PageHandoff {
            phase: HandoffPhase::Requested | HandoffPhase::Failed,
            ..
        }) => CloseTransition::CancelRequested,
        Some(_) => CloseTransition::FreezeActive,
    }
}

pub(crate) fn frame_is_eligible(handoff: Option<PageHandoff>, frame_barrier: u64) -> bool {
    match handoff.map(|handoff| handoff.phase) {
        Some(HandoffPhase::AwaitingFrame { barrier }) => frame_barrier >= barrier,
        Some(HandoffPhase::Ready) => true,
        _ => false,
    }
}

pub(crate) fn complete_frame_handoff(handoff: &mut Option<PageHandoff>, frame_barrier: u64) {
    if let Some(current) = handoff
        && let HandoffPhase::AwaitingFrame { barrier } = current.phase
        && frame_barrier >= barrier
    {
        current.phase = HandoffPhase::Ready;
        record_handoff_event(current.generation, "ready", frame_barrier);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputReplayState {
    Waiting,
    Ready,
    Cancel,
}

#[derive(Clone, Debug)]
pub struct QueuedInput {
    pub generation: u64,
    pub events: Vec<QueuedInputEvent>,
}

pub(crate) const MAX_QUEUED_INPUT_EVENTS: usize = 256;

#[derive(Clone, Copy, Debug)]
pub enum QueuedInputEvent {
    Motion {
        position: (f64, f64),
    },
    Button {
        position: (f64, f64),
        button: u32,
        pressed: bool,
    },
    Axis {
        position: (f64, f64),
        frame: PointerAxisFrame,
    },
    Leave,
    Pinch {
        position: Option<(f64, f64)>,
        gesture: PinchGesture,
    },
    Key {
        keycode: u32,
        pressed: bool,
    },
}

impl QueuedInput {
    pub fn push(&mut self, event: QueuedInputEvent) -> Result<()> {
        if let QueuedInputEvent::Motion { position } = event
            && let Some(QueuedInputEvent::Motion { position: previous }) = self.events.last_mut()
        {
            *previous = position;
            return Ok(());
        }
        anyhow::ensure!(
            self.events.len() < MAX_QUEUED_INPUT_EVENTS,
            "queued browser pointer input overflowed"
        );
        self.events.push(event);
        Ok(())
    }

    pub fn record_release(&mut self, button: u32, position: (f64, f64)) -> Result<bool> {
        let pressed = self.events.iter().rev().find_map(|event| match event {
            QueuedInputEvent::Button {
                button: queued_button,
                pressed,
                ..
            } if *queued_button == button => Some(*pressed),
            _ => None,
        });
        if pressed != Some(true) {
            return Ok(false);
        }
        self.push(QueuedInputEvent::Button {
            position,
            button,
            pressed: false,
        })?;
        Ok(true)
    }

    pub fn record_key_release(&mut self, keycode: u32) -> Result<bool> {
        let pressed = self.events.iter().rev().find_map(|event| match event {
            QueuedInputEvent::Key {
                keycode: queued_keycode,
                pressed,
            } if *queued_keycode == keycode => Some(*pressed),
            _ => None,
        });
        if pressed != Some(true) {
            return Ok(false);
        }
        self.push(QueuedInputEvent::Key {
            keycode,
            pressed: false,
        })?;
        Ok(true)
    }
}

pub(crate) fn input_replay_state<O: PartialEq>(
    generation: u64,
    owner: O,
    page: PageId,
    presentation_owner: Option<O>,
    handoff: Option<PageHandoff>,
    painted_scene_id: Option<u64>,
) -> InputReplayState {
    let Some(handoff) = handoff.filter(|handoff| {
        presentation_owner == Some(owner)
            && handoff.target == page
            && handoff.generation == generation
    }) else {
        return InputReplayState::Cancel;
    };
    if handoff.phase == HandoffPhase::Ready && painted_scene_id.is_some() {
        InputReplayState::Ready
    } else {
        InputReplayState::Waiting
    }
}

pub(crate) fn matching_handoff(
    handoff: Option<PageHandoff>,
    generation: u64,
) -> Option<PageHandoff> {
    handoff.filter(|handoff| handoff.generation == generation)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_input_waits_for_its_painted_handoff_and_cancels_when_superseded() {
        let owner = 1_u32;
        let other_owner = 2_u32;
        let page = PageId(uuid::Uuid::new_v4());
        let handoff = PageHandoff {
            generation: 7,
            target: page,
            phase: HandoffPhase::Ready,
            input_generation: Some(3),
        };

        assert_eq!(
            input_replay_state(7, owner, page, Some(owner), Some(handoff), None),
            InputReplayState::Waiting
        );
        assert_eq!(
            input_replay_state(7, owner, page, Some(owner), Some(handoff), Some(9)),
            InputReplayState::Ready
        );
        assert_eq!(
            input_replay_state(7, owner, page, Some(other_owner), Some(handoff), Some(9)),
            InputReplayState::Cancel
        );
        assert_eq!(
            input_replay_state(
                7,
                owner,
                page,
                Some(owner),
                Some(PageHandoff {
                    generation: 8,
                    ..handoff
                }),
                Some(9)
            ),
            InputReplayState::Cancel
        );
    }

    #[test]
    fn queued_input_preserves_order_and_records_only_its_matching_release() {
        let mut queued = QueuedInput {
            generation: 1,
            events: vec![QueuedInputEvent::Button {
                position: (0.0, 0.0),
                button: 0x110,
                pressed: true,
            }],
        };
        assert!(!queued.record_release(0x111, (1.0, 1.0)).unwrap());
        assert_eq!(queued.events.len(), 1);
        queued
            .push(QueuedInputEvent::Motion {
                position: (1.0, 1.0),
            })
            .unwrap();
        queued
            .push(QueuedInputEvent::Motion {
                position: (2.0, 2.0),
            })
            .unwrap();
        assert!(queued.record_release(0x110, (2.0, 2.0)).unwrap());
        assert!(matches!(
            queued.events.as_slice(),
            [
                QueuedInputEvent::Button { pressed: true, .. },
                QueuedInputEvent::Motion {
                    position: (2.0, 2.0)
                },
                QueuedInputEvent::Button { pressed: false, .. }
            ]
        ));

        queued
            .push(QueuedInputEvent::Key {
                keycode: 30,
                pressed: true,
            })
            .unwrap();
        assert!(!queued.record_key_release(31).unwrap());
        assert!(queued.record_key_release(30).unwrap());
        assert!(matches!(
            queued.events.as_slice(),
            [
                ..,
                QueuedInputEvent::Key {
                    keycode: 30,
                    pressed: true
                },
                QueuedInputEvent::Key {
                    keycode: 30,
                    pressed: false
                }
            ]
        ));
    }

    #[test]
    fn focus_completion_matches_generation_not_a_repeated_page_target() {
        let page = PageId(uuid::Uuid::new_v4());
        let latest = PageHandoff {
            generation: 3,
            target: page,
            phase: HandoffPhase::Requested,
            input_generation: None,
        };

        assert_eq!(matching_handoff(Some(latest), 1), None);
        assert_eq!(matching_handoff(Some(latest), 3), Some(latest));
    }

    #[test]
    fn failed_handoff_cancels_close_without_an_input_barrier() {
        let page = PageId(uuid::Uuid::new_v4());
        let failed = PageHandoff {
            generation: 3,
            target: page,
            phase: HandoffPhase::Failed,
            input_generation: None,
        };

        assert_eq!(
            close_transition(Some(failed), page),
            CloseTransition::CancelRequested
        );
        assert!(!frame_is_eligible(Some(failed), u64::MAX));
    }

    #[test]
    fn pre_response_frame_cannot_complete_focus_without_configure_barrier() {
        let page = PageId(uuid::Uuid::new_v4());
        let mut handoff = Some(PageHandoff {
            generation: 1,
            target: page,
            phase: HandoffPhase::Focusing,
            input_generation: Some(1),
        });

        // A target-looking frame may arrive before the activation RPC reply.
        assert!(!frame_is_eligible(handoff, 0));

        // RPC completion installs a configure barrier. No ordinary later frame
        // can unblock presentation; only the post-ACK barrier commit can.
        handoff.as_mut().unwrap().phase = HandoffPhase::AwaitingFrame { barrier: 7 };
        assert!(!frame_is_eligible(handoff, 0));
        assert!(frame_is_eligible(handoff, 7));
        assert_ne!(handoff.unwrap().phase, HandoffPhase::Ready);
        complete_frame_handoff(&mut handoff, 7);
        assert_eq!(handoff.unwrap().phase, HandoffPhase::Ready);
        assert_eq!(handoff.unwrap().input_generation, Some(1));
    }

    #[test]
    fn queued_handoff_target_close_is_cancelled_not_treated_as_inactive() {
        let page = PageId(uuid::Uuid::new_v4());
        let other = PageId(uuid::Uuid::new_v4());
        let mut handoff = PageHandoff {
            generation: 1,
            target: page,
            phase: HandoffPhase::Requested,
            input_generation: None,
        };
        assert_eq!(
            close_transition(Some(handoff), page),
            CloseTransition::CancelRequested
        );
        handoff.phase = HandoffPhase::Focusing;
        handoff.input_generation = Some(3);
        assert_eq!(
            close_transition(Some(handoff), page),
            CloseTransition::FreezeActive
        );
        assert_eq!(
            close_transition(Some(handoff), other),
            CloseTransition::Inactive
        );
    }
}
