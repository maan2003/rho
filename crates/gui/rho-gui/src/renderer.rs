//! Which renderer draws the window, decided at start from what the machine
//! has: Vello on the GPU when wgpu finds a device that is one, else Vello on
//! the CPU, presented with softbuffer. The user's laptop has a GPU; the
//! agent desktops have none, or only a software Vulkan (lavapipe) that
//! Vello's CPU renderer outdraws. A GPU found here can still fail to present
//! to the window once it opens; dioxus-native then draws on the CPU instead.
//!
//! `RHO_GUI_RENDERER=gpu|cpu` overrides the choice, for testing one path on
//! a machine that would pick the other.

use anyhow::{Result, bail};
use dioxus_native::{DeviceType, Renderer};

const OVERRIDE: &str = "RHO_GUI_RENDERER";

/// The device the GPU renderer would draw with.
#[derive(Debug)]
struct Adapter {
    name: String,
    device_type: DeviceType,
    backend: String,
}

/// Picks the renderer and logs which one, and why.
pub fn choose() -> Result<Renderer> {
    let forced = std::env::var(OVERRIDE).ok();
    let (renderer, why) = decide(forced.as_deref(), || {
        dioxus_native::probe_gpu()
            .map(|info| Adapter {
                name: info.name,
                device_type: info.device_type,
                backend: format!("{:?}", info.backend),
            })
            .map_err(|error| error.to_string().trim().to_owned())
    })?;
    tracing::info!(?renderer, "renderer: {why}");
    Ok(renderer)
}

fn decide(
    forced: Option<&str>,
    probe: impl FnOnce() -> Result<Adapter, String>,
) -> Result<(Renderer, String)> {
    match forced {
        Some("gpu") => return Ok((Renderer::VelloGpu, format!("{OVERRIDE}=gpu"))),
        Some("cpu") => return Ok((Renderer::VelloCpu, format!("{OVERRIDE}=cpu"))),
        Some(other) => bail!("{OVERRIDE}={other:?}: it is gpu or cpu"),
        None => {}
    }
    Ok(match probe() {
        Ok(adapter) if adapter.device_type == DeviceType::Cpu => (
            Renderer::VelloCpu,
            format!(
                "wgpu's device {:?} ({}) is a CPU rasterizer",
                adapter.name, adapter.backend
            ),
        ),
        Ok(adapter) => (
            Renderer::VelloGpu,
            format!(
                "wgpu found {:?} ({:?}, {})",
                adapter.name, adapter.device_type, adapter.backend
            ),
        ),
        Err(error) => (Renderer::VelloCpu, format!("wgpu found no device: {error}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(device_type: DeviceType) -> Result<Adapter, String> {
        Ok(Adapter {
            name: "a device".into(),
            device_type,
            backend: "Vulkan".into(),
        })
    }

    #[test]
    fn a_gpu_draws_and_a_cpu_device_or_none_falls_back() {
        for (device_type, renderer) in [
            // Asahi's Honeykrisp reports an integrated GPU.
            (DeviceType::IntegratedGpu, Renderer::VelloGpu),
            (DeviceType::DiscreteGpu, Renderer::VelloGpu),
            (DeviceType::VirtualGpu, Renderer::VelloGpu),
            // Lavapipe, which the agent desktops may carry.
            (DeviceType::Cpu, Renderer::VelloCpu),
        ] {
            assert_eq!(
                decide(None, || adapter(device_type)).unwrap().0,
                renderer,
                "{device_type:?}"
            );
        }
        let (renderer, why) = decide(None, || Err("no adapter".into())).unwrap();
        assert_eq!(renderer, Renderer::VelloCpu);
        assert!(why.contains("no adapter"), "{why}");
    }

    #[test]
    fn the_override_wins_without_probing() {
        let probe = || -> Result<Adapter, String> { panic!("probed despite the override") };
        assert_eq!(decide(Some("cpu"), probe).unwrap().0, Renderer::VelloCpu);
        assert_eq!(decide(Some("gpu"), probe).unwrap().0, Renderer::VelloGpu);
        assert!(decide(Some("vulkan"), probe).is_err());
    }
}
