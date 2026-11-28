//! The browser as gpui shows it: the runtime and the one page model every
//! page view shares.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use gpui::{App, AppContext as _, Entity, Task};
use rho_browser_wayland::{BrowserRenderConfig, DmaBufConfig};

use crate::runtime::BrowserRuntime;
use crate::{PageId, PageModel, PageRecord};

/// The browser this process runs: one Chrome, launched the first time a
/// page is wanted and again if it died, and the one page model every page
/// view shares. Whoever owns this owns the browser; dropping it shuts
/// Chrome down.
pub(super) struct Browser {
    state_dir: PathBuf,
    socket_path: PathBuf,
    running: Option<Running>,
}

struct Running {
    runtime: Arc<BrowserRuntime>,
    model: Entity<PageModel>,
}

impl Browser {
    /// A browser keeping its state under `state_dir`, its extension
    /// talking to it over `socket_path`. Nothing launches yet.
    pub fn new(state_dir: PathBuf, socket_path: PathBuf) -> Self {
        Self {
            state_dir,
            socket_path,
            running: None,
        }
    }

    /// The page model, launching the browser when none runs.
    pub fn model(&mut self, cx: &mut App) -> Result<Entity<PageModel>> {
        Ok(self.running(cx)?.model.clone())
    }

    fn running(&mut self, cx: &mut App) -> Result<&Running> {
        if let Some(running) = &self.running
            && running.runtime.chrome_exited()
        {
            tracing::warn!("browser process died without a compositor event; relaunching");
            running.runtime.shutdown_background();
            self.running = None;
        }
        if self.running.is_none() {
            let render = render_config();
            let (runtime, session) =
                BrowserRuntime::launch(&self.state_dir, &self.socket_path, render)?;
            let runtime = Arc::new(runtime);
            let model = cx.new(|cx| PageModel::new(runtime.clone(), session, cx));
            self.running = Some(Running { runtime, model });
        }
        Ok(self.running.as_ref().expect("launched above"))
    }

    pub fn create_page(&mut self, launch_url: String, cx: &mut App) -> Task<Result<PageRecord>> {
        let runtime = self.running(cx).map(|running| running.runtime.clone());
        cx.background_spawn(async move { runtime?.create_page(&launch_url) })
    }

    /// Brings `id` up in the browser, launching it when none runs.
    pub fn open_page(&mut self, id: PageId, cx: &mut App) -> Result<Entity<PageModel>> {
        let model = self.model(cx)?;
        model.update(cx, |model, cx| model.focus(id, cx));
        Ok(model)
    }

    /// Closes `id`'s tab; `None` when no browser runs, so there is no tab.
    pub fn close_page_if_running(&self, id: PageId, cx: &mut App) -> Option<Task<Result<()>>> {
        let running = self.running.as_ref()?;
        let runtime = running.runtime.clone();
        let close_barrier = running.model.update(cx, |model, _| model.prepare_close(id));
        Some(cx.background_spawn(async move {
            if let Some(close_barrier) = close_barrier? {
                close_barrier.await?;
            }
            runtime.close_page(id)
        }))
    }
}

fn render_config() -> BrowserRenderConfig {
    match gpui::linux_dmabuf_device() {
        Some(device) => BrowserRenderConfig::DmaBuf(DmaBufConfig {
            render_node: device.render_node.clone(),
            device_id: device.device_id,
            formats: device
                .formats
                .iter()
                .map(|format| (format.fourcc, format.modifier))
                .collect(),
        }),
        None => {
            tracing::info!(
                "GPUI's Vulkan device does not support DMA-BUF import; drawing browser pages in software"
            );
            BrowserRenderConfig::SoftwareShm
        }
    }
}

