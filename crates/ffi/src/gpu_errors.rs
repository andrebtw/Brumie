// SPDX-License-Identifier: GPL-3.0-or-later
//! GPU errors the device reports outside any call that could return them
//! (wgpu's "uncaptured errors"). Without a handler wgpu panics, which on the
//! render thread would take the app down.
//!
//! Only the kind is kept: the error's text could name resources and is never
//! stored, formatted or logged.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

/// The class of a GPU error, from `wgpu::Error`'s variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GpuErrorKind {
    /// A bug in the commands or data given to the GPU. Drawing goes on.
    Validation,
    /// The GPU ran out of memory. The device is rebuilt.
    OutOfMemory,
    /// Any other failure (device lost, driver error). The device is rebuilt.
    Internal,
}

impl GpuErrorKind {
    fn code(self) -> u8 {
        match self {
            GpuErrorKind::Validation => 1,
            GpuErrorKind::OutOfMemory => 2,
            GpuErrorKind::Internal => 3,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(GpuErrorKind::Validation),
            2 => Some(GpuErrorKind::OutOfMemory),
            3 => Some(GpuErrorKind::Internal),
            _ => None,
        }
    }

    fn is_fatal(self) -> bool {
        !matches!(self, GpuErrorKind::Validation)
    }
}

/// Counters shared between the device's error handler (any thread) and the
/// render thread.
pub struct GpuErrors {
    count: AtomicU64,
    last: AtomicU8,
    fatal: AtomicBool,
}

impl GpuErrors {
    pub fn new() -> Arc<Self> {
        Arc::new(GpuErrors {
            count: AtomicU64::new(0),
            last: AtomicU8::new(0),
            fatal: AtomicBool::new(false),
        })
    }

    /// Counts an error. Out of memory and internal errors also ask for a new
    /// device (see [`take_fatal`](Self::take_fatal)).
    pub fn record(&self, kind: GpuErrorKind) {
        self.last.store(kind.code(), Ordering::Relaxed);
        if kind.is_fatal() {
            self.fatal.store(true, Ordering::Release);
        }
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    /// Errors recorded so far.
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    /// The kind of the latest error.
    pub fn last(&self) -> Option<GpuErrorKind> {
        GpuErrorKind::from_code(self.last.load(Ordering::Relaxed))
    }

    /// True once per fatal error: the device should be rebuilt.
    pub fn take_fatal(&self) -> bool {
        self.fatal.swap(false, Ordering::AcqRel)
    }
}

/// Routes `device`'s uncaptured errors into `errors`. The handler never
/// panics and never formats the error.
pub fn install(device: &wgpu::Device, errors: Arc<GpuErrors>) {
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        let kind = match error {
            wgpu::Error::Validation { .. } => GpuErrorKind::Validation,
            wgpu::Error::OutOfMemory { .. } => GpuErrorKind::OutOfMemory,
            wgpu::Error::Internal { .. } => GpuErrorKind::Internal,
        };
        errors.record(kind);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_each_kind() {
        let e = GpuErrors::new();
        assert_eq!(e.count(), 0);
        assert_eq!(e.last(), None);
        e.record(GpuErrorKind::Validation);
        e.record(GpuErrorKind::Internal);
        assert_eq!(e.count(), 2);
        assert_eq!(e.last(), Some(GpuErrorKind::Internal));
    }

    #[test]
    fn fatal_kinds_request_recovery_once() {
        let e = GpuErrors::new();
        e.record(GpuErrorKind::Validation);
        assert!(!e.take_fatal());
        e.record(GpuErrorKind::OutOfMemory);
        assert!(e.take_fatal());
        assert!(!e.take_fatal());
        e.record(GpuErrorKind::Internal);
        assert!(e.take_fatal());
    }

    #[test]
    fn validation_error_is_recorded_not_raised() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::None,
                force_fallback_adapter: true,
                ..Default::default()
            }))
        else {
            eprintln!("no Vulkan fallback adapter: skipped");
            return;
        };
        let Ok((device, _queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("brumie gpu errors test"),
                ..Default::default()
            }))
        else {
            eprintln!("no device: skipped");
            return;
        };
        let errors = GpuErrors::new();
        install(&device, errors.clone());
        // MAP_READ and MAP_WRITE together is invalid.
        let _buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: false,
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert_eq!(errors.count(), 1);
        assert_eq!(errors.last(), Some(GpuErrorKind::Validation));
        assert!(!errors.take_fatal());
    }
}
