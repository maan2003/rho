//! An image an agent's message names by path is read on its host and
//! drawn: in the message's words and in its mocks alike.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyrender::PaintScene as _;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{Document as _, DocumentConfig};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::shell::{ColorScheme, Viewport};
use rho_agent_types::{AgentId, AgentIdDomain, ChatSeq, EndpointId, MessageId};
use rho_gui_content::island::{IslandUpdate, IslandUpdates, spawn_island};
use rho_gui_content::{
    AgentImage, AgentMessage, Fences, Images, IslandLook, MessageImages, MockBlock, Part,
    ReadImage, render_message,
};

const RED: [u8; 3] = [230, 20, 20];
/// A font whose `m` is as narrow as its `i`, as a host serves a font file.
const NARROW: &[u8] = include_bytes!("../../rho-gui-raw/assets/fonts/lilex/Lilex-Regular.ttf");
const BLUE: [u8; 3] = [20, 20, 230];

/// A 16 px square of `rgb`, as the host draws an image again: a PNG.
fn png(rgb: [u8; 3]) -> Vec<u8> {
    let square = image::RgbImage::from_pixel(16, 16, image::Rgb(rgb));
    let mut bytes = std::io::Cursor::new(Vec::new());
    square
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// A host whose agent sees one file in each colour; it says what it read.
#[derive(Clone, Default)]
struct Host(Arc<Mutex<Vec<AgentImage>>>);

impl ReadImage for Host {
    fn read(&self, image: AgentImage, done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>) {
        let answer = match image.path.as_str() {
            "/tmp/shot.png" | "out/chart.png" => Ok(png(RED)),
            "rel/other.png" => Ok(png(BLUE)),
            "/tmp/fonts/narrow.ttf" => Ok(NARROW.to_vec()),
            path => Err(format!("{path} not found")),
        };
        self.0.lock().unwrap().push(image);
        std::thread::spawn(move || done(answer));
    }
}

fn agents_message() -> AgentMessage {
    AgentMessage {
        host: EndpointId([9; 32]),
        agent: AgentId::from_counter(4, &AgentIdDomain(1)).unwrap(),
        message: MessageId(ChatSeq(12)),
        version: ChatSeq(3),
    }
}

fn images_on(host: &Host) -> Images {
    let images = Images::default();
    images.read_with(host.clone());
    images
}

/// The pixels `scene` draws at `width` by `height`, RGBA.
fn pixels(scene: anyrender::Scene, width: u32, height: u32) -> Vec<[u8; 4]> {
    anyrender::render_to_buffer::<VelloCpuImageRenderer, _>(
        |painter| painter.append_scene(scene, kurbo::Affine::IDENTITY),
        width,
        height,
    )
    .chunks_exact(4)
    .map(|pixel| [pixel[0], pixel[1], pixel[2], pixel[3]])
    .collect()
}

fn count(pixels: &[[u8; 4]], rgb: [u8; 3]) -> usize {
    pixels
        .iter()
        .filter(|pixel| pixel[..3] == rgb && pixel[3] == 255)
        .count()
}

#[test]
fn an_agents_unattached_image_is_read_on_its_host_and_drawn_in_its_words() {
    let host = Host::default();
    let images = images_on(&host);
    let shows = MessageImages {
        attached: Vec::new(),
        agent: Some(agents_message()),
    };
    let html: String = render_message(
        "![chart](out/chart.png) and ![web](https://rho.example/c.png)\n",
        &shows,
        Fences::Islands,
    )
    .parts
    .into_iter()
    .map(|part| match part {
        Part::Html(html) => html,
        Part::Island(_) => panic!("no island"),
    })
    .collect();
    // An address is still a link, and loads nothing.
    assert!(
        html.contains(r#"<a href="https://rho.example/c.png">web</a>"#),
        "{html}"
    );
    assert_eq!(html.matches("<img").count(), 1, "{html}");
    let config = DocumentConfig {
        net_provider: Some(Arc::new(images.clone())),
        html_parser_provider: Some(Arc::new(HtmlProvider)),
        viewport: Some(Viewport::new(200, 100, 1.0, ColorScheme::Light)),
        ..Default::default()
    };
    let mut document = HtmlDocument::from_html(
        "<html><body style=\"margin: 0; background: white\"><div id=\"message\"></div></body></html>",
        config,
    );
    let mut doc = document.inner_mut();
    let message = doc.query_selector("#message").unwrap().unwrap();
    doc.mutate().set_inner_html(message, &html);
    doc.resolve(0.0);
    let deadline = Instant::now() + Duration::from_secs(10);
    let red = loop {
        doc.handle_messages();
        doc.resolve(0.0);
        let mut scene = anyrender::Scene::new();
        blitz_paint::paint_scene(&mut scene, &mut doc, 1.0, 200, 100, 0, 0);
        let red = count(&pixels(scene, 200, 100), RED);
        if red > 0 {
            break red;
        }
        assert!(Instant::now() < deadline, "the image never drew");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(red, 16 * 16);
    let read = host.0.lock().unwrap().clone();
    assert_eq!(
        read,
        [AgentImage {
            message: agents_message(),
            path: "out/chart.png".into(),
        }]
    );
}

fn start(source: &str, shows: MessageImages, images: Images) -> IslandUpdates {
    let (control, updates) = spawn_island(
        MockBlock {
            source: source.to_owned(),
            images: shows,
        },
        Viewport::new(200, 400, 1.0, ColorScheme::Light),
        IslandLook::new(
            blitz_dom::FontContext::default(),
            "Rho Font",
            400,
            ":root { --reading-surface: #fff; --reading-text: #000; --editor-text: 15.5px; --row: 24px; }",
        ),
        images,
    );
    // The island runs while the window holds it.
    std::mem::forget(control);
    updates
}

/// The pixels of each frame the island draws, until `done` says so.
fn frames_until(updates: &mut IslandUpdates, mut done: impl FnMut(&[[u8; 4]]) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        while let Ok(update) = updates.try_recv() {
            match update {
                IslandUpdate::Frame(frame) => {
                    let height = frame.height.ceil().max(1.0) as u32;
                    if done(&pixels((*frame.scene).clone(), 200, height)) {
                        return true;
                    }
                }
                IslandUpdate::Stopped(reason) => panic!("{reason}"),
                IslandUpdate::Said(..) => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

const MOCK: &str = r#"
    export default function Shots() {
      return (
        <div style={{ display: "flex" }}>
          <img src="/tmp/shot.png" width="16" height="16" />
          <img src="rel/other.png" width="16" height="16" />
          <img src="https://rho.example/web.png" width="16" height="16" />
        </div>
      );
    }
"#;

/// The window gets a new frame as each image arrives; the absolute path
/// and the one relative to the agent's directory are each read as
/// written, and an address is not read at all.
#[test]
fn a_mocks_img_draws_absolute_and_relative_paths_from_its_host() {
    let host = Host::default();
    let images = images_on(&host);
    let shows = MessageImages {
        attached: Vec::new(),
        agent: Some(agents_message()),
    };
    let mut updates = start(MOCK, shows.clone(), images.clone());
    let drew = frames_until(&mut updates, |pixels| {
        count(pixels, RED) == 16 * 16 && count(pixels, BLUE) == 16 * 16
    });
    assert!(drew, "both images never drew");
    let mut read: Vec<String> = host
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|image| image.path.clone())
        .collect();
    read.sort();
    assert_eq!(read, ["/tmp/shot.png", "rel/other.png"]);
    assert!(
        host.0
            .lock()
            .unwrap()
            .iter()
            .all(|image| image.message == agents_message())
    );
    // Started again, as when its thread is shown again: drawn from memory.
    let mut again = start(MOCK, shows, images);
    assert!(frames_until(&mut again, |pixels| count(pixels, RED)
        == 16 * 16
        && count(pixels, BLUE) == 16 * 16));
    assert_eq!(host.0.lock().unwrap().len(), 2, "read again");
}

/// In a message no agent on a host wrote, a mock's `<img>` reads nothing.
#[test]
fn a_mock_in_no_agents_message_reads_no_file() {
    let host = Host::default();
    let images = images_on(&host);
    let mut updates = start(MOCK, MessageImages::default(), images);
    // Its first frame is drawn, without the images.
    assert!(frames_until(&mut updates, |pixels| count(pixels, RED) == 0));
    std::thread::sleep(Duration::from_millis(200));
    assert!(host.0.lock().unwrap().is_empty());
}

/// Sets `mmmm` in the family `Narrow`, falling back to `serif`, and beside
/// it in `serif`; says which is wider once they differ.
const FACES: &str = r#"
    export default function Faces() {
      useEffect(() => {
        const t = setInterval(() => {
          const a = document.getElementById("a").getBoundingClientRect().width;
          const b = document.getElementById("b").getBoundingClientRect().width;
          if (Math.abs(a - b) > 1) { rho.send(a < b ? "narrower" : "wider"); clearInterval(t); }
        }, 20);
      }, []);
      return (
        <div>
          <style>{`FACE`}</style>
          <span id="a" style="font-family: Narrow, serif">mmmmmmmm</span><br />
          <span id="b" style="font-family: serif">mmmmmmmm</span>
        </div>
      );
    }
"#;

/// What the island says within `limit`.
fn said_within(updates: &mut IslandUpdates, limit: Duration) -> Vec<String> {
    let deadline = Instant::now() + limit;
    let mut said = Vec::new();
    while Instant::now() < deadline {
        while let Ok(update) = updates.try_recv() {
            match update {
                IslandUpdate::Said(payload, _) => said.push(payload.as_str().to_owned()),
                IslandUpdate::Stopped(reason) => panic!("{reason}"),
                IslandUpdate::Frame(_) => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    said
}

/// The window's fonts as the window makes them: each document's copy is
/// its own.
fn window_fonts() -> blitz_dom::FontContext {
    use parley::fontique::{Collection, CollectionOptions, SourceCache};
    blitz_dom::FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: true,
        }),
    }
}

/// A mock's `@font-face` loads a font file by its path on the agent's
/// host, as an `<img>` loads an image, and sets its text in it. The font
/// is the mock's own: another mock that names the family without loading
/// it sets its text in the fallback.
#[test]
fn a_mocks_font_face_loads_a_font_from_its_host_for_that_mock_alone() {
    let host = Host::default();
    let images = images_on(&host);
    let shows = MessageImages {
        attached: Vec::new(),
        agent: Some(agents_message()),
    };
    let fonts = window_fonts();
    let start_with = |source: &str| {
        let (control, updates) = spawn_island(
            MockBlock {
                source: source.to_owned(),
                images: shows.clone(),
            },
            Viewport::new(400, 200, 1.0, ColorScheme::Light),
            IslandLook::new(fonts.clone(), "serif", 400, ":root {}"),
            images.clone(),
        );
        std::mem::forget(control);
        updates
    };
    let loads = FACES.replace(
        "FACE",
        "@font-face { font-family: Narrow; src: url(/tmp/fonts/narrow.ttf); }",
    );
    let said = said_within(&mut start_with(&loads), Duration::from_secs(3));
    assert_eq!(said, [r#""narrower""#], "the font never set the text");
    assert_eq!(host.0.lock().unwrap()[0].path, "/tmp/fonts/narrow.ttf");

    let names_only = FACES.replace("FACE", "");
    let said = said_within(&mut start_with(&names_only), Duration::from_millis(600));
    assert!(
        said.is_empty(),
        "the first mock's font reached it: {said:?}"
    );
}
