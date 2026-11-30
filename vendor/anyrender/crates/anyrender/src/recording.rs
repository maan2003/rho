use std::sync::Arc;

use crate::filters::FilterImage;
use crate::{
    AntiAliasing, BoxShadowKind, Filter, Glyph, MaskMode, NonUniformRoundedRect, NormalizedCoord,
    Paint, PaintRef, PaintScene, RenderContext,
};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape, Stroke, Vec2};
use peniko::{BlendMode, Color, Fill, FontData, Style, StyleRef};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

const DEFAULT_TOLERANCE: f64 = 0.1;

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum RenderCommand<Font = FontData, Brush = Paint, Image = FilterImage> {
    /// Pushes a new layer clipped by the specified shape and composed with previous layers using the specified blend mode.
    /// Every drawing command after this call will be clipped by the shape until the layer is popped.
    /// However, the transforms are not saved or modified by the layer stack.
    PushLayer(LayerCommand<Image>),
    /// Pushes a new clip layer clipped by the specified shape.
    /// Every drawing command after this call will be clipped by the shape until the layer is popped.
    /// However, the transforms are not saved or modified by the layer stack.
    PushClipLayer(ClipCommand),
    /// Pushes a new mask layer clipped by the specified shape.
    /// Content drawn until the layer is popped is used as a mask for the content drawn before it.
    /// Everything outside of the clip shape counts as fully masked.
    PushMaskLayer(MaskLayerCommand),
    /// Pops the current layer.
    PopLayer,
    /// Strokes a shape using the specified style and brush.
    Stroke(StrokeCommand<Brush>),
    /// Fills a shape using the specified style and brush.
    Fill(FillCommand<Brush>),
    /// Draws a run of glyphs
    GlyphRun(GlyphRunCommand<Font, Brush>),
    /// Draw a rounded rectangle blurred with a gaussian filter.
    BoxShadow(BoxShadowCommand),
}

/// A recorded shape, which replays as the rect it was recorded from when it is one. A rect is
/// recorded as the path it draws (`Rect::path_elements`), which holds all of it, and painters
/// draw a rect far faster than a path, a clip most of all.
struct Recorded<'a>(&'a BezPath);

impl Shape for Recorded<'_> {
    type PathElementsIter<'iter>
        = <BezPath as Shape>::PathElementsIter<'iter>
    where
        Self: 'iter;

    fn path_elements(&self, tolerance: f64) -> Self::PathElementsIter<'_> {
        self.0.path_elements(tolerance)
    }

    fn to_path(&self, _tolerance: f64) -> BezPath {
        self.0.clone()
    }

    fn area(&self) -> f64 {
        self.0.area()
    }

    fn perimeter(&self, accuracy: f64) -> f64 {
        self.0.perimeter(accuracy)
    }

    fn winding(&self, point: Point) -> i32 {
        self.0.winding(point)
    }

    fn bounding_box(&self) -> Rect {
        self.0.bounding_box()
    }

    fn as_path_slice(&self) -> Option<&[PathEl]> {
        Some(self.0.elements())
    }

    /// The rect whose path this is, element for element, so that it draws the same, dashes
    /// and all
    fn as_rect(&self) -> Option<Rect> {
        match *self.0.elements() {
            [
                PathEl::MoveTo(p0),
                PathEl::LineTo(p1),
                PathEl::LineTo(p2),
                PathEl::LineTo(p3),
                PathEl::ClosePath,
            ] if p1 == Point::new(p2.x, p0.y) && p3 == Point::new(p0.x, p2.y) => {
                Some(Rect::new(p0.x, p0.y, p2.x, p2.y))
            }
            _ => None,
        }
    }
}

impl RenderCommand {
    /// Apply the specific transform to the command
    fn apply_transform(mut self, transform: Affine) -> Self {
        match &mut self {
            RenderCommand::PushLayer(cmd) => cmd.transform = transform * cmd.transform,
            RenderCommand::PushClipLayer(cmd) => cmd.transform = transform * cmd.transform,
            RenderCommand::PushMaskLayer(cmd) => cmd.transform = transform * cmd.transform,
            RenderCommand::PopLayer => {}
            RenderCommand::Stroke(cmd) => cmd.transform = transform * cmd.transform,
            RenderCommand::Fill(cmd) => cmd.transform = transform * cmd.transform,
            RenderCommand::GlyphRun(cmd) => cmd.transform = transform * cmd.transform,
            RenderCommand::BoxShadow(cmd) => cmd.transform = transform * cmd.transform,
        };

        self
    }
}

