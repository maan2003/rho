use anyrender::{AntiAliasing, PaintScene};
use blitz_dom::CopyStyleGetters;
use blitz_dom::{BaseDocument, NodeId, node::TextBrush};
use kurbo::{Affine, Rect};
use parley::{
    Affinity, Cluster, Cursor, GlyphRun, InlineBoxKind, Layout, Line, PositionedLayoutItem, Selection,
};
use peniko::Fill;
use std::sync::Arc;

use crate::color::{Color, ToColorColor as _};
use crate::text_decorations::{
    DecorationRunGeometry, DecorationStackEntry, LineDecoration, ResolvedDecoration,
    ResolvedTextShadow, WinAscentCache, draw_line_text_shadows, flush_line_decorations,
    resolve_decoration_entry,
};
use crate::{SELECTION_COLOR, TEXT_RENDERING, TextRendering};

/// Draw the backgrounds of inline elements (e.g. `<span style="background: ...">`).
///
/// Each glyph run carries the node id of the innermost inline element it belongs to
/// (via its brush). We look up that node's `background-color` and, if non-transparent,
/// fill a rectangle covering the run's advance and its font's ascent/descent so that the
/// background sits behind the text.
///
/// The inline root's own background is painted separately (as a normal block box), so
/// runs belonging to the root are skipped to avoid drawing it twice.
pub(crate) fn draw_inline_backgrounds<'a>(
    scene: &mut impl PaintScene,
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    inline_root_id: NodeId,
) {
    for line in lines {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };

            let node_id = glyph_run.style().brush.id;
            if node_id == inline_root_id {
                continue;
            }

            let Some(styles) = doc.get_node(node_id).and_then(|node| node.primary_styles()) else {
                continue;
            };

            let current_color = styles.clone_color();
            let bg_color = styles
                .get_background()
                .background_color
                .resolve_to_absolute(&current_color)
                .as_srgb_color();
            if bg_color == Color::TRANSPARENT {
                continue;
            }

            let metrics = glyph_run.run().font_metrics();
            let x = glyph_run.offset() as f64;
            let w = glyph_run.advance() as f64;
            let baseline = glyph_run.baseline() as f64;
            let y0 = baseline - metrics.ascent as f64;
            let y1 = baseline + metrics.descent as f64;
            let rect = Rect::new(x, y0, x + w, y1);

            scene.fill(
                Fill::NonZero,
                transform,
                bg_color,
                None,
                &rect,
                AntiAliasing::Enabled,
            );
        }
    }
}

/// Per glyph run values recorded while walking a line, so the line can be painted in
/// passes (shadows beneath, then glyphs) without re-resolving styles.
pub(crate) struct RunRecord {
    pub(crate) fill_color: Color,
    pub(crate) shadows: Option<Arc<[ResolvedTextShadow]>>,
}

/// Reusable scratch storage for drawing text across all inline formatting contexts in a
/// document. The vectors are cleared between uses without releasing their allocations.
#[derive(Default)]
pub(crate) struct DrawTextContext {
    stack: Vec<DecorationStackEntry>,
    path_scratch: Vec<NodeId>,
    deco_boxes: Vec<LineDecoration>,
    run_records: Vec<RunRecord>,
    win_ascent_ratios: WinAscentCache,
}

#[derive(Clone, Copy)]
pub(crate) struct TextPaintOptions {
    pub scale: f64,
    pub brush_override: Option<Color>,
    pub backdrop: Backdrop,
}

/// What is painted behind the text, which some [`TextRendering`]s weigh
/// glyphs against.
#[derive(Clone, Copy)]
pub(crate) enum Backdrop {
    /// The text's own and its ancestors' backgrounds.
    Ancestors,
    /// A colour painted over those, such as a highlight's.
    Over(Color),
}

