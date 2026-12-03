//! The files an agent's words show by a path rather than attach
//! ([`rho_agent_hosts::protocol::ReadAgentImage`]): an image, or a font a
//! mock's `@font-face` loads, read where the agent sees the path. An image
//! is drawn again as a PNG, so a window gets pixels and nothing else of
//! the file; a font goes as it is once it reads as one, as a font a web
//! page loads does.

use std::path::PathBuf;

use anyhow::Context as _;
use camino::{Utf8Component, Utf8Path, Utf8PathBuf};

/// Where an agent sees its files: the directory a relative path starts
/// from, and the host directory its `/src` is ([`rho_fs_view::MOUNT_ROOT`]),
/// for an agent whose workset is mounted there. Anywhere else the agent
/// sees the host's own files.
#[derive(Clone, Debug)]
pub(crate) struct View {
    pub cwd: Utf8PathBuf,
    pub src: Option<Utf8PathBuf>,
}

impl View {
    /// The host path of `path` as the agent sees it: joined onto its
    /// directory when relative, its `.` and `..` read as written (never
    /// above `/`), and under `/src` in its workset. A URL is no path.
    pub(crate) fn host_path(&self, path: &str) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(!path.trim().is_empty(), "no path");
        anyhow::ensure!(
            url::Url::parse(path).is_err(),
            "{path} is a URL; the host reads only files"
        );
        let seen = normal(&self.cwd.join(path));
        let mount = Utf8Path::new(rho_fs_view::MOUNT_ROOT);
        Ok(match (&self.src, seen.strip_prefix(mount)) {
            (Some(src), Ok(rest)) => src.join(rest),
            _ => seen,
        }
        .into_std_path_buf())
    }

    /// The file at `path` as the agent sees it, as a window shows it: a
    /// TTF or OTF font as it is, an image as a fresh PNG.
    pub(crate) async fn read_shown(&self, path: &str) -> anyhow::Result<Vec<u8>> {
        let file = self.host_path(path)?;
        let bytes = tokio::task::spawn_blocking(move || rho_image::read_bounded(&file))
            .await
            .context("the file read panicked")??;
        if is_font(&bytes) {
            return Ok(bytes);
        }
        anyhow::ensure!(
            rho_image::media_type(&bytes).is_some(),
            "{path} is not a PNG, JPEG, WebP, GIF or SVG image, nor a TTF or OTF font"
        );
        Ok(rho_image::prepare(bytes).await?.content.data)
    }
}

/// Whether `bytes` read as a TTF or OTF font, or a collection of them:
/// an `sfnt` whose every face's table directory holds.
fn is_font(bytes: &[u8]) -> bool {
    read_fonts::FileRef::new(bytes).is_ok_and(|file| file.fonts().all(|font| font.is_ok()))
}

