use std::any::Any;
use std::sync::Arc;

use anyrender::ResourceId;
use blitz_traits::events::UiEvent;
use blitz_traits::shell::ClipboardRequest;
use kurbo::{Affine, Vec2};
pub use style::properties::ComputedValues as ComputedStyles;
// use accesskit::Node as AccessKitNode;
// use taffy::{LayoutInput, LayoutOutput};

pub use anyrender::{RenderContext, Scene};

use crate::BaseDocument;
use crate::layout::replaced::IntrinsicSizes;
use crate::util::Color;

impl BaseDocument {
    pub fn can_create_surfaces(&mut self, render_context: &mut dyn RenderContext) {
        for &node_id in self.custom_widget_nodes.iter() {
            let node = &mut self.nodes[node_id];
            if let Some(widget_data) = node
                .element_data_mut()
                .and_then(|el| el.custom_widget_data_mut())
            {
                let mut render_context = ProxyRenderContext {
                    resource_ids: &mut widget_data.active_resource_ids,
                    inner: render_context,
                };

                widget_data
                    .widget
                    .can_create_surfaces(&mut render_context as _);
            }
        }
    }

    pub fn destroy_surfaces(&mut self) {
        for &node_id in self.custom_widget_nodes.iter() {
            let node = &mut self.nodes[node_id];
            if let Some(widget_data) = node
                .element_data_mut()
                .and_then(|el| el.custom_widget_data_mut())
            {
                widget_data.widget.destroy_surfaces();
            }
        }
    }
}

/// A `RenderContext` that proxies resource registrations through to an inner `RenderContext`
/// and also keeps track of the `ResourceId`s of all sucessfully registered resources so that
/// they can be automatically unregistered if the Widget's node is dropped.
pub struct ProxyRenderContext<'widget, 'rend> {
    pub resource_ids: &'widget mut Vec<ResourceId>,
    pub inner: &'rend mut dyn RenderContext,
}

impl anyrender::RenderContext for ProxyRenderContext<'_, '_> {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn Any>,
    ) -> Result<ResourceId, anyrender::RegisterResourceError> {
        let id = self.inner.try_register_custom_resource(resource)?;
        self.resource_ids.push(id);
        Ok(id)
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        self.resource_ids.retain(|id| *id != resource_id);
        self.inner.unregister_resource(resource_id);
    }

    fn renderer_specific_context(&self) -> Option<Box<dyn std::any::Any>> {
        self.inner.renderer_specific_context()
    }
}

/// How the document adjusts glyph outlines before filling them, to imitate a
/// platform's text rendering. The painter passes it to [`Widget::paint`] for
/// the widget's node, so text a widget draws weighs as the document's does.
pub trait TextInk {
    /// Whether outlines are hinted vertically.
    fn hint(&self) -> bool;

    /// How far glyphs of `font_size`, filled with `color` and drawn through
    /// `transform`, are emboldened, in the glyphs' own units (`draw_glyphs`'s
    /// `embolden`).
    fn embolden(&self, font_size: f64, color: Color, transform: Affine) -> Vec2;
}

pub trait Widget {
    // DOM lifecycle

    /// The widget was attached to the DOM
    fn connected(&mut self) {}
    /// The widget was removed from the DOM
    fn disconnected(&mut self) {}
    /// One of the widget's attributes changed
    ///
    /// Existing attributes are replayed on attachment with no old value.
    fn attribute_changed(&mut self, name: &str, old_value: Option<&str>, new_value: Option<&str>) {
        let _ = (name, old_value, new_value);
    }

    // Renderer lifecycle

    /// The renderer is active
    ///
    /// `ctx` parameter can be downcast to get access to renderer-specific contexts (e.g. the WGPU Device and Queue)
    fn can_create_surfaces(&mut self, render_ctx: &mut dyn RenderContext) {
        let _ = render_ctx;
    }
    /// The renderer is no longer active (destroy textures here)
    fn destroy_surfaces(&mut self) {}