/// Draws `lines` through `transform`. With `visible`, a rect in the space
/// `transform` maps into, a line that cannot reach it is skipped.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stroke_text<'a>(
    scene: &mut impl PaintScene,
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    options: TextPaintOptions,
    visible: Option<Rect>,
    inline_root_id: NodeId,
    context: &mut DrawTextContext,
) {
    let TextPaintOptions {
        scale,
        brush_override,
        backdrop,
    } = options;
    let DrawTextContext {
        stack,
        path_scratch,
        deco_boxes,
        run_records,
        win_ascent_ratios,
    } = context;
    stack.clear();
    path_scratch.clear();
    deco_boxes.clear();
    run_records.clear();
    let ink = GlyphInk::new(doc, inline_root_id, backdrop);

    // Persistent stack mirroring the ancestor path (inline root -> current run's
    // node) as we walk the runs. The `text-decoration-*` properties are *not*
    // inherited; instead a decoration set on an ancestor is propagated to the
    // descendant text it wraps. Rather than re-resolving styles for the whole
    // ancestor chain on every run, we cache each node's resolved values here and,
    // for each run, only resolve styles for the nodes newly descended into (popping
    // as we ascend). `path_scratch` is a reusable buffer for the run's node path.
    for line in lines {
        // Decorations accumulated for this line, keyed by decorating box, so each box is
        // painted once (spanning all its runs) using its own font — matching Firefox, which
        // draws one decoration per box rather than one stepped segment per differently-sized
        // run. Clearing preserves the allocation for the next line and inline context.
        deco_boxes.clear();
        run_records.clear();
        let mut line_has_shadows = false;
        // The underline of the text an input method is composing on this line, spanning its runs.
        let mut composing: Option<LineDecoration> = None;

        // Pass 1: resolve styles for every glyph run on the line (recording the values
        // needed to paint it) and accumulate decorations. Painting is deferred so text
        // shadows can be drawn beneath *all* of the line's text and decorations.
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let run = glyph_run.run();
            let font = run.font();
            let font_size = run.font_size();
            let metrics = run.font_metrics();
            let style = glyph_run.style();

            let css_font_size = font_size as f64 / scale;

            // Reconcile the stack with this run's ancestor path. Build the path
            // (inline root -> run node), keep the shared prefix already on the stack,
            // pop the rest, and resolve styles only for the newly-descended nodes.
            path_scratch.clear();
            let mut walk_id = Some(style.brush.id);
            while let Some(node_id) = walk_id {
                path_scratch.push(node_id);
                if node_id == inline_root_id {
                    break;
                }
                walk_id = doc.get_node(node_id).and_then(|node| node.parent);
            }
            path_scratch.reverse();

            let shared = stack
                .iter()
                .zip(path_scratch.iter())
                .take_while(|(entry, node_id)| entry.node_id == **node_id)
                .count();
            stack.truncate(shared);
            for &node_id in &path_scratch[shared..] {
                let entry = resolve_decoration_entry(doc, node_id, stack.last(), scale);
                stack.push(entry);
            }

            // The glyph colour and `text-shadow` come from the run's own node (the stack
            // top): both inherit, so the innermost inline element already carries the
            // right values. Shadows are not part of a `background-clip: text` mask, so
            // they are dropped when the brush is overridden.
            let (fill_color, shadows) = stack
                .last()
                .map(|e| (e.fill_color, e.text_shadows.clone()))
                .unwrap_or((Color::BLACK, None));
            let fill_color = brush_override.unwrap_or(fill_color);
            let shadows = shadows.filter(|_| brush_override.is_none());
            line_has_shadows |= shadows.is_some();
            run_records.push(RunRecord {
                fill_color,
                shadows,
            });

            // Accumulate this run's contribution to each decorating box on its ancestor
            // path. The decoration is drawn once per box after the whole line has been
            // walked (see `flush_line_decorations`), so mixed font sizes within a box
            // produce a single straight line rather than one stepped segment per run.
            let geometry = DecorationRunGeometry {
                baseline: glyph_run.baseline(),
                ascent: metrics.ascent,
                descent: metrics.descent,
                underline_offset: metrics.underline_offset,
                underline_size: metrics.underline_size,
                strikethrough_size: metrics.strikethrough_size,
                font: font.clone(),
                font_size,
                css_font_size,
            };
            let run_node_id = style.brush.id;
            let run_x0 = glyph_run.offset() as f64;
            let run_x1 = run_x0 + glyph_run.advance() as f64;

            for entry in stack.iter() {
                if entry.decoration.is_none() {
                    continue;
                }
                let idx = match deco_boxes.iter().position(|d| d.node_id == entry.node_id) {
                    Some(idx) => idx,
                    None => {
                        deco_boxes.push(LineDecoration {
                            node_id: entry.node_id,
                            deco: entry.decoration.clone().unwrap(),
                            min_x: f64::INFINITY,
                            max_x: f64::NEG_INFINITY,
                            own: None,
                            first: None,
                        });
                        deco_boxes.len() - 1
                    }
                };
                let acc = &mut deco_boxes[idx];
                acc.min_x = acc.min_x.min(run_x0);
                acc.max_x = acc.max_x.max(run_x1);
                if acc.first.is_none() {
                    acc.first = Some(geometry.clone());
                }
                // A run whose innermost node is the box itself is the box's own text, so
                // its font is the one Firefox positions and sizes the decoration with.
                if entry.node_id == run_node_id {
                    acc.own = Some(geometry.clone());
                }
            }

            // A text input's editor underlines the text an input method is composing.
            if style.underline.is_some() {
                let acc = composing.get_or_insert_with(|| LineDecoration {
                    node_id: run_node_id,
                    deco: ResolvedDecoration::composition_underline(fill_color),
                    min_x: f64::INFINITY,
                    max_x: f64::NEG_INFINITY,
                    own: None,
                    first: None,
                });
                acc.min_x = acc.min_x.min(run_x0);
                acc.max_x = acc.max_x.max(run_x1);
                acc.first.get_or_insert(geometry);
            }
        }

        // A line out of view draws nothing that shows, unless a shadow or a
        // decoration, which can be offset any distance, reaches in.
        if !line_has_shadows
            && deco_boxes.is_empty()
            && composing.is_none()
            && visible.is_some_and(|visible| !line_may_show(&line, transform, visible))
        {
            continue;
        }

        // Pass 2: text shadows, beneath all of the line's text and decorations.
        if line_has_shadows {
            draw_line_text_shadows(
                scene,
                &line,
                run_records,
                deco_boxes,
                win_ascent_ratios,
                transform,
                options,
                inline_root_id,
                ink,
            );
        }

        // Pass 3: the glyphs themselves.
        for (glyph_run, record) in glyph_runs(&line).zip(run_records.iter()) {
            draw_glyph_run(scene, &glyph_run, record.fill_color, transform, ink);
        }

        // Pass 4: decorations, on top of the glyphs.
        flush_line_decorations(
            scene,
            transform,
            options,
            deco_boxes,
            win_ascent_ratios,
            inline_root_id,
            line.metrics().baseline,
            None,
        );
        if let Some(composing) = composing {
            flush_line_decorations(
                scene,
                transform,
                options,
                std::slice::from_ref(&composing),
                win_ascent_ratios,
                inline_root_id,
                line.metrics().baseline,
                None,
            );
        }
    }
}

