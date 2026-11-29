use blitz_traits::{
    events::{BlitzWheelEvent, BlitzWheelPhase, BlitzWheelSource},
    node_id::NodeId,
};

use web_time::{Duration, Instant};

use crate::BaseDocument;
use crate::layout::multicol;
use crate::scrolling::ScrollTarget;
use crate::util::Point;

/// The axes a wheel event's default scroll moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WheelAxes {
    #[default]
    Both,
    Horizontal,
    Vertical,
}

/// Locks a trackpad scroll gesture to its main axis, as browsers do. Swipes are rarely
/// straight, so without a lock a vertical swipe also nudges horizontal scrollers sideways.
///
/// Each event is locked by the gesture's recent movement, as in Chromium: to an axis while
/// the movement mostly follows it, and to neither while it is diagonal. So a gesture that
/// turns unlocks and can lock again. Momentum scrolling carries on from the gesture it
/// follows. Events from devices that report no gestures scroll as they come.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum WheelGesture {
    /// No gesture is under way: events scroll both axes.
    #[default]
    Idle,
    /// A gesture is under way. `recent` is how far it has moved along each axis, counting
    /// each event's movement for less as newer events arrive.
    Active { recent: (f64, f64) },
    /// The fingers have lifted from a gesture. Momentum scrolling that follows directly
    /// carries on from its recent movement.
    Lifted { recent: (f64, f64) },
}

impl WheelGesture {
    /// An event locks to an axis when the recent movement along that axis is at least this
    /// many times the movement along the other.
    const LOCK_RATIO: f64 = 2.0;
    /// How much of the recent movement is kept each time an event arrives.
    const DECAY: f64 = 0.8;

    /// Place a wheel event in the gesture, returning the axes its default scroll moves.
    ///
    /// Every wheel event must pass through here exactly once, including those whose default
    /// scroll is prevented, or the gesture loses track of where it starts and ends.
    pub(crate) fn track(&mut self, event: &BlitzWheelEvent) -> WheelAxes {
        if event.source == BlitzWheelSource::Wheel {
            *self = Self::Idle;
            return WheelAxes::Both;
        }

        let started = event.phase == BlitzWheelPhase::Started;
        let recent = match *self {
            Self::Lifted { recent } if started && event.source == BlitzWheelSource::Momentum => {
                recent
            }
            _ if started => (0.0, 0.0),
            Self::Active { recent } => recent,
            Self::Idle | Self::Lifted { .. } => {
                *self = Self::Idle;
                return WheelAxes::Both;
            }
        };

        let (x, y) = event.delta.to_pixels(WHEEL_LINE_PX);
        let x = recent.0 * Self::DECAY + x.abs();
        let y = recent.1 * Self::DECAY + y.abs();
        let axes = if y >= x * Self::LOCK_RATIO {
            WheelAxes::Vertical
        } else if x >= y * Self::LOCK_RATIO {
            WheelAxes::Horizontal
        } else {
            WheelAxes::Both
        };

        *self = match event.phase {
            BlitzWheelPhase::Ended if event.source == BlitzWheelSource::Finger => {
                Self::Lifted { recent: (x, y) }
            }
            BlitzWheelPhase::Ended | BlitzWheelPhase::Cancelled => Self::Idle,
            BlitzWheelPhase::Started | BlitzWheelPhase::Moved => Self::Active { recent: (x, y) },
        };
        axes
    }
}

/// How far (in CSS pixels) a wheel event scrolls for each line of its delta.
const WHEEL_LINE_PX: f64 = 20.0;

pub(crate) fn handle_wheel(doc: &mut BaseDocument, _: NodeId, event: BlitzWheelEvent) {
    let (scroll_x, scroll_y) = event.delta.to_pixels(WHEEL_LINE_PX);
    let (scroll_x, scroll_y) = match doc.wheel_gesture.track(&event) {
        WheelAxes::Both => (scroll_x, scroll_y),
        WheelAxes::Horizontal => (scroll_x, 0.0),
        WheelAxes::Vertical => (0.0, scroll_y),
    };

    let strip = doc.snapping_strip(doc.get_hover_node_id());
    let offset = |doc: &BaseDocument, id: NodeId| doc.nodes[id].scroll_offset().x;
    let before = strip.map(|id| offset(doc, id));
    let has_changed = doc.scroll_chain_by(doc.get_hover_node_id(), scroll_x, scroll_y);
    let moved = strip.filter(|&id| Some(offset(doc, id)) != before);
    doc.track_column_snap(&event, moved);
    if has_changed {
        doc.shell_provider.request_redraw();
    }
}

