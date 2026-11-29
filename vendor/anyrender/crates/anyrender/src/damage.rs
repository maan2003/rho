//! Which pixels a frame changes, found by comparing its recording with the last frame's.
//!
//! A renderer that keeps its pixels from frame to frame records each frame as a [`Scene`] and
//! asks [`FrameDiff::update`] where it differs from the last one. Nobody has to say what
//! changed: two draws are the same when their commands are equal and they are drawn inside
//! equal layers. A pixel keeps its colour when every draw that covers it is matched, in the
//! same order, by a draw of the last frame. The bounds of every other draw, in both frames,
//! is damage, and only the damage is redrawn ([`RetainedImage`]).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use kurbo::{Affine, Rect, Shape};
use peniko::{Compose, Style};
use skrifa::MetadataProvider;

use crate::recording::{GlyphRunCommand, RenderCommand, Scene};
use crate::{BoxShadowGeometry, ImageRenderer, Paint, PaintScene};

/// A rectangle of whole pixels, from `x0, y0` up to but not including `x1, y1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl PixelRect {
    /// The whole of a `width` × `height` frame
    pub fn frame(width: u32, height: u32) -> Self {
        Self {
            x0: 0,
            y0: 0,
            x1: width,
            y1: height,
        }
    }

    pub fn width(&self) -> u32 {
        self.x1 - self.x0
    }

    pub fn height(&self) -> u32 {
        self.y1 - self.y0
    }

    fn area(&self) -> u64 {
        u64::from(self.width()) * u64::from(self.height())
    }

    /// The smallest rect that holds both
    pub fn union(&self, other: &Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    fn touches(&self, other: &Self) -> bool {
        self.x0 <= other.x1 && other.x0 <= self.x1 && self.y0 <= other.y1 && other.y0 <= self.y1
    }

    /// The rect as kurbo's, in pixels
    pub fn to_rect(self) -> Rect {
        Rect::new(
            f64::from(self.x0),
            f64::from(self.y0),
            f64::from(self.x1),
            f64::from(self.y1),
        )
    }

    /// The pixels `rect` touches in a `width` × `height` frame, widened by a pixel each way for
    /// anti-aliasing and hinting
    fn covering(rect: Rect, width: u32, height: u32) -> Option<Self> {
        let rect = rect.inflate(1.0, 1.0);
        let clamp = |v: f64, max: u32| v.clamp(0.0, f64::from(max)) as u32;
        let covering = Self {
            x0: clamp(rect.x0.floor(), width),
            y0: clamp(rect.y0.floor(), height),
            x1: clamp(rect.x1.ceil(), width),
            y1: clamp(rect.y1.ceil(), height),
        };
        (covering.x0 < covering.x1 && covering.y0 < covering.y1).then_some(covering)
    }
}

/// More damage rects than this are drawn as one rect around them all
const MAX_RECTS: usize = 8;

/// Two damage rects are drawn as one when that draws at most this many more pixels
const MERGE_SLACK: u64 = 64 * 64;

/// Damage over this share of the frame redraws all of it, which costs little more
const FULL_SHARE: f64 = 0.6;

/// A layer as drawn: its push command and the layer it is pushed in
struct Layer {
    command: usize,
    parent: Option<usize>,
    hash: u64,
}

/// A command that puts pixels on the frame
struct Draw {
    command: usize,
    layer: Option<usize>,
    bounds: Rect,
    hash: u64,
    /// Draws whose pixels can change while their command stays equal, such as those that
    /// paint a texture the backend owns, never match
    stable: bool,
}

/// A recorded frame, with what each of its commands draws where
struct Frame {
    scene: Scene,
    width: u32,
    height: u32,
    /// Each command's bounds in the frame: a draw's pixels, a push's clip, nothing for a pop
    bounds: Vec<Rect>,
    layers: Vec<Layer>,
    draws: Vec<Draw>,
    /// The bounds of each layer with a filter. A filter reads pixels around each pixel it
    /// writes, so the layer is redrawn whole or not at all
    filtered: Vec<Rect>,
    /// Whether a layer filters what is drawn behind it, which reaches past any bounds
    backdrop_filtered: bool,
}