/// Whether the ink of `line`'s glyphs can reach `visible`. Glyphs ink past
/// their line box (tall accents, a large ascent in a tight line height), so
/// the box is taken a line height larger on each side.
fn line_may_show(line: &Line<'_, TextBrush>, transform: Affine, visible: Rect) -> bool {
    let metrics = line.metrics();
    let height = (metrics.block_max_coord - metrics.block_min_coord) as f64;
    let ink = Rect::new(
        metrics.offset as f64,
        metrics.block_min_coord as f64,
        (metrics.offset + metrics.advance) as f64,
        metrics.block_max_coord as f64,
    )
    .inflate(height, height);
    let ink = transform.transform_rect_bbox(ink);
    ink.x1 >= visible.x0 && ink.x0 <= visible.x1 && ink.y1 >= visible.y0 && ink.y0 <= visible.y1
}

/// The glyph runs of a line, in order (matching the order of the recorded `RunRecord`s).
pub(crate) fn glyph_runs<'a, 'b>(
    line: &'b Line<'a, TextBrush>,
) -> impl Iterator<Item = GlyphRun<'a, TextBrush>> + 'b {
    line.items().filter_map(|item| match item {
        PositionedLayoutItem::GlyphRun(glyph_run) => Some(glyph_run),
        PositionedLayoutItem::InlineBox(_) => None,
    })
}

