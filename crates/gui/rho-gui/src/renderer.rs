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
pub struct Adapter {
    pub name: String,
    pub device_type: DeviceType,
    pub backend: String,
}

/// Which renderer draws the window, and why: what a performance report
/// says of the device it came from.
#[derive(Debug)]
pub enum Choice {
    /// `RHO_GUI_RENDERER` named it.
    Forced(Renderer),
    /// wgpu found a GPU.
    Gpu(Adapter),
    /// wgpu's device is a CPU rasterizer, which Vello's CPU renderer
    /// outdraws.
    CpuRasterizer(Adapter),
    /// wgpu found no device.
    NoDevice(String),
}

impl Choice {
    pub fn renderer(&self) -> Renderer {
        match self {
            Self::Forced(renderer) => *renderer,
            Self::Gpu(_) => Renderer::VelloGpu,
            Self::CpuRasterizer(_) | Self::NoDevice(_) => Renderer::VelloCpu,
        }
    }

    pub fn adapter(&self) -> Option<&Adapter> {
        match self {
            Self::Gpu(adapter) | Self::CpuRasterizer(adapter) => Some(adapter),
            Self::Forced(_) | Self::NoDevice(_) => None,
        }
    }
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forced(Renderer::VelloGpu) => write!(f, "{OVERRIDE}=gpu"),
            Self::Forced(_) => write!(f, "{OVERRIDE}=cpu"),
            Self::Gpu(adapter) => write!(
                f,
                "wgpu found {:?} ({:?}, {})",
                adapter.name, adapter.device_type, adapter.backend
            ),
            Self::CpuRasterizer(adapter) => write!(
                f,
                "wgpu's device {:?} ({}) is a CPU rasterizer",
                adapter.name, adapter.backend
            ),
            Self::NoDevice(error) => write!(f, "wgpu found no device: {error}"),
        }
    }
}

/// Picks the renderer and logs which one, and why.
pub fn choose() -> Result<Choice> {
    let forced = std::env::var(OVERRIDE).ok();
    let choice = decide(forced.as_deref(), || {
        dioxus_native::probe_gpu()
            .map(|info| Adapter {
                name: info.name,
                device_type: info.device_type,
                backend: format!("{:?}", info.backend),
            })
            .map_err(|error| error.to_string().trim().to_owned())
    })?;
    tracing::info!(renderer = ?choice.renderer(), "renderer: {choice}");
    Ok(choice)
}

fn decide(forced: Option<&str>, probe: impl FnOnce() -> Result<Adapter, String>) -> Result<Choice> {
    match forced {
        Some("gpu") => return Ok(Choice::Forced(Renderer::VelloGpu)),
        Some("cpu") => return Ok(Choice::Forced(Renderer::VelloCpu)),
        Some(other) => bail!("{OVERRIDE}={other:?}: it is gpu or cpu"),
        None => {}
    }
    Ok(match probe() {
        Ok(adapter) if adapter.device_type == DeviceType::Cpu => Choice::CpuRasterizer(adapter),
        Ok(adapter) => Choice::Gpu(adapter),
        Err(error) => Choice::NoDevice(error),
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
                decide(None, || adapter(device_type)).unwrap().renderer(),
                renderer,
                "{device_type:?}"
            );
        }
        let choice = decide(None, || Err("no adapter".into())).unwrap();
        assert_eq!(choice.renderer(), Renderer::VelloCpu);
        assert!(choice.to_string().contains("no adapter"), "{choice}");
    }

    #[test]
    fn the_override_wins_without_probing() {
        let probe = || -> Result<Adapter, String> { panic!("probed despite the override") };
        assert_eq!(
            decide(Some("cpu"), probe).unwrap().renderer(),
            Renderer::VelloCpu
        );
        assert_eq!(
            decide(Some("gpu"), probe).unwrap().renderer(),
            Renderer::VelloGpu
        );
        assert!(decide(Some("vulkan"), probe).is_err());
    }
}
