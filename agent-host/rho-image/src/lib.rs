//! Bounded prompt-image preparation.
//!
//! Inputs are decoded to pixels and encoded as a fresh PNG. This deliberately
//! drops container metadata, color profiles, extra frames, and the source
//! encoding before bytes enter durable model context. An SVG is drawn to
//! pixels here, so nothing downstream parses SVG.

use std::io::Cursor;
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, ensure};
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder as _, ImageReader};
use resvg::{tiny_skia, usvg};
use rho_agent_types::transcript::{ImageContent, ImageDetail};
use tokio::sync::Semaphore;

pub const MAX_SOURCE_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_SOURCE_DIMENSION: u32 = 16_384;
pub const MAX_DECODED_BYTES: u64 = 128 * 1024 * 1024;
/// 2000, not Codex's 2048: Anthropic refuses a request of more than 20
/// images if any side of one is over 2000, and a pasted screenshot 2048
/// wide stays in a conversation long after it is the only image.
pub const MAX_OUTPUT_DIMENSION: u32 = 2_000;
pub const MAX_ORIGINAL_DIMENSION: u32 = 6_000;
pub const MAX_OUTPUT_BYTES: usize = (10 * 1024 * 1024 / 4) * 3;
pub const PATCH_SIZE: u32 = 32;
pub const MAX_PATCHES: u64 = 2_500;
pub const MAX_ORIGINAL_PATCHES: u64 = 10_000;

static PREPARE_PERMIT: Semaphore = Semaphore::const_new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedImage {
    pub content: ImageContent,
    pub width: u32,
    pub height: u32,
}

/// The media type of an image in a format [`prepare`] reads, by its
/// bytes; `None` for anything else.
pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => Some("image/png"),
        Ok(image::ImageFormat::Jpeg) => Some("image/jpeg"),
        Ok(image::ImageFormat::WebP) => Some("image/webp"),
        Ok(image::ImageFormat::Gif) => Some("image/gif"),
        Ok(_) => None,
        Err(_) => is_svg(bytes).then_some("image/svg+xml"),
    }
}

/// UTF-8 XML whose root is an `svg` element, as usvg reads it.
fn is_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let options = usvg::roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    usvg::roxmltree::Document::parse_with_options(text, options).is_ok_and(|document| {
        let root = document.root_element().tag_name();
        root.name() == "svg" && matches!(root.namespace(), None | Some(SVG_NAMESPACE))
    })
}

const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

/// A regular file of at most [`MAX_SOURCE_BYTES`], as an image is read
/// before [`prepare`].
pub fn read_bounded(path: &std::path::Path) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;
    let max_len = MAX_SOURCE_BYTES;
    let file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let metadata = file.metadata()?;
    anyhow::ensure!(metadata.is_file(), "not a regular file: {}", path.display());
    anyhow::ensure!(
        metadata.len() <= max_len as u64,
        "{} is {} bytes, over the {max_len} byte limit",
        path.display(),
        metadata.len()
    );
    let mut contents = Vec::with_capacity(metadata.len() as usize);
    file.take(max_len as u64 + 1).read_to_end(&mut contents)?;
    anyhow::ensure!(
        contents.len() <= max_len,
        "{} grew past the {max_len} byte limit while reading",
        path.display()
    );
    Ok(contents)
}

/// Decode one supported image to pixels, resize it to the model budget, and
/// encode a metadata-free, single-frame PNG.
pub async fn prepare(bytes: Vec<u8>) -> anyhow::Result<PreparedImage> {
    prepare_with_detail(bytes, ImageDetail::High).await
}

pub async fn prepare_with_detail(
    bytes: Vec<u8>,
    detail: ImageDetail,
) -> anyhow::Result<PreparedImage> {
    let permit = PREPARE_PERMIT
        .acquire()
        .await
        .expect("image preparation semaphore is never closed");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        prepare_pixels(&bytes, detail)
    })
    .await
    .map_err(|error| anyhow::anyhow!("image preparation task failed: {error}"))?
}