/// How the glyphs of one inline formatting context are adjusted before
/// filling, to imitate a platform's text rendering (see [`TextRendering`]).
#[derive(Clone, Copy)]
pub(crate) enum GlyphInk {
    Outline,
    AppleSmoothing,
    /// Over `backdrop`, the colour behind the text.
    LinearLight {
        backdrop: Color,
    },
}

impl GlyphInk {
    pub(crate) fn new(doc: &BaseDocument, inline_root_id: NodeId, backdrop: Backdrop) -> Self {
        match TEXT_RENDERING {
            TextRendering::Outline => Self::Outline,
            TextRendering::AppleSmoothing => Self::AppleSmoothing,
            TextRendering::LinearLight => {
                let ancestors = backdrop_color(doc, inline_root_id);
                Self::LinearLight {
                    backdrop: match backdrop {
                        Backdrop::Ancestors => ancestors,
                        Backdrop::Over(color) => composite_over(color, ancestors),
                    },
                }
            }
        }
    }

    fn embolden(self, font_size: f64, color: Color, transform: Affine) -> kurbo::Vec2 {
        match self {
            Self::Outline => kurbo::Vec2::default(),
            Self::AppleSmoothing => font_embolden(font_size, color, transform),
            Self::LinearLight { backdrop } => linear_light_embolden(color, backdrop, transform),
        }
    }

    /// Vertical hinting snaps outlines to the pixel grid, which neither
    /// imitated platform does.
    fn hint(self) -> bool {
        matches!(self, Self::Outline)
    }
}

#[cfg(feature = "custom-widget")]
impl blitz_dom::TextInk for GlyphInk {
    fn hint(&self) -> bool {
        GlyphInk::hint(*self)
    }

    fn embolden(&self, font_size: f64, color: Color, transform: Affine) -> kurbo::Vec2 {
        GlyphInk::embolden(*self, font_size, color, transform)
    }
}

/// Draw a glyph run's glyphs in a single colour.
pub(crate) fn draw_glyph_run(
    scene: &mut impl PaintScene,
    glyph_run: &GlyphRun<'_, TextBrush>,
    color: Color,
    transform: Affine,
    ink: GlyphInk,
) {
    let run = glyph_run.run();
    let font_size = run.font_size();
    // Zero-size text is invisible, but hinting can give its glyphs ink. Fully
    // transparent text is skipped too: backends draw color (emoji) glyphs opaque.
    if font_size <= 0.0 || color.components[3] <= 0.0 {
        return;
    }
    let glyph_xform = run
        .synthesis()
        .skew()
        .map(|angle| Affine::skew(-angle.to_radians().tan() as f64, 0.0));

    let normalized_coords: &[i16] = bytemuck::cast_slice(run.normalized_coords());
    scene.draw_glyphs(
        run.font(),
        font_size,
        ink.hint(),
        normalized_coords,
        ink.embolden(font_size as f64, color, transform),
        Fill::NonZero,
        &anyrender::Paint::from(color),
        1.0,
        transform,
        glyph_xform,
        glyph_run.positioned_glyphs().map(|glyph| anyrender::Glyph {
            id: glyph.id as _,
            x: glyph.x,
            y: glyph.y,
        }),
        AntiAliasing::Enabled,
    );
}

/// The layout-space box covered by a glyph run: its advance horizontally and the font's
/// ascent/descent vertically.
pub(crate) fn glyph_run_rect(glyph_run: &GlyphRun<'_, TextBrush>) -> Rect {
    let metrics = glyph_run.run().font_metrics();
    let x0 = glyph_run.offset() as f64;
    let x1 = x0 + glyph_run.advance() as f64;
    let baseline = glyph_run.baseline() as f64;
    let y0 = baseline - metrics.ascent as f64;
    let y1 = baseline + metrics.descent as f64;
    Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
}

/// Draw selection highlight rectangles for the given byte range in a layout.
/// Uses Parley's Selection type for accurate geometry calculation.
pub(crate) fn draw_text_selection(
    scene: &mut impl PaintScene,
    layout: &Layout<TextBrush>,
    transform: Affine,
    selection_start: usize,
    selection_end: usize,
) {
    for rect in text_range_rects(layout, selection_start, selection_end) {
        scene.fill(
            Fill::NonZero,
            transform,
            SELECTION_COLOR,
            None,
            &rect,
            AntiAliasing::Enabled,
        );
    }
}

