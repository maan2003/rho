//! Rounding of unrounded layouts into final layouts, limited to the boxes whose layout changed.
//!
//! Rounding is done in the root's coordinates, so that adjacent boxes never gain gaps or overlaps:
//! a box's final layout depends only on its unrounded layout, its position and its parent's
//! position. A box needs re-rounding only when layout wrote its unrounded layout or it moved, and it
//! moves only when layout wrote its location or its parent moved. Layout marks each box it writes
//! [`NodeFlags::LAYOUT_WRITTEN`] and its layout ancestors [`NodeFlags::LAYOUT_WRITTEN_BELOW`];
//! rounding walks only the marked paths and the subtrees of boxes whose position differs from the
//! one they were last rounded at. Non-incremental layout rounds every box.

use blitz_traits::node_id::NodeId as DomNodeId;

use crate::node::NodeFlags;
use crate::tree::NodeTree;

/// The flags that send rounding to a box.
pub(super) const MARKED: NodeFlags =
    NodeFlags::LAYOUT_WRITTEN.union(NodeFlags::LAYOUT_WRITTEN_BELOW);

impl NodeTree {
    /// Record that layout wrote the node's unrounded layout, so that the next rounding pass
    /// re-rounds it. Must be called after every such write.
    pub(crate) fn mark_layout_written(&mut self, node_id: DomNodeId) {
        let node = &mut self[node_id];
        node.flags.insert(NodeFlags::LAYOUT_WRITTEN);
        let mut parent = node.layout_parent.get();
        while let Some(parent_id) = parent {
            let Some(node) = self.get_mut(parent_id) else {
                break;
            };
            // Its ancestors were marked along with it.
            if node.flags.contains(NodeFlags::LAYOUT_WRITTEN_BELOW) {
                break;
            }
            node.flags.insert(NodeFlags::LAYOUT_WRITTEN_BELOW);
            parent = node.layout_parent.get();
        }
    }
}

// Without `writing-mode`; `layout::writing_mode` rounds with it.
#[cfg(not(feature = "writing-mode"))]
mod rounding {
    use taffy::{Layout, NodeId, Point, RoundTree as _, TraversePartialTree as _};

    use super::MARKED;
    use crate::dom_node_id;
    use crate::layout::LayoutPassState;
    use crate::node::NodeFlags;

    impl LayoutPassState<'_> {
        /// Round the layout of the boxes layout wrote, and of the boxes they moved, or of every
        /// box if `all`, into `final_layout`. Replaces `taffy::round_layout`, with the same
        /// arithmetic.
        pub(crate) fn round_layout(&mut self, root: NodeId, all: bool) {
            self.round_layout_inner(root, Point::ZERO, all);
        }

        fn round_layout_inner(&mut self, node_id: NodeId, parent_pos: Point<f32>, all: bool) {
            let node = &mut self.nodes[dom_node_id(node_id)];
            let flags = node.flags;
            node.flags.remove(MARKED);
            let unrounded = *node.unrounded_layout();
            let pos = Point {
                x: parent_pos.x + unrounded.location.x,
                y: parent_pos.y + unrounded.location.y,
            };
            let data = node.layout_data_mut();
            let moved = data.rounded_position != pos;
            if all || moved || flags.contains(NodeFlags::LAYOUT_WRITTEN) {
                data.rounded_position = pos;
                let layout = round(&unrounded, parent_pos, pos);
                self.set_final_layout(node_id, &layout);
            }
            if !all && !moved && !flags.contains(NodeFlags::LAYOUT_WRITTEN_BELOW) {
                return;
            }

            // Out-of-flow children are visited through their containing block's hoisted children,
            // as their location is relative to it.
            for index in 0..self.child_count(node_id) {
                let child = self.get_child_id(node_id, index);
                if !self.is_out_of_flow(child) && (all || moved || self.is_marked(child)) {
                    self.round_layout_inner(child, pos, all);
                }
            }
            for index in 0..self.hoisted_child_count(node_id) {
                let child = self.get_hoisted_child_id(node_id, index);
                if all || moved || self.is_marked(child) {
                    self.round_layout_inner(child, pos, all);
                }
            }
        }

        fn is_marked(&self, node_id: NodeId) -> bool {
            self.nodes[dom_node_id(node_id)].flags.intersects(MARKED)
        }
    }

    /// `taffy::round_layout`'s rounding of one box at `pos`, whose parent is at `parent_pos`.
    fn round(unrounded: &Layout, parent_pos: Point<f32>, pos: Point<f32>) -> Layout {
        // Taffy's rounding, which differs from `f32::round` for negative halves.
        let r = |value: f32| (value + 0.5).floor();
        let size = unrounded.size;
        let mut layout = *unrounded;
        layout.location.x = r(pos.x) - r(parent_pos.x);
        layout.location.y = r(pos.y) - r(parent_pos.y);
        layout.size.width = r(pos.x + size.width) - r(pos.x);
        layout.size.height = r(pos.y + size.height) - r(pos.y);
        layout.scrollbar_size.width = r(unrounded.scrollbar_size.width);
        layout.scrollbar_size.height = r(unrounded.scrollbar_size.height);
        let from_left = |v: f32| r(pos.x + v) - r(pos.x);
        let from_top = |v: f32| r(pos.y + v) - r(pos.y);
        let from_right = |v: f32| r(pos.x + size.width) - r(pos.x + size.width - v);
        let from_bottom = |v: f32| r(pos.y + size.height) - r(pos.y + size.height - v);
        layout.border.left = from_left(unrounded.border.left);
        layout.border.right = from_right(unrounded.border.right);
        layout.border.top = from_top(unrounded.border.top);
        layout.border.bottom = from_bottom(unrounded.border.bottom);
        layout.padding.left = from_left(unrounded.padding.left);
        layout.padding.right = from_right(unrounded.padding.right);
        layout.padding.top = from_top(unrounded.padding.top);
        layout.padding.bottom = from_bottom(unrounded.padding.bottom);

        let overflow = unrounded.scrollable_overflow_rect.rect();
        // Keep left/top -0.0; `ScrollableOverflow::new` only re-packs right/bottom signs from
        // reversed.
        let edge = |offset: f32, edge: f32| {
            let rounded = r(offset + edge) - r(offset);
            if rounded == 0.0 {
                rounded.copysign(edge)
            } else {
                rounded
            }
        };
        layout.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
            taffy::Rect {
                left: edge(pos.x, overflow.left),
                right: edge(pos.x, overflow.right),
                top: edge(pos.y, overflow.top),
                bottom: edge(pos.y, overflow.bottom),
            },
            unrounded.scrollable_overflow_rect.is_reversed(),
        );
        layout
    }
}