/// The last frame and how it differs from the next, see the [module docs](self)
#[derive(Default)]
pub struct FrameDiff {
    last: Option<Frame>,
    /// Each font's glyph bounds, in ems, by blob and index: `None` if it can't be read
    fonts: HashMap<(u64, u32), Option<Rect>>,
}

impl FrameDiff {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes `scene` as the next frame, `width` × `height` pixels, and returns where it
    /// differs from the last: every pixel outside the rects is as the last frame drew it.
    /// The first frame, and one of another size, differ everywhere.
    pub fn update(&mut self, scene: Scene, width: u32, height: u32) -> Vec<PixelRect> {
        let next = self.index(scene, width, height);
        let damage = match &self.last {
            Some(last) if last.width == width && last.height == height => damage(last, &next),
            _ => vec![PixelRect::frame(width, height)],
        };
        self.last = Some(next);
        damage
    }

    /// Draws the commands of the frame [`update`](Self::update) took last that touch any of
    /// `rects`, moved by `transform`
    pub fn replay(&self, rects: &[PixelRect], transform: Affine, painter: &mut impl PaintScene) {
        let Some(frame) = &self.last else {
            return;
        };
        let areas: Vec<Rect> = rects.iter().map(|rect| rect.to_rect()).collect();
        // Layers that are drawn, and how deep inside a layer that is skipped we are
        let mut skipped_depth = 0usize;
        let mut filter_depth = 0usize;
        let mut stack: Vec<bool> = Vec::new();
        for (command, bounds) in frame.scene.commands.iter().zip(&frame.bounds) {
            let push = matches!(
                command,
                RenderCommand::PushLayer(_)
                    | RenderCommand::PushClipLayer(_)
                    | RenderCommand::PushMaskLayer(_)
            );
            if skipped_depth > 0 {
                if push {
                    skipped_depth += 1;
                } else if matches!(command, RenderCommand::PopLayer) {
                    skipped_depth -= 1;
                }
                continue;
            }
            // Inside a filter everything is drawn, as the filter reads around what it writes
            let culled = filter_depth == 0 && !areas.iter().any(|area| bounds.overlaps(*area));
            if push && culled {
                skipped_depth = 1;
                continue;
            }
            match command {
                RenderCommand::PushLayer(layer) => {
                    let filtered = layer.filter.is_some();
                    filter_depth += usize::from(filtered);
                    stack.push(filtered);
                }
                RenderCommand::PushClipLayer(_) | RenderCommand::PushMaskLayer(_) => {
                    stack.push(false);
                }
                RenderCommand::PopLayer => {
                    filter_depth -= usize::from(stack.pop().unwrap_or(false));
                }
                _ if culled => continue,
                _ => {}
            }
            command.replay(painter, transform);
        }
    }