/// A line whose content reaches past the end edge of its block, cut by `text-overflow`: its
/// content from `x` on is hidden, and the marker is drawn there. In the layout's coordinates.
pub(crate) struct OverflowCut {
    pub x: f64,
    pub top: f64,
    pub bottom: f64,
    pub baseline: f64,
    /// The inline boxes (atomic inlines) past the cut, which are hidden whole.
    pub hidden_boxes: Vec<NodeId>,
}

/// The lines of `layout` whose content reaches past `end`, each cut where its content first passes
/// `end - marker_width`, so that the marker fits. Whole glyphs (a ligature with its letters) and
/// inline boxes are hidden, but a line's first one is kept even if it alone passes the cut, as
/// CSS Overflow asks: it is clipped rather than replaced by the marker. Left-to-right lines only.
pub(crate) fn overflow_cuts(
    layout: &Layout<TextBrush>,
    end: f32,
    marker_width: f32,
) -> Vec<OverflowCut> {
    let cut = end - marker_width;
    let mut cuts = Vec::new();
    for (line_index, line) in layout.lines().enumerate() {
        let mut content_end = f32::NEG_INFINITY;
        let mut hidden_from = None;
        let mut hidden_boxes = Vec::new();
        let mut first = true;
        // Each glyph, or in-flow inline box with its node, as (start, end) in visual order
        let pieces = line.items().flat_map(|item| {
            let pieces: Box<dyn Iterator<Item = (f32, f32, Option<NodeId>)>> = match item {
                PositionedLayoutItem::GlyphRun(glyph_run) => {
                    let mut pen = glyph_run.offset();
                    Box::new(glyph_run.glyphs().map(move |glyph| {
                        let start = pen;
                        pen += glyph.advance;
                        (start, pen, None)
                    }))
                }
                PositionedLayoutItem::InlineBox(inline_box)
                    if inline_box.kind == InlineBoxKind::InFlow =>
                {
                    Box::new(std::iter::once((
                        inline_box.x,
                        inline_box.x + inline_box.width,
                        Some(NodeId::from_u64(inline_box.id)),
                    )))
                }
                PositionedLayoutItem::InlineBox(_) => Box::new(std::iter::empty()),
            };
            pieces
        });
        for (start, piece_end, inline_box) in pieces {
            content_end = content_end.max(piece_end);
            if hidden_from.is_none() && !first && piece_end > cut {
                hidden_from = Some(start);
            }
            if hidden_from.is_some() {
                hidden_boxes.extend(inline_box);
            }
            first = false;
        }
        // Content that only reaches the cut fits, and the marker isn't needed. Neither is it for
        // content that passes the edge by rounding error only, as in a box as wide as its text.
        const SLACK: f32 = 1.0 / 64.0;
        let Some(mut x) = hidden_from.filter(|_| content_end > end + SLACK) else {
            continue;
        };
        let metrics = line.metrics();
        // The marker follows the last letter kept, not the spaces after it: `word…`, not `word …`
        let middle = (metrics.block_min_coord + metrics.block_max_coord) / 2.0;
        let mut kept = Cluster::from_point(layout, x + SLACK, middle)
            .and_then(|(hidden, _)| hidden.previous_visual());
        while let Some(space) = kept.filter(|kept| {
            kept.path().line_index() == line_index && kept.is_space_or_nbsp()
        }) {
            x -= space.advance();
            kept = space.previous_visual();
        }
        cuts.push(OverflowCut {
            x: x as f64,
            top: metrics.block_min_coord as f64,
            bottom: metrics.block_max_coord as f64,
            baseline: metrics.baseline as f64,
            hidden_boxes,
        });
    }
    cuts
}

/// The boxes that cover the text from byte `start` to byte `end` of `layout`, a box per line.
pub(crate) fn text_range_rects(layout: &Layout<TextBrush>, start: usize, end: usize) -> Vec<Rect> {
    let anchor = Cursor::from_byte_index(layout, start, Affinity::Downstream);
    let focus = Cursor::from_byte_index(layout, end, Affinity::Downstream);
    let mut rects = Vec::new();
    Selection::new(anchor, focus).geometry_with(layout, |rect, _line_idx| {
        rects.push(Rect::new(rect.x0, rect.y0, rect.x1, rect.y1));
    });
    rects
}