/// `path`, absolute, with `.` and `..` taken out as a shell's `cd -L`
/// reads them.
fn normal(path: &Utf8Path) -> Utf8PathBuf {
    let mut out = Utf8PathBuf::from("/");
    for component in path.components() {
        match component {
            Utf8Component::Normal(part) => out.push(part),
            Utf8Component::ParentDir => {
                out.pop();
            }
            Utf8Component::CurDir | Utf8Component::RootDir | Utf8Component::Prefix(_) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba};

    use super::*;

    fn view(cwd: &str, src: Option<&str>) -> View {
        View {
            cwd: cwd.into(),
            src: src.map(Into::into),
        }
    }

    /// An isolated workset's agent sees it at `/src`; anything else is
    /// the host's own path; a relative path starts at the agent's
    /// directory.
    #[test]
    fn a_path_is_read_where_the_agent_sees_it() {
        let isolated = view("/src/rho", Some("/state/worksets/w1/src"));
        let seen = |path| isolated.host_path(path).unwrap();
        assert_eq!(
            seen("/src/rho/a.png"),
            PathBuf::from("/state/worksets/w1/src/rho/a.png")
        );
        assert_eq!(seen("/src"), PathBuf::from("/state/worksets/w1/src"));
        assert_eq!(
            seen("out/a.png"),
            PathBuf::from("/state/worksets/w1/src/rho/out/a.png")
        );
        assert_eq!(
            seen("./out/../b.png"),
            PathBuf::from("/state/worksets/w1/src/rho/b.png")
        );
        assert_eq!(
            seen("/tmp/vis-out/shot.png"),
            PathBuf::from("/tmp/vis-out/shot.png")
        );
        // `..` out of the workset leaves it, as it does for the agent.
        assert_eq!(seen("../../tmp/x.png"), PathBuf::from("/tmp/x.png"));
        assert_eq!(seen("/../../etc/x.png"), PathBuf::from("/etc/x.png"));
        // `/srcx` is not under `/src`.
        assert_eq!(seen("/srcx/a.png"), PathBuf::from("/srcx/a.png"));
        // An agent working in a host directory sees `/src` as the host does.
        let host = view("/home/u/proj", None);
        assert_eq!(
            host.host_path("a.png").unwrap(),
            PathBuf::from("/home/u/proj/a.png")
        );
        assert_eq!(
            host.host_path("/src/a.png").unwrap(),
            PathBuf::from("/src/a.png")
        );
    }

    #[test]
    fn a_url_is_refused() {
        let view = view("/src", Some("/w/src"));
        for url in [
            "https://example.com/a.png",
            "http://localhost/a.png",
            "file:///etc/passwd",
            "data:image/png;base64,iVBORw0KGgo=",
            "rho-image:x",
        ] {
            let error = view.host_path(url).unwrap_err().to_string();
            assert!(error.contains("is a URL"), "{url}: {error}");
        }
    }

    fn write_image(path: &std::path::Path, format: ImageFormat) {
        DynamicImage::ImageRgba8(ImageBuffer::from_pixel(3, 2, Rgba([200, 10, 30, 255])))
            .to_rgb8()
            .save_with_format(path, format)
            .unwrap();
    }

    /// A JPEG in the workset comes back a PNG of its pixels; a relative
    /// path finds it from the agent's directory.
    #[tokio::test]
    async fn an_image_comes_back_drawn_as_a_png() {
        let workset = tempfile::tempdir().unwrap();
        let src = Utf8PathBuf::from_path_buf(workset.path().to_owned()).unwrap();
        std::fs::create_dir_all(src.join("rho/out")).unwrap();
        write_image(src.join("rho/out/a.jpg").as_std_path(), ImageFormat::Jpeg);
        let view = view("/src/rho", Some(src.as_str()));
        for path in ["out/a.jpg", "/src/rho/out/a.jpg"] {
            let png = view.read_shown(path).await.unwrap();
            assert_eq!(
                image::guess_format(&png).unwrap(),
                ImageFormat::Png,
                "{path}"
            );
            let drawn = image::load_from_memory(&png).unwrap();
            assert_eq!((drawn.width(), drawn.height()), (3, 2));
        }
        // Outside the workset, at a host path.
        let elsewhere = tempfile::tempdir().unwrap();
        let shot = elsewhere.path().join("shot.png");
        write_image(&shot, ImageFormat::Png);
        let png = view.read_shown(shot.to_str().unwrap()).await.unwrap();
        assert_eq!(image::guess_format(&png).unwrap(), ImageFormat::Png);
    }

    #[tokio::test]
    async fn a_file_that_is_no_image_is_refused() {
        let workset = tempfile::tempdir().unwrap();
        let src = Utf8PathBuf::from_path_buf(workset.path().to_owned()).unwrap();
        std::fs::write(src.join("notes.png"), "not an image").unwrap();
        std::fs::create_dir(src.join("dir.png")).unwrap();
        let view = view("/src", Some(src.as_str()));
        let error = view.read_shown("notes.png").await.unwrap_err().to_string();
        assert!(error.contains("is not a PNG"), "{error}");
        let error = format!("{:#}", view.read_shown("dir.png").await.unwrap_err());
        assert!(error.contains("not a regular file"), "{error}");
        assert!(view.read_shown("missing.png").await.is_err());
    }

    /// A font comes back as it is, for the window to load; bytes that only
    /// begin as a font's do are refused.
    #[tokio::test]
    async fn a_font_comes_back_as_it_is() {
        const FONT: &[u8] =
            include_bytes!("../../../crates/gui/rho-gui-raw/assets/fonts/lilex/Lilex-Regular.ttf");
        let workset = tempfile::tempdir().unwrap();
        let src = Utf8PathBuf::from_path_buf(workset.path().to_owned()).unwrap();
        std::fs::write(src.join("face.ttf"), FONT).unwrap();
        std::fs::write(src.join("fake.otf"), b"OTTO\0\x09\0\x80").unwrap();
        let view = view("/src", Some(src.as_str()));
        assert_eq!(view.read_shown("face.ttf").await.unwrap(), FONT);
        let error = view.read_shown("fake.otf").await.unwrap_err().to_string();
        assert!(error.contains("nor a TTF or OTF font"), "{error}");
    }
}