/// Pushes a new layer clipped by the specified shape and composed with previous layers using the specified blend mode.
/// Every drawing command after this call will be clipped by the shape until the layer is popped.
/// However, the transforms are not saved or modified by the layer stack.
#[derive(Clone, Debug, PartialEq)]
///
/// `Image` is the content of the filters' `feImage` primitives.
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct LayerCommand<Image = FilterImage> {
    #[cfg_attr(feature = "serde", serde(default))]
    pub fill: Fill,
    pub blend: BlendMode,
    pub alpha: f32,
    pub transform: Affine,
    #[cfg_attr(feature = "serde", serde(with = "svg_path"))]
    pub clip: BezPath, // TODO: more shape options
    pub filter: Option<Arc<Filter<Image>>>,
    pub backdrop_filter: Option<Arc<Filter<Image>>>,
}

/// Pushes a new clip layer clipped by the specified shape.
/// Every drawing command after this call will be clipped by the shape until the layer is popped.
/// However, the transforms are not saved or modified by the layer stack.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ClipCommand {
    #[cfg_attr(feature = "serde", serde(default))]
    pub fill: Fill,
    pub transform: Affine,
    #[cfg_attr(feature = "serde", serde(with = "svg_path"))]
    pub clip: BezPath, // TODO: more shape options
}

/// Pushes a new mask layer clipped by the specified shape.
/// Content drawn until the layer is popped is used as a mask for the content drawn before it.
/// Everything outside of the clip shape counts as fully masked.
/// However, the transforms are not saved or modified by the layer stack.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct MaskLayerCommand {
    #[cfg_attr(feature = "serde", serde(default))]
    pub fill: Fill,
    pub mode: MaskMode,
    pub transform: Affine,
    #[cfg_attr(feature = "serde", serde(with = "svg_path"))]
    pub clip: BezPath, // TODO: more shape options
}

/// Strokes a shape using the specified style and brush.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct StrokeCommand<Brush = Paint> {
    pub style: Stroke,
    pub transform: Affine,
    pub brush: Brush, // TODO: review ownership to avoid cloning. Should brushes be a "resource"?
    pub brush_transform: Option<Affine>,
    #[cfg_attr(feature = "serde", serde(with = "svg_path"))]
    pub shape: BezPath, // TODO: more shape options
    /// Whether the edges are anti-aliased.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "AntiAliasing::is_enabled")
    )]
    pub anti_aliasing: AntiAliasing,
}

/// Fills a shape using the specified style and brush.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FillCommand<Brush = Paint> {
    pub fill: Fill,
    pub transform: Affine,
    pub brush: Brush, // TODO: review ownership to avoid cloning. Should brushes be a "resource"?
    pub brush_transform: Option<Affine>,
    #[cfg_attr(feature = "serde", serde(with = "svg_path"))]
    pub shape: BezPath, // TODO: more shape options
    /// Whether the edges are anti-aliased.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "AntiAliasing::is_enabled")
    )]
    pub anti_aliasing: AntiAliasing,
}

/// Draws a run of glyphs
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct GlyphRunCommand<Font = FontData, Brush = Paint> {
    pub font_data: Font,
    pub font_size: f32,
    pub hint: bool,
    pub normalized_coords: Vec<NormalizedCoord>,
    #[cfg_attr(feature = "serde", serde(default = "Default::default"))]
    pub embolden: kurbo::Vec2,
    pub style: Style,
    pub brush: Brush,
    pub brush_alpha: f32,
    /// Transform of the positioned run.
    pub transform: Affine,
    /// Per-glyph transform in y-down space, applied after sizing and before positioning.
    pub glyph_transform: Option<Affine>,
    pub glyphs: Vec<Glyph>,
    /// Whether the edges are anti-aliased.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "AntiAliasing::is_enabled")
    )]
    pub anti_aliasing: AntiAliasing,
}

/// Draw a box shadow cast by a box
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct BoxShadowCommand {
    pub transform: Affine,
    pub box_shape: NonUniformRoundedRect,
    pub offset: Vec2,
    pub spread: f64,
    pub std_dev: f64,
    pub color: Color,
    pub kind: BoxShadowKind,
}