    fn index(&mut self, scene: Scene, width: u32, height: u32) -> Frame {
        let frame_rect = PixelRect::frame(width, height).to_rect();
        let mut frame = Frame {
            scene: Scene::new(),
            width,
            height,
            bounds: Vec::with_capacity(scene.commands.len()),
            layers: Vec::new(),
            draws: Vec::new(),
            filtered: Vec::new(),
            backdrop_filtered: false,
        };
        // The open layers, each with the bounds it clips to
        let mut stack: Vec<(usize, Rect)> = Vec::new();
        for (index, command) in scene.commands.iter().enumerate() {
            let (parent, clip) = stack
                .last()
                .map_or((None, frame_rect), |&(layer, clip)| (Some(layer), clip));
            let parent_hash = parent.map_or(0, |layer| frame.layers[layer].hash);
            // `bounds` clips what is drawn in the layer; `reach` is where the layer can change
            // pixels at all, which only a mask makes wider
            let mut push =
                |frame: &mut Frame, bounds: Rect, reach: Rect, own_pixels: Option<Rect>| {
                    let hash = hash_of(&(parent_hash, discriminant(command), bits(bounds)));
                    frame.layers.push(Layer {
                        command: index,
                        parent,
                        hash,
                    });
                    let layer = frame.layers.len() - 1;
                    // A layer that puts pixels down where nothing is drawn in it is a draw too, in
                    // the layer it is pushed in
                    if let Some(own) = own_pixels {
                        frame.draws.push(Draw {
                            command: index,
                            layer: parent,
                            bounds: own,
                            hash,
                            stable: true,
                        });
                    }
                    frame.bounds.push(reach);
                    stack.push((layer, bounds));
                };
            match command {
                RenderCommand::PushLayer(layer) => {
                    let bounds = layer
                        .transform
                        .transform_rect_bbox(layer.clip.bounding_box())
                        .intersect(clip);
                    let own = (layer.filter.is_some() || layer.blend.compose != Compose::SrcOver)
                        .then_some(bounds);
                    if layer.filter.is_some() {
                        frame.filtered.push(bounds);
                    }
                    frame.backdrop_filtered |= layer.backdrop_filter.is_some();
                    push(&mut frame, bounds, bounds, own);
                }
                RenderCommand::PushClipLayer(layer) => {
                    let bounds = layer
                        .transform
                        .transform_rect_bbox(layer.clip.bounding_box())
                        .intersect(clip);
                    push(&mut frame, bounds, bounds, None);
                }
                RenderCommand::PushMaskLayer(layer) => {
                    // Outside its clip a mask hides everything, so it changes the whole layer
                    // it is pushed in
                    let bounds = layer
                        .transform
                        .transform_rect_bbox(layer.clip.bounding_box())
                        .intersect(clip);
                    push(&mut frame, bounds, clip, Some(clip));
                }
                RenderCommand::PopLayer => {
                    stack.pop();
                    frame.bounds.push(Rect::ZERO);
                }
                _ => {
                    let (ink, stable) = self.ink(command);
                    let bounds = ink.intersect(clip);
                    let hash = hash_of(&(parent_hash, discriminant(command), bits(bounds)));
                    frame.draws.push(Draw {
                        command: index,
                        layer: parent,
                        bounds,
                        hash,
                        stable,
                    });
                    frame.bounds.push(bounds);
                }
            }
        }
        frame.scene = scene;
        frame
    }

    /// Where a draw command can put pixels, and whether its pixels follow from the command
    fn ink(&mut self, command: &RenderCommand) -> (Rect, bool) {
        match command {
            RenderCommand::Fill(fill) => (
                fill.transform
                    .transform_rect_bbox(fill.shape.bounding_box()),
                is_stable(&fill.brush),
            ),
            RenderCommand::Stroke(stroke) => {
                // A miter can reach `miter_limit` half-widths from the path, a square cap √2
                let reach = stroke.style.width / 2.0
                    * stroke.style.miter_limit.max(std::f64::consts::SQRT_2);
                let local = stroke.shape.bounding_box().inflate(reach, reach);
                (
                    stroke.transform.transform_rect_bbox(local),
                    is_stable(&stroke.brush),
                )
            }
            RenderCommand::GlyphRun(run) => (self.glyph_ink(run), is_stable(&run.brush)),
            RenderCommand::BoxShadow(shadow) => {
                let geometry = BoxShadowGeometry::new(
                    &shadow.box_shape,
                    shadow.offset,
                    shadow.spread,
                    shadow.std_dev,
                    shadow.kind,
                );
                (
                    shadow
                        .transform
                        .transform_rect_bbox(geometry.area.bounding_box()),
                    true,
                )
            }
            RenderCommand::PushLayer(_)
            | RenderCommand::PushClipLayer(_)
            | RenderCommand::PushMaskLayer(_)
            | RenderCommand::PopLayer => unreachable!("layers are not draws"),
        }
    }

