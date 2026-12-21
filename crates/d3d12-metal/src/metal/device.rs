//! The D3D12-specific Metal 4 device view over [`metal_core::Device`].
//!
//! Shares the single process-wide `MTLDevice` and `MTLResidencySet` owned by
//! `metal-core` (via `Deref<Target = metal_core::Device>`) and layers D3D12
//! native capability probing, DXGI VRAM budget reporting, and allocation counters.

pub use metal_core::device::{
    available_headroom_bytes, detect_apple_gpu_family, physical_memory, process_phys_footprint,
    shader_validation_enabled, thermal_state, MtlDevice, MAX_REPORTED_VRAM, MIN_REPORTED_VRAM,
    MTL_GPU_FAMILY_APPLE11,
};
use metal_core::device::{process_vm_snapshot, register_residency_hooks, ResidencyHooks};
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

static LIVE_HEAP_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_COMMITTED_BUF_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_COMMITTED_TEX_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_DESC_HEAP_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_UPLOAD_RING_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_ICB_BYTES: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn note_heap_alloc(bytes: u64) {
    LIVE_HEAP_BYTES.fetch_add(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_heap_free(bytes: u64) {
    LIVE_HEAP_BYTES.fetch_sub(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_cbuf_alloc(bytes: u64) {
    LIVE_COMMITTED_BUF_BYTES.fetch_add(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_cbuf_free(bytes: u64) {
    LIVE_COMMITTED_BUF_BYTES.fetch_sub(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_ctex_alloc(bytes: u64) {
    LIVE_COMMITTED_TEX_BYTES.fetch_add(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_ctex_free(bytes: u64) {
    LIVE_COMMITTED_TEX_BYTES.fetch_sub(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_desc_alloc(bytes: u64) {
    LIVE_DESC_HEAP_BYTES.fetch_add(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_desc_free(bytes: u64) {
    LIVE_DESC_HEAP_BYTES.fetch_sub(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_ring_alloc(bytes: u64) {
    LIVE_UPLOAD_RING_BYTES.fetch_add(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_ring_free(bytes: u64) {
    LIVE_UPLOAD_RING_BYTES.fetch_sub(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_icb_alloc(bytes: u64) {
    LIVE_ICB_BYTES.fetch_add(bytes, Ordering::Relaxed);
}
#[inline]
pub(crate) fn note_icb_free(bytes: u64) {
    LIVE_ICB_BYTES.fetch_sub(bytes, Ordering::Relaxed);
}

/// Thread-safe wrapper combining the shared [`metal_core::Device`] with
/// D3D12-specific probed hardware capabilities.
pub struct Device {
    pub core: &'static metal_core::Device,
    /// Hardware capabilities probed once at device initialization to size
    /// native `compat` dispatch/coalescing policies.
    pub native_caps: super::native::NativeHardwareCaps,
}

impl Deref for Device {
    type Target = metal_core::Device;
    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        self.core
    }
}

/// The system default Metal 4 device with D3D12 capabilities, or `None`.
pub fn device() -> Option<&'static Device> {
    static D: OnceLock<Option<Device>> = OnceLock::new();
    D.get_or_init(|| {
        register_residency_hooks(ResidencyHooks {
            on_add: || super::encstats::inc(&super::encstats::c::res_add),
            on_remove: || super::encstats::inc(&super::encstats::c::res_remove),
            on_commit: || super::encstats::inc(&super::encstats::c::res_commit),
        });
        let core = metal_core::device()?;
        let native_caps = objc2::rc::autoreleasepool(|_| {
            let caps = super::native::policy::probe_hardware_caps(
                &core.dev,
                core.apple_gpu_family,
                core.gpu_core_count,
                core.recommended_working_set,
                core.shader_validation,
            );
            if !dxil_metal::cache::source_compilation_disabled() {
                dxil_metal::native::set_probed_rtz_fp_conversion(caps.metal41_rtz_fp);
            }
            super::gpunan::probe_f16_overflow_for_device(&core.dev, &core.name);
            caps
        });
        let m = Device { core, native_caps };
        log::info!(
            target: "d3d",
            "Metal device: {} (registry {:#x}, cores {}, unified {}, family Apple{}, apple10 {}, apple11 {}, nax {}, rog {}, m41_rtz {}/{}, view_min_lod {}/{}, rgb32_tbuf {}/{}, min_phys_groups {}, admission {:?}, recommended working set {} MiB, reported VRAM {} MiB, translated {})",
            m.name,
            m.registry_id,
            m.gpu_core_count,
            m.unified_memory,
            m.apple_gpu_family,
            m.apple10,
            m.apple11,
            m.has_neural_accelerators(),
            m.raster_order_groups,
            m.native_caps.metal41_rtz_fp,
            dxil_metal::pso_cache::rtz_fp_conversion_enabled(),
            m.native_caps.view_min_lod,
            m.supports_texture_view_min_lod(),
            m.native_caps.rgb32_tbuf,
            m.supports_rgb32_texture_buffer(),
            m.native_caps.min_phys_groups,
            super::native::AdmissionMode::active(),
            m.recommended_working_set >> 20,
            m.reported_vram() >> 20,
            super::is_translated()
        );
        Some(m)
    })
    .as_ref()
}

impl Device {
    #[inline]
    pub fn supports_rgb32_texture_buffer(&self) -> bool {
        self.apple10
            && super::m41::resolve_with_probe("PORT_METAL41_RGB32_TBUF", self.native_caps.rgb32_tbuf)
    }

    #[inline]
    pub fn supports_texture_view_min_lod(&self) -> bool {
        self.apple10
            && super::m41::resolve_with_probe(
                "PORT_METAL41_VIEW_MIN_LOD",
                self.native_caps.view_min_lod,
            )
    }

    /// What DXGI reports as `DedicatedVideoMemory` in `IDXGIAdapter::GetDesc*`.
    #[inline]
    pub fn reported_vram(&self) -> u64 {
        self.core.reported_vram()
    }

    /// Live `(budget, current_usage)` for `IDXGIAdapter3::QueryVideoMemoryInfo`.
    pub fn dynamic_vram_budget(&self) -> (u64, u64) {
        let reported = self.reported_vram();
        let gpu_used = self.current_allocated();
        if let Some(avail) = available_headroom_bytes() {
            let cap = reported.min(ios_gpu_budget_cap_bytes_for(process_phys_footprint(), avail));
            let budget = compute_ios_vram_budget(cap, gpu_used, avail, ios_jetsam_headroom_bytes());
            (budget, gpu_used)
        } else {
            (reported, gpu_used)
        }
    }

    /// Stable non-zero 16-bit PCI-style device id: FNV-1a of the device name.
    pub fn pci_device_id(&self) -> u32 {
        let mut h: u32 = 0x811c_9dc5;
        for b in self.name.bytes() {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        let id = (h ^ (h >> 16)) & 0xFFFF;
        if id == 0 { 1 } else { id }
    }

    /// Bytes currently allocated on the device (including private DXR acceleration structures).
    pub fn current_allocated(&self) -> u64 {
        use objc2_metal::MTLDevice;
        (self.dev.currentAllocatedSize() as u64)
            .saturating_add(crate::rt::accel::stats().private_bytes)
    }
}

/// Safety reserve kept below the iOS Jetsam ceiling (`PORT_IOS_JETSAM_HEADROOM_MB`, default 1536 MiB).
pub fn ios_jetsam_headroom_bytes() -> u64 {
    static H: OnceLock<u64> = OnceLock::new();
    *H.get_or_init(|| {
        std::env::var("PORT_IOS_JETSAM_HEADROOM_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(1536)
            << 20
    })
}

pub fn compute_ios_gpu_budget_cap(phys_footprint: u64, proc_avail: u64) -> u64 {
    const MIN_CAP: u64 = 1536 << 20;
    const MAX_CAP: u64 = 4096 << 20;
    let total_jetsam = phys_footprint.saturating_add(proc_avail);
    ((total_jetsam / 100).saturating_mul(45)).clamp(MIN_CAP, MAX_CAP)
}

pub fn ios_gpu_budget_cap_bytes_for(phys_footprint: u64, proc_avail: u64) -> u64 {
    static ENV_CAP: OnceLock<Option<u64>> = OnceLock::new();
    let explicit = *ENV_CAP.get_or_init(|| {
        std::env::var("PORT_IOS_GPU_BUDGET_CAP_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|mb| mb << 20)
    });
    explicit.unwrap_or_else(|| compute_ios_gpu_budget_cap(phys_footprint, proc_avail))
}

pub fn compute_ios_vram_budget(
    reported_vram: u64,
    gpu_used: u64,
    proc_avail: u64,
    headroom: u64,
) -> u64 {
    const MIN_BUDGET: u64 = 512 << 20;
    let raw = if proc_avail >= headroom {
        gpu_used.saturating_add(proc_avail - headroom)
    } else {
        gpu_used.saturating_sub(headroom - proc_avail)
    };
    raw.clamp(MIN_BUDGET.min(reported_vram), reported_vram)
}

/// Log a compact snapshot of Darwin physical footprint, iOS Jetsam headroom, and Metal GPU usage.
pub fn log_memory_snapshot(tag: &str) {
    let vm = process_vm_snapshot();
    let fp_mb = vm.phys_footprint as f64 / (1024.0 * 1024.0);
    let int_mb = vm.internal as f64 / (1024.0 * 1024.0);
    let cmp_mb = vm.compressed as f64 / (1024.0 * 1024.0);
    let dev_mb = vm.device as f64 / (1024.0 * 1024.0);
    let (budget_mb, gpu_mb) = device()
        .map(|d| {
            let (b, u) = d.dynamic_vram_budget();
            (b as f64 / (1024.0 * 1024.0), u as f64 / (1024.0 * 1024.0))
        })
        .unwrap_or((0.0, 0.0));
    let heaps_mb = LIVE_HEAP_BYTES.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    let cbuf_mb = LIVE_COMMITTED_BUF_BYTES.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    let ctex_mb = LIVE_COMMITTED_TEX_BYTES.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    let desc_mb = LIVE_DESC_HEAP_BYTES.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    let ring_mb = LIVE_UPLOAD_RING_BYTES.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    let icb_mb = LIVE_ICB_BYTES.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    if let Some(avail) = available_headroom_bytes() {
        let avail_mb = avail as f64 / (1024.0 * 1024.0);
        log::info!(
            target: "d3d",
            "mem[{tag}]: phys_footprint={fp_mb:.1} MiB (int={int_mb:.0} cmp={cmp_mb:.0} dev={dev_mb:.0}), ios_avail={avail_mb:.1} MiB, gpu_alloc={gpu_mb:.1} MiB (heaps={heaps_mb:.0} cbuf={cbuf_mb:.0} ctex={ctex_mb:.0} desc={desc_mb:.0} ring={ring_mb:.0} icb={icb_mb:.0}), dxgi_budget={budget_mb:.1} MiB"
        );
    } else {
        log::info!(
            target: "d3d",
            "mem[{tag}]: phys_footprint={fp_mb:.1} MiB (int={int_mb:.0} cmp={cmp_mb:.0} dev={dev_mb:.0}), gpu_alloc={gpu_mb:.1} MiB (heaps={heaps_mb:.0} cbuf={cbuf_mb:.0} ctex={ctex_mb:.0} desc={desc_mb:.0} ring={ring_mb:.0} icb={icb_mb:.0}), dxgi_budget={budget_mb:.1} MiB"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_metal::MTLDevice;

    #[test]
    fn ios_vram_budget_tracks_jetsam_headroom() {
        let reported = MIN_REPORTED_VRAM;
        let headroom = 1024 << 20;
        assert_eq!(compute_ios_vram_budget(reported, 1024 << 20, 3072 << 20, headroom), 3072 << 20);
        assert_eq!(compute_ios_vram_budget(reported, 2048 << 20, 8192 << 20, headroom), reported);
        let pressured = compute_ios_vram_budget(reported, 2048 << 20, 512 << 20, headroom);
        assert_eq!(pressured, 1536 << 20);
        assert!(pressured < (2048 << 20));
        assert_eq!(compute_ios_vram_budget(reported, 600 << 20, 10 << 20, headroom), 512 << 20);
    }

    #[test]
    fn ios_gpu_budget_cap_scales_with_jetsam_ceiling() {
        let cap_4g = compute_ios_gpu_budget_cap(2048 << 20, 2048 << 20);
        assert!(cap_4g >= (1800 << 20) && cap_4g <= (1900 << 20));
        let cap_8g = compute_ios_gpu_budget_cap(5739 << 20, 2453 << 20);
        assert!(cap_8g >= (3600 << 20) && cap_8g <= (3800 << 20));
        let budget_8g = compute_ios_vram_budget(cap_8g, 2686 << 20, 2453 << 20, 1536 << 20);
        assert!(budget_8g > (3500 << 20));
        let pressured_8g = compute_ios_vram_budget(cap_8g, 2686 << 20, 1024 << 20, 1536 << 20);
        assert!(pressured_8g < (2686 << 20));
        assert_eq!(compute_ios_gpu_budget_cap(4096 << 20, 12288 << 20), 4096 << 20);
        assert_eq!(compute_ios_gpu_budget_cap(1024 << 20, 1024 << 20), 1536 << 20);
    }

    #[test]
    fn apple_gpu_family_and_rog_capabilities() {
        let Some(dev) = device() else {
            return;
        };
        assert!(dev.metal4);
        assert!(dev.apple_gpu_family >= 7);
        assert_eq!(dev.apple10, dev.apple_gpu_family >= 10);
        assert_eq!(dev.apple11, dev.apple_gpu_family >= 11);
        assert_eq!(dev.has_neural_accelerators(), dev.apple10 && dev.metal4);
        assert_eq!(dev.has_native_fp8_nax(), dev.apple11 && dev.metal4);
        assert_eq!(dev.supports_raster_order_groups(), dev.dev.areRasterOrderGroupsSupported());
        assert!(dev.supports_raster_order_groups());
        assert_ne!(dev.pci_device_id(), 0);
    }
}