/// A recording of a Scene or Scene Fragment stored as plain data types that can be stored
/// and passed around.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub tolerance: f64,
    pub commands: Vec<RenderCommand>,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            tolerance: DEFAULT_TOLERANCE,
            commands: Vec::new(),
        }
    }
}

impl Scene {
    /// Create a new empty
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_tolerance(tolerance: f64) -> Self {
        Self {
            tolerance,
            commands: Vec::new(),
        }
    }

    fn convert_paint(&mut self, paint_ref: PaintRef<'_>) -> Paint {
        match paint_ref {
            Paint::Solid(color) => Paint::Solid(color),
            Paint::Gradient(gradient) => Paint::Gradient(gradient.clone()),
            Paint::Image(image) => Paint::Image(image.to_owned()),
            // TODO: handle this somehow
            Paint::Resource(id) => Paint::Resource(id),
            Paint::Custom(_) => Paint::Solid(Color::TRANSPARENT),
            Paint::Pattern(pattern) => Paint::Pattern(pattern.clone()),
        }
    }

    /// Draw the recorded commands into `painter`, transformed by `transform`.
    pub fn replay<S: PaintScene + ?Sized>(&self, painter: &mut S, transform: Affine) {
        for cmd in &self.commands {
            cmd.replay(painter, transform);
        }
    }
}

impl RenderCommand {
    /// Draw the command into `painter`, transformed by `transform`.
    pub fn replay<S: PaintScene + ?Sized>(&self, painter: &mut S, transform: Affine) {
        match self {
            RenderCommand::PushLayer(cmd) => painter.push_layer(
                cmd.fill,
                cmd.blend,
                cmd.alpha,
                transform * cmd.transform,
                &Recorded(&cmd.clip),
                cmd.filter.clone(),
                cmd.backdrop_filter.clone(),
            ),
            RenderCommand::PushClipLayer(cmd) => {
                painter.push_clip_layer(cmd.fill, transform * cmd.transform, &Recorded(&cmd.clip))
            }
            RenderCommand::PushMaskLayer(cmd) => painter.push_mask_layer(
                cmd.fill,
                cmd.mode,
                transform * cmd.transform,
                &Recorded(&cmd.clip),
            ),
            RenderCommand::PopLayer => painter.pop_layer(),
            RenderCommand::Stroke(cmd) => painter.stroke(
                &cmd.style,
                transform * cmd.transform,
                cmd.brush.as_ref(),
                cmd.brush_transform,
                &Recorded(&cmd.shape),
                cmd.anti_aliasing,
            ),
            RenderCommand::Fill(cmd) => painter.fill(
                cmd.fill,
                transform * cmd.transform,
                cmd.brush.as_ref(),
                cmd.brush_transform,
                &Recorded(&cmd.shape),
                cmd.anti_aliasing,
            ),
            RenderCommand::GlyphRun(cmd) => painter.draw_glyphs(
                &cmd.font_data,
                cmd.font_size,
                cmd.hint,
                &cmd.normalized_coords,
                cmd.embolden,
                &cmd.style,
                cmd.brush.as_ref(),
                cmd.brush_alpha,
                transform * cmd.transform,
                cmd.glyph_transform,
                cmd.glyphs.iter().copied(),
                cmd.anti_aliasing,
            ),
            RenderCommand::BoxShadow(cmd) => painter.draw_box_shadow(
                transform * cmd.transform,
                &cmd.box_shape,
                cmd.offset,
                cmd.spread,
                cmd.std_dev,
                cmd.color,
                cmd.kind,
            ),
        }
    }
}

impl RenderContext for Scene {}
impl PaintScene for Scene {
    fn reset(&mut self) {
        self.commands.clear()
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        let blend = blend.into();
        let clip = clip.into_path(self.tolerance);
        let layer = LayerCommand {
            fill,
            blend,
            alpha,
            transform,
            clip,
            filter,
            backdrop_filter,
        };
        self.commands.push(RenderCommand::PushLayer(layer));
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        let clip = clip.into_path(self.tolerance);
        let layer = ClipCommand {
            fill,
            transform,
            clip,
        };
        self.commands.push(RenderCommand::PushClipLayer(layer));
    }

    fn push_mask_layer(
        &mut self,
        fill: Fill,
        mode: MaskMode,
        transform: Affine,
        clip: &impl Shape,
    ) {
        let clip = clip.into_path(self.tolerance);
        let layer = MaskLayerCommand {
            fill,
            mode,
            transform,
            clip,
        };
        self.commands.push(RenderCommand::PushMaskLayer(layer));
    }