    fn glyph_ink(&mut self, run: &GlyphRunCommand) -> Rect {
        let font = &run.font_data;
        let Some(em) = *self
            .fonts
            .entry((font.data.id(), font.index))
            .or_insert_with(|| font_bounds(font.data.data(), font.index))
        else {
            return Rect::new(f64::MIN, f64::MIN, f64::MAX, f64::MAX);
        };
        let size = f64::from(run.font_size);
        // A variation, synthetic bold or a stroke can reach past the font's own bounds
        let margin = if run.normalized_coords.is_empty() {
            0.05
        } else {
            0.25
        } * size
            + run.embolden.x.abs().max(run.embolden.y.abs())
            + match &run.style {
                Style::Fill(_) => 0.0,
                Style::Stroke(stroke) => stroke.width * stroke.miter_limit.max(2.0),
            };
        // Outlines are y-up, glyphs are placed y-down
        let mut glyph = Rect::new(em.x0 * size, -em.y1 * size, em.x1 * size, -em.y0 * size)
            .inflate(margin, margin);
        if let Some(transform) = run.glyph_transform {
            glyph = transform.transform_rect_bbox(glyph);
        }
        let mut ink = Rect::ZERO;
        for (i, g) in run.glyphs.iter().enumerate() {
            let placed = glyph + kurbo::Vec2::new(f64::from(g.x), f64::from(g.y));
            ink = if i == 0 { placed } else { ink.union(placed) };
        }
        run.transform.transform_rect_bbox(ink)
    }
}

/// A font's glyph bounds, in ems, y-up
fn font_bounds(data: &[u8], index: u32) -> Option<Rect> {
    let font = skrifa::FontRef::from_index(data, index).ok()?;
    let metrics = font.metrics(
        skrifa::instance::Size::unscaled(),
        skrifa::instance::LocationRef::default(),
    );
    let bounds = metrics.bounds?;
    let em = f64::from(metrics.units_per_em.max(1));
    Some(Rect::new(
        f64::from(bounds.x_min) / em,
        f64::from(bounds.y_min) / em,
        f64::from(bounds.x_max) / em,
        f64::from(bounds.y_max) / em,
    ))
}

/// Paints a backend draws from state of its own, which can change under an equal command
fn is_stable(paint: &Paint) -> bool {
    !matches!(paint, Paint::Resource(_) | Paint::Custom(_))
}

fn discriminant(command: &RenderCommand) -> std::mem::Discriminant<RenderCommand> {
    std::mem::discriminant(command)
}

fn bits(rect: Rect) -> [u64; 4] {
    [rect.x0, rect.y0, rect.x1, rect.y1].map(f64::to_bits)
}

