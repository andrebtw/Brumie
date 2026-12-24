// SPDX-License-Identifier: GPL-3.0-or-later
//! GPU adapter choice.
//!
//! Order, best first:
//! 1. a hardware adapter on a primary backend (Vulkan, Metal, DX12);
//! 2. a software adapter on a primary backend (lavapipe on Linux);
//! 3. OpenGL, hardware then software, as a last resort.
//!
//! GL comes last because virtual GPUs (VMware's SVGA3D) often expose only GL
//! and wgpu's GL backend is its least exercised path; lavapipe on Vulkan is
//! the same software stack our reference images are rendered with.
//!
//! `WGPU_BACKEND` (handled by wgpu when the instance is created) limits the
//! backends; `WGPU_ADAPTER_NAME` keeps only adapters whose name contains it
//! (case-insensitive).

use wgpu::{Backend, DeviceType};

/// What the choice needs to know about one adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub backend: Backend,
    pub device_type: DeviceType,
}

/// Lower is better. `None`: never pick (the no-op backend).
fn rank(c: &Candidate) -> Option<u8> {
    let primary = match c.backend {
        Backend::Vulkan | Backend::Metal | Backend::Dx12 | Backend::BrowserWebGpu => true,
        Backend::Gl => false,
        Backend::Noop => return None,
    };
    let software = c.device_type == DeviceType::Cpu;
    let group = match (primary, software) {
        (true, false) => 0,
        (true, true) => 1,
        (false, false) => 2,
        (false, true) => 3,
    };
    let kind = match c.device_type {
        DeviceType::DiscreteGpu => 0,
        DeviceType::IntegratedGpu => 1,
        DeviceType::VirtualGpu => 2,
        DeviceType::Other => 3,
        DeviceType::Cpu => 4,
    };
    Some(group * 8 + kind)
}

/// Index of the best candidate, or why there is none. `name_filter` is the
/// `WGPU_ADAPTER_NAME` value, if set. Ties keep the enumeration order.
pub fn choose(candidates: &[Candidate], name_filter: Option<&str>) -> Result<usize, String> {
    let filter = name_filter.map(str::to_lowercase);
    candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            filter
                .as_deref()
                .is_none_or(|f| c.name.to_lowercase().contains(f))
        })
        .filter_map(|(i, c)| rank(c).map(|r| (r, i)))
        .min()
        .map(|(_, i)| i)
        .ok_or_else(|| match name_filter {
            Some(f) => format!("no usable GPU adapter matches WGPU_ADAPTER_NAME={f:?}"),
            None => "no usable GPU adapter (hardware or software) found".to_string(),
        })
}

/// Picks the adapter for `surface` from every backend the instance has.
pub fn pick(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
) -> Result<wgpu::Adapter, String> {
    let mut adapters: Vec<wgpu::Adapter> =
        pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
            .into_iter()
            .filter(|a| a.is_surface_supported(surface))
            .collect();
    let candidates: Vec<Candidate> = adapters
        .iter()
        .map(|a| {
            let info = a.get_info();
            Candidate {
                name: info.name,
                backend: info.backend,
                device_type: info.device_type,
            }
        })
        .collect();
    let name_filter = std::env::var("WGPU_ADAPTER_NAME").ok();
    let i = choose(&candidates, name_filter.as_deref())?;
    let c = &candidates[i];
    eprintln!(
        "GPU adapter: {} ({:?}, software: {})",
        c.name,
        c.backend,
        c.device_type == DeviceType::Cpu
    );
    Ok(adapters.swap_remove(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, backend: Backend, device_type: DeviceType) -> Candidate {
        Candidate {
            name: name.into(),
            backend,
            device_type,
        }
    }

    fn vmware() -> Vec<Candidate> {
        // What the manual-check VM offers: VMware's GL driver and lavapipe.
        vec![
            c(
                "SVGA3D; build: RELEASE;  LLVM;",
                Backend::Gl,
                DeviceType::Other,
            ),
            c(
                "llvmpipe (LLVM 23.1.7, 256 bits)",
                Backend::Vulkan,
                DeviceType::Cpu,
            ),
        ]
    }

    #[test]
    fn software_vulkan_beats_gl() {
        assert_eq!(choose(&vmware(), None), Ok(1));
    }

    #[test]
    fn hardware_primary_beats_software() {
        let list = vec![
            c("llvmpipe", Backend::Vulkan, DeviceType::Cpu),
            c("Intel", Backend::Vulkan, DeviceType::IntegratedGpu),
            c("Mesa GL", Backend::Gl, DeviceType::DiscreteGpu),
            c("RTX", Backend::Vulkan, DeviceType::DiscreteGpu),
        ];
        assert_eq!(choose(&list, None), Ok(3));
        assert_eq!(choose(&list[..3], None), Ok(1));
    }

    #[test]
    fn gl_is_the_last_resort() {
        let list = vec![
            c("llvmpipe GL", Backend::Gl, DeviceType::Cpu),
            c("SVGA3D", Backend::Gl, DeviceType::Other),
        ];
        assert_eq!(choose(&list, None), Ok(1));
        assert_eq!(choose(&list[..1], None), Ok(0));
    }

    #[test]
    fn noop_is_never_chosen() {
        let list = vec![c("noop", Backend::Noop, DeviceType::Other)];
        assert!(choose(&list, None).is_err());
        assert!(choose(&[], None).is_err());
    }

    #[test]
    fn adapter_name_filter_overrides_ranking() {
        assert_eq!(choose(&vmware(), Some("svga")), Ok(0));
        assert_eq!(choose(&vmware(), Some("LLVMPIPE")), Ok(1));
        let e = choose(&vmware(), Some("rtx")).unwrap_err();
        assert!(e.contains("WGPU_ADAPTER_NAME"), "{e}");
    }
}