fn prepare_pixels(bytes: &[u8], detail: ImageDetail) -> anyhow::Result<PreparedImage> {
    ensure!(!bytes.is_empty(), "image is empty");
    ensure!(
        bytes.len() <= MAX_SOURCE_BYTES,
        "image exceeds the 10 MiB source limit"
    );

    let decoded = match image::guess_format(bytes) {
        Ok(format) => decode_raster(bytes, format)?,
        Err(_) => draw_svg(bytes)?,
    };
    let (max_dimension, max_patches) = match detail {
        ImageDetail::High => (MAX_OUTPUT_DIMENSION, MAX_PATCHES),
        ImageDetail::Original => (MAX_ORIGINAL_DIMENSION, MAX_ORIGINAL_PATCHES),
    };
    let (width, height) = output_dimensions(
        decoded.width(),
        decoded.height(),
        max_dimension,
        max_patches,
    );
    let pixels = if (width, height) == (decoded.width(), decoded.height()) {
        decoded
    } else {
        decoded.resize_exact(width, height, FilterType::Triangle)
    };

    let mut png = Cursor::new(Vec::new());
    pixels
        .write_to(&mut png, image::ImageFormat::Png)
        .context("could not encode image pixels")?;
    ensure!(
        png.get_ref().len() <= MAX_OUTPUT_BYTES,
        "prepared image exceeds the 10 MiB encoded limit"
    );
    Ok(PreparedImage {
        content: ImageContent {
            media_type: "image/png".to_owned(),
            data: png.into_inner(),
            detail,
        },
        width,
        height,
    })
}

fn decode_raster(bytes: &[u8], format: image::ImageFormat) -> anyhow::Result<DynamicImage> {
    ensure!(
        matches!(
            format,
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::WebP
                | image::ImageFormat::Gif
        ),
        "unsupported image format: {format:?}"
    );

    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIMENSION);
    limits.max_image_height = Some(MAX_SOURCE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits.clone());
    let mut decoder = reader
        .into_decoder()
        .context("could not initialize image decoder")?;
    limits
        .reserve(decoder.total_bytes())
        .context("decoded image exceeds allocation limit")?;
    decoder
        .set_limits(limits)
        .context("image exceeds decoder limits")?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded =
        DynamicImage::from_decoder(decoder).context("could not decode image pixels")?;
    decoded.apply_orientation(orientation);
    Ok(decoded)
}

/// An SVG is drawn at twice its size, as a chat column on a 2× screen
/// shows it, and no wider than that column (520 px) at 2×.
const SVG_SCALE: f32 = 2.0;
const SVG_MAX_WIDTH: f32 = 1_040.0;

/// rho's own font, the one the GUI sets text in; an SVG's text, whatever
/// family it asks for, is drawn in it.
const RHO_FONT: &str = "Rho Font";

static SVG_FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = usvg::fontdb::Database::new();
    for font in [
        &include_bytes!("../../../crates/gui/rho-gui/assets/fonts/rho-font/RhoFont-Regular.ttf")[..],
        &include_bytes!("../../../crates/gui/rho-gui/assets/fonts/rho-font/RhoFont-Italic.ttf")[..],
    ] {
        fonts.load_font_data(font.to_vec());
    }
    fonts.set_serif_family(RHO_FONT);
    fonts.set_sans_serif_family(RHO_FONT);
    fonts.set_cursive_family(RHO_FONT);
    fonts.set_fantasy_family(RHO_FONT);
    fonts.set_monospace_family(RHO_FONT);
    Arc::new(fonts)
});