    fn pop_layer(&mut self) {
        self.commands.push(RenderCommand::PopLayer);
    }

    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        paint_ref: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        let shape = shape.into_path(self.tolerance);
        let brush = self.convert_paint(paint_ref.into());
        let stroke = StrokeCommand {
            style: style.clone(),
            transform,
            brush,
            brush_transform,
            shape,
            anti_aliasing,
        };
        self.commands.push(RenderCommand::Stroke(stroke));
    }

    fn fill<'a>(
        &mut self,
        style: Fill,
        transform: Affine,
        paint: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        let shape = shape.into_path(self.tolerance);
        let brush = self.convert_paint(paint.into());
        let fill = FillCommand {
            fill: style,
            transform,
            brush,
            brush_transform,
            shape,
            anti_aliasing,
        };
        self.commands.push(RenderCommand::Fill(fill));
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'a mut self,
        font: &'a FontData,
        font_size: f32,
        hint: bool,
        normalized_coords: &'a [NormalizedCoord],
        embolden: kurbo::Vec2,
        style: impl Into<StyleRef<'a>>,
        paint_ref: impl Into<PaintRef<'a>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph>,
        anti_aliasing: AntiAliasing,
    ) {
        let brush = self.convert_paint(paint_ref.into());
        let glyph_run = GlyphRunCommand {
            font_data: font.clone(),
            font_size,
            hint,
            normalized_coords: normalized_coords.to_vec(),
            embolden,
            style: style.into().to_owned(),
            brush,
            brush_alpha,
            transform,
            glyph_transform,
            glyphs: glyphs.into_iter().collect(),
            anti_aliasing,
        };
        self.commands.push(RenderCommand::GlyphRun(glyph_run));
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        box_shape: &NonUniformRoundedRect,
        offset: Vec2,
        spread: f64,
        std_dev: f64,
        color: Color,
        kind: BoxShadowKind,
    ) {
        let box_shadow = BoxShadowCommand {
            transform,
            box_shape: *box_shape,
            offset,
            spread,
            std_dev,
            color,
            kind,
        };
        self.commands.push(RenderCommand::BoxShadow(box_shadow));
    }

    fn append_scene(&mut self, scene: Scene, scene_transform: Affine) {
        self.commands.extend(
            scene
                .commands
                .into_iter()
                .map(|cmd| cmd.apply_transform(scene_transform)),
        );
    }
}

/// Serde helper for serializing `BezPath` as an SVG path string.
#[cfg(feature = "serde")]
mod svg_path {
    use kurbo::BezPath;
    use serde::{self, Deserialize, Deserializer, Serializer};

    use crate::svg_path_parser;

    pub fn serialize<S>(path: &BezPath, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&path.to_svg())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<BezPath, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        svg_path_parser::parse_svg_path(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::Recorded;
    use kurbo::{BezPath, Rect, Shape};

    #[test]
    fn a_recorded_rect_replays_as_that_rect() {
        // Drawn from its right edge leftwards: a rect need not be normalized
        let rect = Rect::new(30.0, 2.5, -4.0, 17.0);
        let path = rect.to_path(0.1);
        assert_eq!(Recorded(&path).as_rect(), Some(rect));
        assert!(
            Recorded(&path)
                .path_elements(0.1)
                .eq(rect.path_elements(0.1))
        );
    }

    #[test]
    fn a_path_that_is_not_drawn_as_a_rect_replays_as_a_path() {
        // The same corners the other way round: a stroke's dashes would start elsewhere
        let mut reversed = BezPath::new();
        reversed.move_to((0.0, 0.0));
        reversed.line_to((0.0, 10.0));
        reversed.line_to((20.0, 10.0));
        reversed.line_to((20.0, 0.0));
        reversed.close_path();
        assert_eq!(Recorded(&reversed).as_rect(), None);

        let mut skewed = BezPath::new();
        skewed.move_to((0.0, 0.0));
        skewed.line_to((20.0, 0.0));
        skewed.line_to((20.0, 10.0));
        skewed.line_to((1.0, 10.0));
        skewed.close_path();
        assert_eq!(Recorded(&skewed).as_rect(), None);

        let open: BezPath = Rect::new(0.0, 0.0, 20.0, 10.0)
            .path_elements(0.1)
            .take(4)
            .collect();
        assert_eq!(Recorded(&open).as_rect(), None);
    }
}