fn hash_of(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Whether `a` in frame `fa` and `b` in frame `fb` are pushed inside equal layers
fn same_layers(fa: &Frame, a: Option<usize>, fb: &Frame, b: Option<usize>) -> bool {
    let (mut a, mut b) = (a, b);
    loop {
        match (a, b) {
            (None, None) => return true,
            (Some(la), Some(lb)) => {
                let (la, lb) = (&fa.layers[la], &fb.layers[lb]);
                if la.hash != lb.hash
                    || fa.scene.commands[la.command] != fb.scene.commands[lb.command]
                {
                    return false;
                }
                (a, b) = (la.parent, lb.parent);
            }
            _ => return false,
        }
    }
}

/// How many earlier draws with the same hash are tried before a draw counts as new
const CANDIDATES: usize = 4;

/// Where `next` differs from `last`, see the [module docs](self)
fn damage(last: &Frame, next: &Frame) -> Vec<PixelRect> {
    let (width, height) = (next.width, next.height);
    let full = || vec![PixelRect::frame(width, height)];
    let mut candidates: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, draw) in last.draws.iter().enumerate() {
        candidates.entry(draw.hash).or_default().push(index);
    }
    let mut matched = vec![false; last.draws.len()];
    let mut changed: Vec<Rect> = Vec::new();
    // Matches keep their order: each is later in `last` than the one before
    let mut after: Option<usize> = None;
    for draw in &next.draws {
        let found = draw
            .stable
            .then(|| candidates.get_mut(&draw.hash))
            .flatten()
            .and_then(|list| {
                list.retain(|&index| after.is_none_or(|after| index > after));
                let position = list.iter().take(CANDIDATES).position(|&index| {
                    let old = &last.draws[index];
                    old.stable
                        && old.bounds == draw.bounds
                        && last.scene.commands[old.command] == next.scene.commands[draw.command]
                        && same_layers(last, old.layer, next, draw.layer)
                })?;
                Some(list.remove(position))
            });
        match found {
            Some(index) => {
                matched[index] = true;
                after = Some(index);
            }
            None => changed.push(draw.bounds),
        }
    }
    changed.extend(
        last.draws
            .iter()
            .zip(&matched)
            .filter(|(_, matched)| !**matched)
            .map(|(draw, _)| draw.bounds),
    );
    let mut rects: Vec<PixelRect> = changed
        .into_iter()
        .filter_map(|rect| PixelRect::covering(rect, width, height))
        .collect();
    if rects.is_empty() {
        return rects;
    }
    if next.backdrop_filtered || last.backdrop_filtered {
        return full();
    }
    // A rect that touches a filter's layer takes all of it, in either frame
    let filtered: Vec<PixelRect> = (last.filtered.iter().chain(&next.filtered))
        .filter_map(|&rect| PixelRect::covering(rect, width, height))
        .collect();
    loop {
        let before = rects.clone();
        for rect in &mut rects {
            for filter in &filtered {
                if rect.touches(filter) {
                    *rect = rect.union(filter);
                }
            }
        }
        rects = merge(rects);
        if rects == before {
            break;
        }
    }
    let area: u64 = rects.iter().map(PixelRect::area).sum();
    if area as f64 > FULL_SHARE * PixelRect::frame(width, height).area() as f64 {
        return full();
    }
    rects
}

/// Joins rects that overlap or are cheap to draw as one, and then the closest until at most
/// [`MAX_RECTS`] are left
fn merge(mut rects: Vec<PixelRect>) -> Vec<PixelRect> {
    if rects.len() > 16 * MAX_RECTS {
        let all = rects
            .iter()
            .skip(1)
            .fold(rects[0], |all, rect| all.union(rect));
        return vec![all];
    }
    let cost = |a: &PixelRect, b: &PixelRect| {
        let union = a.union(b).area();
        union.saturating_sub(a.area() + b.area())
    };
    loop {
        let mut best: Option<(u64, usize, usize)> = None;
        for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                let extra = if rects[i].touches(&rects[j]) {
                    0
                } else {
                    cost(&rects[i], &rects[j])
                };
                if best.is_none_or(|(least, _, _)| extra < least) {
                    best = Some((extra, i, j));
                }
            }
        }
        match best {
            Some((extra, i, j)) if extra <= MERGE_SLACK || rects.len() > MAX_RECTS => {
                let joined = rects[i].union(&rects[j]);
                rects.swap_remove(j);
                rects[i] = joined;
            }
            _ => return rects,
        }
    }
}

/// A frame kept as RGBA8 pixels, each next frame drawn only where it differs from the last
pub struct RetainedImage<R: ImageRenderer> {
    renderer: R,
    /// The size `renderer` is set to
    renderer_size: (u32, u32),
    diff: FrameDiff,
    pixels: Vec<u8>,
}