/// A strip of columns (rho's column snap, `--rho-column-snap` in [`multicol`]) the wheel moved
/// sideways, waiting to settle on columns' edges.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ColumnSnap {
    /// The multicol container.
    node: NodeId,
    /// When it settles: `None` while a gesture still moves.
    due: Option<Instant>,
}

impl ColumnSnap {
    /// How long the wheel is still before a strip settles: longer than between a mouse
    /// wheel's notches, and than between the fingers lifting and momentum starting.
    const QUIET: Duration = Duration::from_millis(120);
    /// How long settling takes, in milliseconds.
    const SETTLE_MS: f64 = 140.0;
}

impl BaseDocument {
    /// The nearest multicol container with rho's column snap that `node` is in.
    fn snapping_strip(&self, node: Option<NodeId>) -> Option<NodeId> {
        let mut current = node;
        while let Some(id) = current {
            let node = &self.nodes[id];
            let snaps = node
                .primary_styles()
                .is_some_and(|s| multicol::column_snap(&s).is_some());
            if snaps && node.element_data().is_some_and(|el| el.multicol.is_some()) {
                return Some(id);
            }
            current = node.parent;
        }
        None
    }

    /// Note when the strip that `event` moved sideways, if any, settles: once the wheel is
    /// still. A gesture still under way puts settling off until it ends.
    fn track_column_snap(&mut self, event: &BlitzWheelEvent, moved: Option<NodeId>) {
        use BlitzWheelPhase::{Cancelled, Ended, Moved, Started};
        use BlitzWheelSource::{Finger, Momentum};
        let now = Instant::now();
        let due = match (event.source, event.phase) {
            (Finger | Momentum, Started | Moved) => None,
            // Momentum may follow the fingers lifting.
            (Finger, Ended) => Some(now + ColumnSnap::QUIET),
            (Finger | Momentum, Ended | Cancelled) => Some(now),
            // A mouse wheel's notches have no gesture: they end when they stop coming.
            _ => Some(now + ColumnSnap::QUIET),
        };
        match (moved, &mut self.column_snap) {
            (Some(node), snap) => *snap = Some(ColumnSnap { node, due }),
            (None, Some(snap)) => snap.due = due,
            (None, None) => return,
        }
        if due.is_some() {
            self.shell_provider.request_redraw();
        }
    }

    /// Whether a strip waits for its time to settle, so frames must go on until it does.
    pub(crate) fn column_snap_waits(&self) -> bool {
        self.column_snap.is_some_and(|snap| snap.due.is_some())
    }

    /// Settle the strip the wheel left, once its time comes: scroll it to the columns'
    /// edges near where it rests, if any are near enough.
    pub(crate) fn resolve_column_snap(&mut self) {
        let Some(ColumnSnap {
            node,
            due: Some(due),
        }) = self.column_snap
        else {
            return;
        };
        if Instant::now() < due {
            return;
        }
        self.column_snap = None;
        let Some(strip) = self.nodes.get(node) else {
            return;
        };
        let Some(tolerance) = strip
            .primary_styles()
            .and_then(|s| multicol::column_snap(&s))
        else {
            return;
        };
        let Some(columns) = strip.element_data().and_then(|el| el.multicol.as_deref()) else {
            return;
        };
        let target = ScrollTarget::Node(node);
        let (current, _, max) = self.scroll_state(target, false);
        let Some(x) = columns.snap_offset(current.x as f32, max.x as f32, tolerance) else {
            return;
        };
        let x = f64::from(x);
        if (x - current.x).abs() >= 0.5 {
            let end = Point { x, y: current.y };
            self.start_scroll_animation(target, end, ColumnSnap::SETTLE_MS);
        }
    }
}