/// Approximates macOS font smoothing (stem dilation). CoreGraphics dilates each side by an amount
/// in device pixels that grows with the device ppem up to 0.3px (fitted to Safari's ink at 9-72px
/// and 1x-3x scale), and keeps dilating at large sizes, so there is no ppem cutoff. glifo applies
/// the embolden in user units, so the device amounts are divided by the transform's scale.
fn font_embolden(font_size: f64, color: Color, transform: Affine) -> kurbo::Vec2 {
    const MAX_DEVICE_EMBOLDEN: f64 = 0.3;
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let (scale_x, scale_y) = (a.hypot(b), c.hypot(d));
    let device_ppem = font_size * (a * d - b * c).abs().sqrt();
    if scale_x == 0.0 || scale_y == 0.0 || !device_ppem.is_finite() {
        return kurbo::Vec2::default();
    }
    let fs = device_ppem * embolden_scale(color);
    kurbo::Vec2::new(
        (0.0121 * fs).min(MAX_DEVICE_EMBOLDEN) / scale_x,
        (0.015125 * fs).min(MAX_DEVICE_EMBOLDEN) / scale_y,
    )
}

/// Scales Pathfinder's stem-darkening factors by the text's relative luminance. CoreText
/// dilates light text more than dark text; the points are fitted to Safari's ink for text
/// colours from black to white on black and white backgrounds.
fn embolden_scale(color: Color) -> f64 {
    const POINTS: [(f64, f64); 4] = [(0.1, 0.5), (0.125, 0.72), (0.35, 0.72), (1.0, 1.3)];
    let lum = color.discard_alpha().relative_luminance() as f64;
    let mut prev = POINTS[0];
    if lum <= prev.0 {
        return prev.1;
    }
    for point in &POINTS[1..] {
        if lum <= point.0 {
            return prev.1 + (point.1 - prev.1) * (lum - prev.0) / (point.0 - prev.0);
        }
        prev = *point;
    }
    prev.1
}

/// Approximates GPUI's text on Linux (`gpui_wgpu`). It corrects glyph coverage
/// for contrast and gamma (Windows Terminal's DirectWrite shader, at GPUI's
/// defaults: enhanced contrast 1, gamma 1.8) and blends it in linear light on
/// an sRGB framebuffer. Blending in linear light makes light text on a dark
/// backdrop heavier and dark text on a light one lighter. The outlines are
/// dilated, or eroded, in proportion to the coverage the model adds to an
/// average edge pixel; the factor makes the ink of Rho Font and sans-serif
/// text at 11-28px match the model's within about 10%. glifo applies the
/// embolden in user units, so the device amount is divided by the
/// transform's scale.
fn linear_light_embolden(color: Color, backdrop: Color, transform: Affine) -> kurbo::Vec2 {
    const DEVICE_PX_PER_COVERAGE: f64 = 0.86;
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let (scale_x, scale_y) = (a.hypot(b), c.hypot(d));
    if scale_x == 0.0 || scale_y == 0.0 {
        return kurbo::Vec2::default();
    }
    let device = DEVICE_PX_PER_COVERAGE * linear_light_added_coverage(color, backdrop);
    kurbo::Vec2::new(device / scale_x, device / scale_y)
}