    // Other

    /// Whether the widget currently requires redraws (e.g. because it is animating).
    ///
    /// Returning `true` causes the document to continuously schedule redraws
    /// (and hence repaints of the widget). Static widgets should return `false`.
    fn requires_redraw(&self) -> bool {
        false
    }

    /// Handle input events (mouse, keyboard, etc)
    ///
    /// A drag over the widget is refused unless the widget sets the `dropEffect` of the
    /// data transfer of the [`UiEvent::DragOver`] event to the operation that a drop
    /// would perform.
    fn handle_event(&mut self, event: &UiEvent) {
        let _ = event;
    }

    /// Whether the widget scrolls with the wheel itself. Wheel events reach the widget either
    /// way; over a widget that doesn't take them, they also scroll the nearest scrollable
    /// ancestor, as they do over any other element.
    fn takes_wheel(&self) -> bool {
        false
    }

    /// The request for the clipboard's text the widget waits on, if any: the
    /// [`UiEvent::Paste`] that answers it goes to the widget, focused or not, as it does for
    /// an editor whose page handled its paste key.
    fn awaits_paste(&self) -> Option<ClipboardRequest> {
        None
    }

    /// The widget's node gained (`true`) or lost (`false`) focus. Return `true` if the widget
    /// takes text input, to have the IME enabled while it is focused (and disabled on blur).
    fn focus_changed(&mut self, focused: bool) -> bool {
        let _ = focused;
        false
    }

    /// The widget's intrinsic dimensions: an intrinsic width, height and
    /// aspect ratio, each of which may independently be absent.
    ///
    /// An absent dimension is sized as it would be without the widget (for a
    /// replaced element, the element's own intrinsic dimension or the default
    /// object size).
    fn intrinsic_sizes(&self) -> IntrinsicSizes {
        IntrinsicSizes::default()
    }

    /// Callback for the widget to paint it's content.
    ///
    /// Output is recorded to an AnyRender `Scene`, which the widget may keep and hand out
    /// again: the painter draws it from the shared copy, so a widget whose content has not
    /// changed returns its kept scene without copying it.
    /// If the widget wants to render to a WGPU texture or similar then it should:
    ///   - Get a handle to the Device and Queue in `can_create_surfaces`
    ///   - Create it's own texture
    ///   - Pass the `ResourceId` of the paint for an Image in the AnyRender `Scene`
    ///
    /// Glyphs the widget draws take `ink`'s hinting and embolden, so that its
    /// text weighs as the document's own text does.
    fn paint(
        &mut self,
        render_ctx: &mut dyn RenderContext,
        styles: &ComputedStyles,
        ink: &dyn TextInk,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Arc<Scene> {
        let _ = (render_ctx, styles, ink, width, height, scale);
        Arc::default()
    }

    // TODO: allow for multiple nodes per widget
    // fn accessibility_tree(&mut self) -> AccessKitNode;

    // TODO: simpler layout mode?
    // fn layout(&mut self, inputs: LayoutInput, styles: &ComputedStyles) -> LayoutOutput;
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum CustomWidgetStatus {
    Suspended,
    Active,
    PendingRemoval,
}

pub struct CustomWidgetData {
    /// The custom widget
    pub widget: Box<dyn Widget>,
    /// The custom widget's status
    pub status: CustomWidgetStatus,
    /// The IDs of active resources
    /// (stored so that we can automatically unregister them if/when the widget is destroyed).
    pub active_resource_ids: Vec<ResourceId>,
}

impl CustomWidgetData {
    pub(crate) fn new(widget: Box<dyn Widget>) -> Self {
        Self {
            widget,
            status: CustomWidgetStatus::Suspended,
            active_resource_ids: Vec::new(),
        }
    }

    pub(crate) fn take_resource_ids(&mut self) -> Vec<ResourceId> {
        core::mem::take(&mut self.active_resource_ids)
    }
}