impl<R: ImageRenderer> RetainedImage<R> {
    pub fn new(renderer: R) -> Self {
        Self {
            renderer,
            renderer_size: (0, 0),
            diff: FrameDiff::new(),
            pixels: Vec::new(),
        }
    }

    pub fn renderer_mut(&mut self) -> &mut R {
        &mut self.renderer
    }

    /// The frame, row by row, four bytes a pixel
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Draws `scene` as the next frame, `width` × `height` pixels, and returns the rects where
    /// its pixels changed
    pub fn update(&mut self, scene: Scene, width: u32, height: u32) -> Vec<PixelRect> {
        let damage = self.diff.update(scene, width, height);
        if self.renderer_size != (width, height) {
            self.renderer.resize(width, height);
            self.renderer_size = (width, height);
        }
        self.pixels.resize(width as usize * height as usize * 4, 0);
        let diff = &self.diff;
        if damage == [PixelRect::frame(width, height)] {
            let draw =
                |painter: &mut R::ScenePainter<'_>| diff.replay(&damage, Affine::IDENTITY, painter);
            self.renderer.render(draw, &mut self.pixels);
            self.renderer.reset();
        } else {
            let draw = |rect, painter: &mut R::ScenePainter<'_>| {
                diff.replay(&[rect], Affine::IDENTITY, painter)
            };
            (self.renderer).render_rects(&damage, draw, width, &mut self.pixels);
        }
        damage
    }
}

#[cfg(test)]
mod tests {
    use super::PixelRect;
    use crate::{ImageRenderer, NullScenePainter, RenderContext};

    /// Draws each pixel as its own `x, y`
    struct Coordinates {
        width: u32,
        height: u32,
    }

    impl RenderContext for Coordinates {}
    impl ImageRenderer for Coordinates {
        type ScenePainter<'a> = NullScenePainter;

        fn new(width: u32, height: u32) -> Self {
            Self { width, height }
        }

        fn resize(&mut self, width: u32, height: u32) {
            *self = Self::new(width, height);
        }

        fn reset(&mut self) {}

        fn render_to_vec<F: FnOnce(&mut NullScenePainter)>(
            &mut self,
            draw_fn: F,
            vec: &mut Vec<u8>,
        ) {
            vec.resize(self.width as usize * self.height as usize * 4, 0);
            self.render(draw_fn, vec);
        }

        fn render<F: FnOnce(&mut NullScenePainter)>(&mut self, draw_fn: F, buffer: &mut [u8]) {
            draw_fn(&mut NullScenePainter);
            for (i, pixel) in buffer.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i as u32 % self.width, i as u32 / self.width);
                pixel.copy_from_slice(&[x as u8, y as u8, 0, 0xff]);
            }
        }
    }

    #[test]
    fn rects_are_cut_from_the_whole_frame_by_default_and_the_rest_kept() {
        let mut renderer = Coordinates::new(7, 5);
        let rects = [
            PixelRect {
                x0: 2,
                y0: 1,
                x1: 5,
                y1: 3,
            },
            PixelRect {
                x0: 0,
                y0: 4,
                x1: 2,
                y1: 5,
            },
        ];
        let mut frame = [9; 7 * 5 * 4];
        let mut drawn = Vec::new();
        renderer.render_rects(&rects, |rect, _| drawn.push(rect), 7, &mut frame);
        assert_eq!(drawn, rects);
        let pixels: Vec<_> = frame
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| (p[0], p[1]))
            .collect();
        let k = (9, 9);
        #[rustfmt::skip]
        assert_eq!(pixels, [
            k,      k,      k,      k,      k,      k, k,
            k,      k,      (2, 1), (3, 1), (4, 1), k, k,
            k,      k,      (2, 2), (3, 2), (4, 2), k, k,
            k,      k,      k,      k,      k,      k, k,
            (0, 4), (1, 4), k,      k,      k,      k, k,
        ]);
    }
}
