//! Images entering the mail log: bounded, then re-encoded from their
//! pixels ([`rho_image`]), whoever sent them; an SVG is drawn to a PNG.
//! A client sees only bytes this prepared.

use anyhow::Context as _;
use rho_agent_types::ContentPart;

const MAX_INPUT_IMAGES: usize = 20;
const MAX_IMAGE_BASE64_BYTES: usize = 10 * 1024 * 1024;

/// Validate image inputs before they enter an agent queue or persistent log.
/// The aggregate bound leaves room for content tags and framing inside the
/// protocol's 64 MiB payload cap.
fn validate(content: &[ContentPart]) -> anyhow::Result<()> {
    let mut count = 0usize;
    let mut encoded_total = 0usize;
    for part in content {
        let ContentPart::Image {
            media_type, data, ..
        } = part
        else {
            continue;
        };
        count += 1;
        if count > MAX_INPUT_IMAGES {
            anyhow::bail!("too many image attachments (maximum {MAX_INPUT_IMAGES})");
        }
        if !matches!(
            media_type.as_str(),
            "image/png" | "image/jpeg" | "image/webp" | "image/gif" | "image/svg+xml"
        ) {
            anyhow::bail!("unsupported image format: {media_type}");
        }
        if data.is_empty() {
            anyhow::bail!("image attachment is empty");
        }
        let encoded = data.len().div_ceil(3).saturating_mul(4);
        if encoded > MAX_IMAGE_BASE64_BYTES {
            anyhow::bail!("image attachment exceeds the 10 MiB encoded limit");
        }
        encoded_total = encoded_total.saturating_add(encoded);
    }
    if encoded_total > rho_rpc::protocol::MAX_FRAME_LEN.saturating_sub(1024 * 1024) {
        anyhow::bail!("image attachments exceed the protocol aggregate size limit");
    }
    Ok(())
}

/// Bounds `content`'s images and replaces each with a fresh PNG of its
/// pixels. An image that does not decode is refused, by its name when it
/// has one.
pub async fn prepare_content(content: &mut [ContentPart]) -> anyhow::Result<()> {
    validate(content)?;
    for part in content.iter_mut() {
        let ContentPart::Image {
            media_type,
            data,
            name,
        } = part
        else {
            continue;
        };
        let source = std::mem::take(data);
        let prepared = rho_image::prepare(source)
            .await
            .with_context(|| match name {
                Some(name) => format!("image {name}"),
                None => "image attachment".to_owned(),
            })?;
        let encoded = prepared.content.data.len().div_ceil(3).saturating_mul(4);
        if encoded > MAX_IMAGE_BASE64_BYTES {
            anyhow::bail!("prepared image exceeds the 10 MiB encoded limit");
        }
        *media_type = prepared.content.media_type;
        *data = prepared.content.data;
    }
    validate(content)
}

#[cfg(test)]
mod tests {
    use rho_agent_types::ContentPart;

    use super::{MAX_IMAGE_BASE64_BYTES, MAX_INPUT_IMAGES, prepare_content, validate};

    #[test]
    fn image_input_validation_enforces_format_count_and_encoded_size() {
        let image = |media_type: &str, len: usize| ContentPart::Image {
            media_type: media_type.to_owned(),
            data: vec![0; len],
            name: None,
        };
        assert!(validate(&[image("image/png", 3)]).is_ok());
        assert!(
            validate(&[image("image/bmp", 3)])
                .unwrap_err()
                .to_string()
                .contains("unsupported")
        );
        assert!(
            validate(
                &(0..=MAX_INPUT_IMAGES)
                    .map(|_| image("image/png", 1))
                    .collect::<Vec<_>>()
            )
            .is_err()
        );
        let raw_over_limit = (MAX_IMAGE_BASE64_BYTES / 4) * 3 + 1;
        assert!(
            validate(&[image("image/jpeg", raw_over_limit)])
                .unwrap_err()
                .to_string()
                .contains("10 MiB")
        );
    }
    #[tokio::test]
    async fn image_input_is_reencoded_from_pixels_before_queueing() {
        use std::io::Cursor;

        use image::{DynamicImage, ImageBuffer, Rgba};

        let source =
            DynamicImage::ImageRgba8(ImageBuffer::from_pixel(2, 1, Rgba([10, 20, 30, 255])));
        let mut encoded = Cursor::new(Vec::new());
        source
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let mut content = vec![ContentPart::Image {
            // The actual bytes, rather than this permitted but incorrect label,
            // determine the normalized output.
            media_type: "image/jpeg".to_owned(),
            data: encoded.into_inner(),
            name: None,
        }];

        prepare_content(&mut content).await.unwrap();
        let ContentPart::Image {
            media_type, data, ..
        } = &content[0]
        else {
            panic!("expected image")
        };
        assert_eq!(media_type, "image/png");
        assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[tokio::test]
    async fn an_svg_is_drawn_to_a_png() {
        let mut content = vec![ContentPart::Image {
            media_type: "image/svg+xml".to_owned(),
            data: br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2"/>"#.to_vec(),
            name: Some("flow.svg".to_owned()),
        }];

        prepare_content(&mut content).await.unwrap();
        let ContentPart::Image {
            media_type, data, ..
        } = &content[0]
        else {
            panic!("expected image")
        };
        assert_eq!(media_type, "image/png");
        let png = image::load_from_memory(data).unwrap();
        assert_eq!((png.width(), png.height()), (8, 4));
    }
}