/// Draws an SVG on white, from its own bytes alone: it loads no image,
/// file or font it names, and runs no script.
fn draw_svg(bytes: &[u8]) -> anyhow::Result<DynamicImage> {
    const NOT_AN_IMAGE: &str = "not a PNG, JPEG, WebP, GIF or SVG image";
    let text = std::str::from_utf8(bytes).context(NOT_AN_IMAGE)?;
    let options = usvg::Options {
        font_family: RHO_FONT.to_owned(),
        fontdb: SVG_FONTS.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(text, &options).context(NOT_AN_IMAGE)?;
    let size = tree.size();
    let scale = SVG_SCALE
        .min(SVG_MAX_WIDTH / size.width())
        .min(MAX_OUTPUT_DIMENSION as f32 / size.height());
    let width = ((size.width() * scale).ceil() as u32).clamp(1, SVG_MAX_WIDTH as u32);
    let height = ((size.height() * scale).ceil() as u32).clamp(1, MAX_OUTPUT_DIMENSION);
    let mut pixmap =
        tiny_skia::Pixmap::new(width, height).context("could not allocate SVG pixels")?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    // Opaque, so its premultiplied pixels are the plain ones.
    let pixels = image::RgbaImage::from_raw(width, height, pixmap.take())
        .expect("a pixmap holds width × height RGBA pixels");
    Ok(DynamicImage::ImageRgb8(
        DynamicImage::ImageRgba8(pixels).to_rgb8(),
    ))
}

fn output_dimensions(width: u32, height: u32, max_dimension: u32, max_patches: u64) -> (u32, u32) {
    // Patch-grid sizing follows OpenAI Codex's prompt image preparation
    // (Apache-2.0), including its rounding order.
    let width = width.max(1);
    let height = height.max(1);
    if dimensions_fit(width, height, max_dimension, max_patches) {
        return (width, height);
    }

    let max_dimension_scale = (f64::from(max_dimension) / f64::from(width.max(height))).min(1.0);
    let width = ((f64::from(width) * max_dimension_scale).round() as u32).max(1);
    let height = ((f64::from(height) * max_dimension_scale).round() as u32).max(1);
    if dimensions_fit(width, height, max_dimension, max_patches) {
        return (width, height);
    }

    let width_f64 = f64::from(width);
    let height_f64 = f64::from(height);
    let patch_size = f64::from(PATCH_SIZE);
    let mut scale = (patch_size * patch_size * max_patches as f64 / width_f64 / height_f64).sqrt();
    let scaled_patches_wide = width_f64 * scale / patch_size;
    let scaled_patches_high = height_f64 * scale / patch_size;
    scale *= (scaled_patches_wide.floor() / scaled_patches_wide)
        .min(scaled_patches_high.floor() / scaled_patches_high);
    (
        ((width_f64 * scale).floor() as u32).max(1),
        ((height_f64 * scale).floor() as u32).max(1),
    )
}

fn dimensions_fit(width: u32, height: u32, max_dimension: u32, max_patches: u64) -> bool {
    let patches_wide = width.div_ceil(PATCH_SIZE);
    let patches_high = height.div_ceil(PATCH_SIZE);
    let patch_count = u64::from(patches_wide) * u64::from(patches_high);
    width <= max_dimension && height <= max_dimension && patch_count <= max_patches
}

#[cfg(test)]
mod tests {
    use image::{DynamicImage, ImageBuffer, Rgba};

    use super::*;

    #[test]
    fn reencodes_pixels_as_bounded_png() {
        let source =
            DynamicImage::ImageRgba8(ImageBuffer::from_pixel(4096, 1024, Rgba([10, 20, 30, 255])));
        let mut bytes = Cursor::new(Vec::new());
        source
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();

        let prepared = prepare_pixels(&bytes.into_inner(), ImageDetail::High).unwrap();
        assert_eq!(prepared.content.media_type, "image/png");
        assert_eq!((prepared.width, prepared.height), (2000, 500));
        let decoded = image::load_from_memory(&prepared.content.data).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (2000, 500));
    }

    #[test]
    fn rejects_declared_image_garbage() {
        assert!(prepare_pixels(b"not an image", ImageDetail::High).is_err());
    }

    fn svg_pixels(svg: &str) -> image::RgbImage {
        let prepared = prepare_pixels(svg.as_bytes(), ImageDetail::High).unwrap();
        image::load_from_memory(&prepared.content.data)
            .unwrap()
            .to_rgb8()
    }

    #[test]
    fn svg_is_drawn_from_its_own_bytes_alone() {
        // Anything the SVG reaches for outside itself would land here, or
        // paint red.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let red = std::env::temp_dir().join(format!("rho-image-red-{}.svg", std::process::id()));
        std::fs::write(
            &red,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="red"/></svg>"#,
        )
        .unwrap();
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100" height="50">
  <style>@import url("{url}/style.css"); @font-face {{ font-family: far; src: url("{url}/far.ttf"); }}</style>
  <script>document.location = "{url}/script";</script>
  <script xlink:href="{url}/script.js"/>
  <rect x="0" y="0" width="50" height="50" fill="#0000ff"/>
  <image x="50" y="0" width="50" height="50" href="{url}/image.png"/>
  <image x="50" y="0" width="50" height="50" xlink:href="{red}"/>
  <image x="50" y="0" width="50" height="50" href="file://{red}"/>
  <use href="{url}/other.svg#shape"/>
  <text x="60" y="30" font-family="far">far</text>
</svg>"##,
            red = red.display(),
        );

        let pixels = svg_pixels(&svg);
        std::fs::remove_file(&red).unwrap();

        assert_eq!(pixels.dimensions(), (200, 100));
        assert_eq!(pixels.get_pixel(40, 50).0, [0, 0, 255]);
        assert!(pixels.pixels().all(|pixel| pixel.0 != [255, 0, 0]));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn svg_text_is_drawn_in_the_bundled_font() {
        let pixels = svg_pixels(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="40"><text x="10" y="30" font-family="Nowhere Sans" font-size="20">far</text></svg>"#,
        );
        assert!(pixels.pixels().any(|pixel| pixel.0[0] < 128));
    }

    #[test]
    fn svg_is_drawn_at_twice_its_size_within_a_column() {
        let sized = |width: &str, height: &str, view_box: &str| {
            svg_pixels(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" {width} {height} viewBox="{view_box}"><rect width="100%" height="100%" fill="black"/></svg>"#
            ))
            .dimensions()
        };
        assert_eq!(
            sized(r#"width="120""#, r#"height="45""#, "0 0 120 45"),
            (240, 90)
        );
        assert_eq!(
            sized(r#"width="2600""#, r#"height="100""#, "0 0 2600 100"),
            (1040, 40)
        );
        assert_eq!(sized("", "", "0 0 1000000000 1000000000"), (1040, 1040));
        assert_eq!(
            sized(r#"width="10""#, r#"height="100000""#, "0 0 10 100000"),
            (1, 2000)
        );
    }

    #[test]
    fn media_type_knows_svg_by_its_root() {
        let svg =
            br#"<?xml version="1.0"?><!DOCTYPE svg><svg xmlns="http://www.w3.org/2000/svg"/>"#;
        assert_eq!(media_type(svg), Some("image/svg+xml"));
        assert_eq!(media_type(b"<html><svg/></html>"), None);
        assert_eq!(
            media_type(br#"<svg xmlns="http://example.com/not-svg"/>"#),
            None
        );
        assert!(prepare_pixels(b"<html><svg/></html>", ImageDetail::High).is_err());
    }

    #[test]
    fn square_image_uses_codex_patch_grid_budget() {
        assert_eq!(
            output_dimensions(2048, 2048, MAX_OUTPUT_DIMENSION, MAX_PATCHES),
            (1600, 1600)
        );
    }

    #[test]
    fn original_detail_uses_codex_original_budget() {
        assert_eq!(
            output_dimensions(4096, 1024, MAX_ORIGINAL_DIMENSION, MAX_ORIGINAL_PATCHES),
            (4096, 1024)
        );
        assert_eq!(
            output_dimensions(6401, 100, MAX_ORIGINAL_DIMENSION, MAX_ORIGINAL_PATCHES),
            (6000, 94)
        );
    }
}