/// The coverage that GPUI's text model adds, on average over edge pixels of
/// every coverage, to what a fill blended in sRGB shows: positive when it
/// shows `color` heavier over `backdrop`, negative when lighter.
fn linear_light_added_coverage(color: Color, backdrop: Color) -> f64 {
    // GPUI's gamma ratios for gamma 1.8, as `get_gamma_correction_ratios`
    // scales them.
    const GAMMA_RATIOS: [f64; 4] = [
        0.1469 * 65536.0 / 65025.0,
        -0.8911 * 256.0 / 255.0,
        1.4644 * 65536.0 / 65025.0,
        -0.3234 * 256.0 / 255.0,
    ];
    const SAMPLES: usize = 16;

    let backdrop = backdrop.discard_alpha();
    // The text colour as it shows over the backdrop.
    let [r, g, b, alpha] = color.components;
    let fg: [f64; 3] = std::array::from_fn(|i| {
        let back = backdrop.components[i];
        (alpha * [r, g, b][i] + (1.0 - alpha) * back) as f64
    });
    let bg: [f64; 3] = std::array::from_fn(|i| backdrop.components[i] as f64);
    let contrast: f64 = (0..3).map(|i| (fg[i] - bg[i]).abs()).sum();
    if contrast < 1e-6 {
        return 0.0;
    }
    let fg_linear = fg.map(srgb_to_linear);
    let bg_linear = bg.map(srgb_to_linear);
    let brightness = 0.30 * fg_linear[0] + 0.59 * fg_linear[1] + 0.11 * fg_linear[2];
    let enhanced_contrast = (4.0 * (0.75 - brightness)).clamp(0.0, 1.0);
    let [g0, g1, g2, g3] = GAMMA_RATIOS;

    let mut added = 0.0;
    for sample in 0..SAMPLES {
        let coverage = (sample as f64 + 0.5) / SAMPLES as f64;
        let k = enhanced_contrast;
        let contrasted = coverage * (k + 1.0) / (coverage * k + 1.0);
        let correction = (g0 * brightness + g1) * contrasted + (g2 * brightness + g3);
        let corrected = (contrasted + contrasted * (1.0 - contrasted) * correction).clamp(0.0, 1.0);
        // What the model shows, as coverage of an sRGB blend, weighting each
        // channel by how far the text is from the backdrop in it.
        let shown: f64 = (0..3)
            .map(|i| {
                let linear = corrected * fg_linear[i] + (1.0 - corrected) * bg_linear[i];
                (linear_to_srgb(linear) - bg[i]) * (fg[i] - bg[i]).signum()
            })
            .sum::<f64>()
            / contrast;
        added += shown - coverage;
    }
    added / SAMPLES as f64
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f64) -> f64 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// The colour behind the text of `node_id`: its own and its ancestors'
/// background colours composited, over white where they leave it
/// transparent. Background images, and boxes that overlap without being
/// ancestors, are not seen.
fn backdrop_color(doc: &BaseDocument, node_id: NodeId) -> Color {
    // Composited front to back, premultiplied.
    let mut premultiplied = [0.0f32; 3];
    let mut alpha = 0.0f32;
    let mut next = Some(node_id);
    while let Some(node) = next.and_then(|id| doc.get_node(id)) {
        if let Some(style) = node.primary_styles() {
            let layer = style
                .get_background()
                .background_color
                .resolve_to_absolute(&style.clone_color())
                .as_srgb_color();
            let weight = (1.0 - alpha) * layer.components[3];
            for (channel, value) in premultiplied.iter_mut().zip(layer.components) {
                *channel += weight * value;
            }
            alpha += weight;
            if alpha >= 1.0 - f32::EPSILON {
                break;
            }
        }
        next = node.parent;
    }
    let [r, g, b] = premultiplied.map(|channel| channel + (1.0 - alpha));
    Color::new([r, g, b, 1.0])
}

/// `color` painted over the opaque `below`.
fn composite_over(color: Color, below: Color) -> Color {
    let alpha = color.components[3];
    let [r, g, b]: [f32; 3] =
        std::array::from_fn(|i| alpha * color.components[i] + (1.0 - alpha) * below.components[i]);
    Color::new([r, g, b, 1.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::from_rgb8(r, g, b)
    }

    // Expected values come from a separate Python model of the gpui_wgpu
    // shader (linear-light blend after its contrast and gamma correction).
    #[test]
    fn linear_light_weighs_light_text_up_and_dark_text_down() {
        let cases = [
            (rgb(110, 180, 170), rgb(23, 31, 24), 0.2058),
            (rgb(255, 255, 255), rgb(0, 0, 0), 0.2856),
            (rgb(0, 0, 0), rgb(255, 255, 255), -0.2061),
            (rgb(34, 34, 34), rgb(244, 241, 234), -0.165),
            (rgb(90, 90, 90), rgb(90, 90, 90), 0.0),
        ];
        for (color, backdrop, expected) in cases {
            let added = linear_light_added_coverage(color, backdrop);
            assert!(
                (added - expected).abs() < 0.002,
                "{color:?} over {backdrop:?}: {added} != {expected}"
            );
        }
    }
}
