//! The Metal device behind the single DXGI adapter / D3D12 device.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::Message;
use objc2_metal::*;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};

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

pub type MtlDevice = ProtocolObject<dyn MTLDevice>;

/// Floor of the reported budget: the game's `d3d12_init_and_check` warns
/// when `DedicatedVideoMemory <= 0x157BFFFFF` (~5.37 GiB).
pub const MIN_REPORTED_VRAM: u64 = 0x1_5800_0000;
/// Ceiling of the reported budget: unified-memory Macs report hundreds of
/// GiB of working set, which overflows/oversizes the game's pool math.
pub const MAX_REPORTED_VRAM: u64 = 48 << 30;

/// Maximum allocations or bytes buffered in staged removals before
/// `remove_resident` eagerly commits `Device::residency` (when uncontended) so
/// bulk drops and memory-pressure evictions release GPU memory promptly without
/// waiting for a submit.
const PENDING_REMOVAL_MAX_COUNT: usize = 64;
const PENDING_REMOVAL_MAX_BYTES: usize = 32 << 20;

enum StagedResidencyOp {
    Add(Retained<ProtocolObject<dyn MTLAllocation>>),
    Remove(Retained<ProtocolObject<dyn MTLAllocation>>),
}

#[derive(Default)]
struct StagedResidency {
    /// Ordered residency mutations staged by `add_resident` / `remove_resident`
    /// without calling Metal or blocking behind in-flight command-queue commits
    /// (such as `CommitWorker`'s 2-3 ms ANE/MPSGraph `preCommit`).
    ///
    /// Both `Add` and `Remove` retain their allocation until after
    /// `MTLResidencySet::commit()` completes so no removed allocation can
    /// deallocate while still referenced by the previously-committed snapshot.
    ops: Vec<StagedResidencyOp>,
    /// Monotonic sequence incremented on every `Add`. Only additions MUST commit
    /// before the next GPU command-buffer submission; removals stay safely
    /// retained in `ops` until the next add-driven commit, removal-cap drain, or
    /// explicit `commit_residency()`.
    add_seq: u64,
    /// Monotonic sequence incremented on every `Add` or `Remove`, used by
    /// `commit_residency()` so callers never return before an in-progress
    /// removal commit finishes.
    op_seq: u64,
    /// Number and byte sum of `Remove` entries currently buffered in `ops`.
    removal_count: usize,
    removal_bytes: usize,
}

/// `MTLGPUFamilyApple11` (`1011`, macOS 27 / iOS 27 SDK; M6 / A20+).
/// Metal's `supportsFamily:` is cumulative, so future Apple GPU families (`Apple12+`)
/// also return `true` for `Apple11`, `Apple10`, `Apple9`, etc.
pub const MTL_GPU_FAMILY_APPLE11: MTLGPUFamily = MTLGPUFamily(1011);

/// Highest recognized Apple Silicon GPU family supported by `dev` (7 = M1, 8 = M2,
/// 9 = M3/M4, 10 = M5, 11 = M6+).
pub fn detect_apple_gpu_family(dev: &MtlDevice) -> u32 {
    if dev.supportsFamily(MTL_GPU_FAMILY_APPLE11) {
        11
    } else if dev.supportsFamily(MTLGPUFamily::Apple10) {
        10
    } else if dev.supportsFamily(MTLGPUFamily::Apple9) {
        9
    } else if dev.supportsFamily(MTLGPUFamily::Apple8) {
        8
    } else if dev.supportsFamily(MTLGPUFamily::Apple7) {
        7
    } else if dev.supportsFamily(MTLGPUFamily::Apple6) {
        6
    } else {
        0
    }
}

#[cfg(target_os = "macos")]
fn detect_gpu_core_count(registry_id: u64) -> u32 {
    use std::ffi::{c_char, c_int, c_void};
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingServices(
            main_port: u32,
            matching: *mut c_void,
            existing: *mut u32,
        ) -> c_int;
        fn IOIteratorNext(iterator: u32) -> u32;
        fn IORegistryEntryGetRegistryEntryID(entry: u32, entry_id: *mut u64) -> c_int;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: *const c_void,
            allocator: *const c_void,
            options: u32,
        ) -> *const c_void;
        fn IOObjectRelease(object: u32) -> c_int;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFNumberGetValue(number: *const c_void, the_type: isize, value_ptr: *mut c_void) -> u8;
        fn CFRelease(cf: *const c_void);
    }
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    unsafe {
        let matching = IOServiceMatching(c"AGXAccelerator".as_ptr());
        if matching.is_null() {
            return 0;
        }
        let mut iter: u32 = 0;
        // IOServiceGetMatchingServices consumes `matching` on both success and failure.
        if IOServiceGetMatchingServices(0, matching, &mut iter) != 0 || iter == 0 {
            return 0;
        }
        let key = CFStringCreateWithCString(
            std::ptr::null(),
            c"gpu-core-count".as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        );
        let mut fallback = 0u32;
        let mut matched = 0u32;
        if !key.is_null() {
            loop {
                let entry = IOIteratorNext(iter);
                if entry == 0 {
                    break;
                }
                let prop = IORegistryEntryCreateCFProperty(entry, key, std::ptr::null(), 0);
                if !prop.is_null() {
                    let mut val: i32 = 0;
                    if CFGetTypeID(prop) == CFNumberGetTypeID()
                        && CFNumberGetValue(
                            prop,
                            K_CF_NUMBER_SINT32_TYPE,
                            (&mut val as *mut i32).cast(),
                        ) != 0
                        && val > 0
                    {
                        let cores = val as u32;
                        if fallback == 0 {
                            fallback = cores;
                        }
                        let mut eid = 0u64;
                        if IORegistryEntryGetRegistryEntryID(entry, &mut eid) == 0
                            && eid == registry_id
                        {
                            matched = cores;
                            CFRelease(prop);
                            IOObjectRelease(entry);
                            break;
                        }
                    }
                    CFRelease(prop);
                }
                IOObjectRelease(entry);
            }
            CFRelease(key);
        }
        IOObjectRelease(iter);
        if matched != 0 { matched } else { fallback }
    }
}

#[cfg(not(target_os = "macos"))]
fn detect_gpu_core_count(_registry_id: u64) -> u32 {
    0
}

/// Thread-safe wrapper (MTLDevice is documented as thread-safe).
pub struct Device {
    pub dev: Retained<MtlDevice>,
    pub name: String,
    pub registry_id: u64,
    pub unified_memory: bool,
    pub recommended_working_set: u64,
    pub metal4: bool,
    /// Highest recognized Apple GPU family (`7` = M1, `8` = M2, `9` = M3/M4, `10` = M5, `11` = M6+).
    pub apple_gpu_family: u32,
    /// True on Apple GPU Family 10+ (e.g. M5 / M6 / A19 Pro+), required for macOS 27
    /// read-only `MTLPixelFormatRGB32{Float,Uint,Sint}` texture buffers and hardware view `minLOD`.
    pub apple10: bool,
    /// True when the GPU supports hardware fragment Raster Order Groups
    /// (`-[MTLDevice areRasterOrderGroupsSupported]`), backing D3D12/D3D11 ROVs.
    pub raster_order_groups: bool,
    /// True when the GPU supports fixed-function color blending on 32-bit float
    /// attachments (`R32Float`, `RG32Float`, `RGBA32Float`), i.e. macOS Apple Silicon
    /// (`MTLGPUFamily::Mac2`); false on iOS Apple7-9 devices.
    pub float32_blend: bool,
    /// True when Apple Metal GPU Shader Validation (`MTL_SHADER_VALIDATION` /
    /// `MTLGPUDebugDevice`) is active for this process.
    pub shader_validation: bool,
    /// Physical GPU core count (`0` when unavailable, e.g. iOS sandbox).
    pub gpu_core_count: u32,
    /// Hardware capabilities probed once at device initialization to size
    /// native `compat` dispatch/coalescing policies.
    pub native_caps: super::native::NativeHardwareCaps,
    /// Device-wide residency set: everything the GPU may touch through
    /// descriptor heaps or GPU VAs lives here (Metal 4 has no implicit
    /// residency). Commit is batched: see [`Device::commit_residency`].
    pub residency: Retained<ProtocolObject<dyn MTLResidencySet>>,
    /// Short-held staging queue for `add_resident` / `remove_resident`. Never held
    /// across any Metal call (`addAllocation`, `removeAllocation`, `commit`, or
    /// `MTL4CommandQueue::commit:count:`), so resource-creation and reaper threads
    /// never block on `CommitWorker` and never queue writers on `residency_metal`.
    ///
    /// Lock ordering: always acquire `residency_metal` before `residency_staging`.
    residency_staging: Mutex<StagedResidency>,
    /// Synchronizes actual `MTLResidencySet` mutations (`addAllocation`,
    /// `removeAllocation`, `commit`) against concurrent queue reads
    /// (`addResidencySet`, `MTL4CommandQueue::commit:count:`).
    /// Stores the `add_seq` last committed into `self.residency`.
    residency_metal: RwLock<u64>,
    /// Fast-path mirror of `StagedResidency::add_seq` (written under `residency_staging`).
    residency_staged_add_seq: AtomicU64,
    /// Fast-path mirror of the `add_seq` stored inside `residency_metal`.
    residency_committed_add_seq: AtomicU64,
    /// Fast-path mirror of `StagedResidency::op_seq` (written under `residency_staging`).
    residency_staged_op_seq: AtomicU64,
    /// Fast-path mirror of the `op_seq` last committed into `self.residency`
    /// (updated only after `MTLResidencySet::commit()` completes).
    residency_committed_op_seq: AtomicU64,
    /// Set when `remove_resident` reaches the removal cap while `residency_metal`
    /// is held by an in-flight queue commit, so the exiting commit reader drains
    /// staged removals immediately once uncontended.
    residency_removal_cap_hit: AtomicBool,
    /// Number of in-flight long-running ML commits (e.g. MetalFX `preCommit`) currently
    /// holding `residency_metal.read()`. Mirrored under `residency_ml_wait.0` so
    /// offloaded Copy/Compute queues wait on the condvar instead of queuing a
    /// writer-preferring lock on `residency_metal`.
    residency_ml_active: AtomicUsize,
    residency_ml_wait: (Mutex<usize>, Condvar),
}
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

/// True when Apple Metal Shader Validation (`MTL_SHADER_VALIDATION` or an active
/// `MTLGPUDebug*` device wrapper) is enabled. Cached once on first query (zero overhead
/// when shader validation is off).
#[inline]
pub fn shader_validation_enabled() -> bool {
    device().is_some_and(|d| d.shader_validation)
}

#[link(name = "Metal", kind = "framework")]
extern "C" {}
#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}

/// The system default Metal device, or `None` (no GPU / no Metal 4).
pub fn device() -> Option<&'static Device> {
    static D: OnceLock<Option<Device>> = OnceLock::new();
    D.get_or_init(|| {
        objc2::rc::autoreleasepool(|_| {
            super::gpucapture::pre_device_init();
            let dev = MTLCreateSystemDefaultDevice()?;
            let metal4 = dev.supportsFamily(MTLGPUFamily::Metal4);
            let apple_gpu_family = detect_apple_gpu_family(&dev);
            let apple10 = apple_gpu_family >= 10;
            let raster_order_groups = dev.areRasterOrderGroupsSupported();
            #[allow(deprecated)]
            let float32_blend = dev.supportsFamily(MTLGPUFamily::Mac2);
            if !metal4 {
                log::error!(target: "d3d", "{}: Metal 4 not supported; no D3D12 adapter", dev.name());
                return None;
            }
            let rsd = MTLResidencySetDescriptor::new();
            rsd.setLabel(Some(&objc2_foundation::NSString::from_str("port d3d12 device residency")));
            let residency = match dev.newResidencySetWithDescriptor_error(&rsd) {
                Ok(r) => r,
                Err(e) => {
                    log::error!(target: "d3d", "newResidencySet failed: {e}");
                    return None;
                }
            };
            let shader_validation = dxil_metal::pso_cache::shader_validation_requested(&dev);
            let dev_name = dev.name().to_string();
            let registry_id = dev.registryID();
            let recommended_working_set = dev.recommendedMaxWorkingSetSize();
            let gpu_core_count = detect_gpu_core_count(registry_id);
            let native_caps = super::native::policy::probe_hardware_caps(
                &dev,
                apple_gpu_family,
                gpu_core_count,
                recommended_working_set,
                shader_validation,
            );
            if !dxil_metal::cache::source_compilation_disabled() {
                dxil_metal::native::set_probed_rtz_fp_conversion(native_caps.metal41_rtz_fp);
            }
            super::gpunan::probe_f16_overflow_for_device(&dev, &dev_name);
            let m = Device {
                name: dev_name,
                registry_id,
                unified_memory: dev.hasUnifiedMemory(),
                recommended_working_set,
                metal4,
                apple_gpu_family,
                apple10,
                raster_order_groups,
                float32_blend,
                shader_validation,
                gpu_core_count,
                native_caps,
                residency,
                residency_staging: Mutex::new(StagedResidency::default()),
                residency_metal: RwLock::new(0),
                residency_staged_add_seq: AtomicU64::new(0),
                residency_committed_add_seq: AtomicU64::new(0),
                residency_staged_op_seq: AtomicU64::new(0),
                residency_committed_op_seq: AtomicU64::new(0),
                residency_removal_cap_hit: AtomicBool::new(false),
                residency_ml_active: AtomicUsize::new(0),
                residency_ml_wait: (Mutex::new(0), Condvar::new()),
                dev,
            };
            log::info!(
                target: "d3d",
                "Metal device: {} (registry {:#x}, cores {}, unified {}, family Apple{}, apple10 {}, rog {}, m41_rtz {}/{}, view_min_lod {}/{}, rgb32_tbuf {}/{}, min_phys_groups {}, admission {:?}, recommended working set {} MiB, reported VRAM {} MiB, translated {})",
                m.name,
                m.registry_id,
                m.gpu_core_count,
                m.unified_memory,
                m.apple_gpu_family,
                m.apple10,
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
    })
    .as_ref()
}

impl Device {
    /// True when the active GPU supports macOS 27 read-only `MTLPixelFormatRGB32{Float,Uint,Sint}`
    /// texture buffers (`Apple10`+) AND either `PORT_METAL41_RGB32_TBUF` / `PORT_METAL41` is
    /// enabled or a `compat` shader profile is active with a positive `native_caps.rgb32_tbuf`
    /// probe (and neither env knob explicitly disabled it).
    #[inline]
    pub fn supports_rgb32_texture_buffer(&self) -> bool {
        self.apple10
            && super::m41::resolve_with_probe("PORT_METAL41_RGB32_TBUF", self.native_caps.rgb32_tbuf)
    }

    /// True when the active Metal device supports `samples` MSAA samples for render targets
    /// and render pipelines (`-[MTLDevice supportsTextureSampleCount:]`).
    #[inline]
    pub fn supports_sample_count(&self, samples: u32) -> bool {
        self.dev.supportsTextureSampleCount(samples as usize)
    }

    /// True when the active Metal device supports programmable MSAA sample positions
    /// (`-[MTLDevice areProgrammableSamplePositionsSupported]`).
    #[inline]
    pub fn supports_programmable_sample_positions(&self) -> bool {
        self.dev.areProgrammableSamplePositionsSupported()
    }

    /// True when the active Metal device supports hardware fragment Raster Order Groups
    /// (`-[MTLDevice areRasterOrderGroupsSupported]`), backing D3D12/D3D11 ROVs.
    #[inline]
    pub fn supports_raster_order_groups(&self) -> bool {
        self.raster_order_groups
    }

    /// True when the active GPU supports macOS 27 hardware `MTLTextureViewDescriptor.minLOD`
    /// (`Apple10`+; `Apple9` asserts `device does not support TextureViewMinLOD` under Metal
    /// validation) AND either `PORT_METAL41_VIEW_MIN_LOD` / `PORT_METAL41` is enabled or a
    /// `compat` shader profile is active with a positive `native_caps.view_min_lod` probe
    /// (and neither env knob explicitly disabled it).
    #[inline]
    pub fn supports_texture_view_min_lod(&self) -> bool {
        self.apple10
            && super::m41::resolve_with_probe(
                "PORT_METAL41_VIEW_MIN_LOD",
                self.native_caps.view_min_lod,
            )
    }

    /// What DXGI reports as `DedicatedVideoMemory` in `IDXGIAdapter::GetDesc*`:
    /// `PORT_VRAM_MB` / `AW2_VRAM_MB` if set; on iOS defaults to `MIN_REPORTED_VRAM`
    /// (~5.375 GiB, satisfying desktop minimum-VRAM startup gates without over-reporting
    /// 8+ GiB on unified-memory phones where CPU + GPU share one Jetsam limit); on macOS
    /// uses `recommendedMaxWorkingSetSize` clamped to [`MIN_REPORTED_VRAM`, `MAX_REPORTED_VRAM`].
    pub fn reported_vram(&self) -> u64 {
        if let Some(mb) = std::env::var("PORT_VRAM_MB")
            .or_else(|_| std::env::var("AW2_VRAM_MB"))
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            return mb << 20;
        }
        if cfg!(target_os = "ios") {
            return self.recommended_working_set.min(MIN_REPORTED_VRAM).max(MIN_REPORTED_VRAM);
        }
        self.recommended_working_set.clamp(MIN_REPORTED_VRAM, MAX_REPORTED_VRAM)
    }

    /// Live `(budget, current_usage)` for `IDXGIAdapter3::QueryVideoMemoryInfo`.
    ///
    /// On iOS, CPU heaps, static AOT code, Metal compiler scratch, and GPU allocations
    /// all share one process Jetsam ceiling. Computing the live GPU budget from
    /// `os_proc_available_memory()` (with a safety reserve) tells D3D12 texture/resource
    /// streamers to stop growing and evict mips before iOS sends `SIGKILL`.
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
        (self.dev.currentAllocatedSize() as u64).saturating_add(crate::rt::accel::stats().private_bytes)
    }

    pub fn add_resident(&self, a: &ProtocolObject<dyn MTLAllocation>) {
        let retained = a.retain();
        {
            let mut st = self.residency_staging.lock().unwrap();
            st.ops.push(StagedResidencyOp::Add(retained));
            st.add_seq += 1;
            st.op_seq += 1;
            self.residency_staged_add_seq.store(st.add_seq, Ordering::Release);
            self.residency_staged_op_seq.store(st.op_seq, Ordering::Release);
        }
        super::encstats::inc(&super::encstats::c::res_add);
    }

    pub fn remove_resident(&self, a: &ProtocolObject<dyn MTLAllocation>) {
        let retained = a.retain();
        let bytes = a.allocatedSize();
        let hit_cap = {
            let mut st = self.residency_staging.lock().unwrap();
            st.ops.push(StagedResidencyOp::Remove(retained));
            st.op_seq += 1;
            st.removal_count += 1;
            st.removal_bytes = st.removal_bytes.saturating_add(bytes);
            // Removals alone do NOT advance `add_seq` / `residency_staged_add_seq`:
            // the previously-committed residency snapshot remains valid while `ops`
            // retains each removed allocation, avoiding full residency-set commits on
            // the GPU submit hot path during background drops.
            self.residency_staged_op_seq.store(st.op_seq, Ordering::Release);
            st.removal_count >= PENDING_REMOVAL_MAX_COUNT
                || st.removal_bytes >= PENDING_REMOVAL_MAX_BYTES
        };
        super::encstats::inc(&super::encstats::c::res_remove);
        if hit_cap && !self.try_commit_residency() {
            self.residency_removal_cap_hit.store(true, Ordering::SeqCst);
            std::sync::atomic::fence(Ordering::SeqCst);
            let _ = self.try_commit_residency();
        }
    }

    /// Attach the device-wide residency set to `q` without racing concurrent
    /// `addAllocation` / `removeAllocation` / `commit` mutations.
    pub fn attach_residency(&self, q: &ProtocolObject<dyn MTL4CommandQueue>) {
        {
            let _r = self.residency_metal.read().unwrap();
            q.addResidencySet(&self.residency);
        }
        self.drain_deferred_removal_cap();
    }

    /// Apply all staged residency mutations to `self.residency` and commit them
    /// while holding `residency_metal.write()`. Returns the drained ops so the
    /// caller drops retained allocations outside all locks.
    fn flush_staged_with_write_guard(
        &self,
        committed_seq: &mut u64,
        adds_only: bool,
    ) -> Vec<StagedResidencyOp> {
        let (ops, drained_add_seq, drained_op_seq) = {
            let mut st = self.residency_staging.lock().unwrap();
            if adds_only && st.add_seq <= *committed_seq {
                return Vec::new();
            }
            if st.ops.is_empty() {
                self.residency_removal_cap_hit.store(false, Ordering::Release);
                return Vec::new();
            }
            let ops = std::mem::take(&mut st.ops);
            let add_seq = st.add_seq;
            let op_seq = st.op_seq;
            st.removal_count = 0;
            st.removal_bytes = 0;
            self.residency_removal_cap_hit.store(false, Ordering::Release);
            (ops, add_seq, op_seq)
        };
        for op in &ops {
            match op {
                StagedResidencyOp::Add(a) => self.residency.addAllocation(&**a),
                StagedResidencyOp::Remove(a) => self.residency.removeAllocation(&**a),
            }
        }
        self.residency.commit();
        super::encstats::inc(&super::encstats::c::res_commit);
        *committed_seq = drained_add_seq;
        self.residency_committed_add_seq
            .store(drained_add_seq, Ordering::Release);
        self.residency_committed_op_seq
            .store(drained_op_seq, Ordering::Release);
        ops
    }

    /// Single non-blocking attempt to commit all staged residency ops.
    /// Returns `false` if `residency_metal` is currently held by another thread.
    fn try_commit_residency_once(&self) -> bool {
        let drained = match self.residency_metal.try_write() {
            Ok(mut committed_seq) => self.flush_staged_with_write_guard(&mut committed_seq, false),
            Err(std::sync::TryLockError::WouldBlock) => return false,
            Err(std::sync::TryLockError::Poisoned(p)) => {
                let mut committed_seq = p.into_inner();
                self.flush_staged_with_write_guard(&mut committed_seq, false)
            }
        };
        drop(drained);
        true
    }

    /// Service any capped removal batch deferred while a reader or writer held
    /// `residency_metal`. Must be called right after dropping a `residency_metal`
    /// guard; paired with the `SeqCst` store+fence in `remove_resident` so capped
    /// removals can never be stranded when the last lock holder exits.
    #[inline]
    fn drain_deferred_removal_cap(&self) {
        std::sync::atomic::fence(Ordering::SeqCst);
        while self.residency_removal_cap_hit.load(Ordering::Acquire) {
            if !self.try_commit_residency_once() {
                break;
            }
            std::sync::atomic::fence(Ordering::SeqCst);
        }
    }

    /// Non-blocking commit of all staged residency ops. Returns `false` if
    /// `residency_metal` is currently held by another thread (e.g. an in-flight
    /// `CommitWorker` `preCommit`) so callers never block or enqueue a writer
    /// behind active commit readers.
    fn try_commit_residency(&self) -> bool {
        if !self.try_commit_residency_once() {
            return false;
        }
        self.drain_deferred_removal_cap();
        true
    }

    /// Commit all pending residency additions and removals (called on explicit
    /// idle drains, reclamation barriers, and tests).
    #[inline]
    pub fn commit_residency(&self) {
        let need = self.residency_staged_op_seq.load(Ordering::Acquire);
        if self.residency_committed_op_seq.load(Ordering::Acquire) >= need {
            return;
        }
        let drained = {
            let mut committed_seq = self.residency_metal.write().unwrap();
            self.flush_staged_with_write_guard(&mut committed_seq, false)
        };
        drop(drained);
        self.drain_deferred_removal_cap();
    }

    /// True when at least one staged residency addition has not yet been committed.
    #[inline]
    pub(crate) fn has_pending_residency_add(&self) -> bool {
        self.residency_staged_add_seq.load(Ordering::Acquire)
            > self.residency_committed_add_seq.load(Ordering::Acquire)
    }

    /// True while a long-running ML commit (e.g. MetalFX `preCommit`) currently
    /// holds `residency_metal.read()`.
    #[inline]
    pub(crate) fn residency_ml_commit_active(&self) -> bool {
        self.residency_ml_active.load(Ordering::Acquire) > 0
    }

    /// Commit pending residency additions (also piggybacking any queued removals)
    /// without forcing a full residency commit when only removals are pending.
    #[inline]
    fn commit_residency_adds(&self) {
        if !self.has_pending_residency_add() {
            return;
        }
        if self.residency_ml_active.load(Ordering::Acquire) > 0 {
            let mut cnt = self.residency_ml_wait.0.lock().unwrap();
            while *cnt > 0 && self.has_pending_residency_add() {
                cnt = self.residency_ml_wait.1.wait(cnt).unwrap();
            }
            if !self.has_pending_residency_add() {
                return;
            }
        }
        let drained = {
            let mut committed_seq = self.residency_metal.write().unwrap();
            self.flush_staged_with_write_guard(&mut committed_seq, true)
        };
        drop(drained);
        self.drain_deferred_removal_cap();
    }

    /// Ensure all residency additions staged prior to this call are committed, then
    /// execute `f` while holding a shared read lock on `residency_metal` so no
    /// concurrent `addAllocation` / `removeAllocation` / `commit` can mutate
    /// `self.residency` while Metal's `MTL4CommandQueue::commit:count:` reads it.
    ///
    /// Concurrent `add_resident` / `remove_resident` calls stage into
    /// `residency_staging` without contending on `residency_metal`, so they neither
    /// stall behind `CommitWorker`'s `preCommit` nor queue writers that would block
    /// concurrent submit readers. Capturing `need` once also ensures unrelated later
    /// additions cannot starve or livelock an in-progress submit.
    ///
    /// Removal-only updates do not trigger a residency commit here: removed
    /// allocations stay strongly retained in `residency_staging` until the next
    /// add-driven commit, uncontended removal-cap drain, or explicit [`Self::commit_residency`].
    #[inline]
    pub fn with_committed_residency<R>(&self, f: impl FnOnce() -> R) -> R {
        self.with_committed_residency_mode(false, f)
    }

    /// Like [`Self::with_committed_residency`], marking the read hold as a
    /// long-running ML commit when `is_ml` is true so concurrent Copy/Compute
    /// queues with staged additions offload to their own commit worker instead of
    /// stalling the caller thread.
    #[inline]
    pub(crate) fn with_committed_residency_mode<R>(&self, is_ml: bool, f: impl FnOnce() -> R) -> R {
        struct MlGuard<'a>(&'a Device);
        impl Drop for MlGuard<'_> {
            #[inline]
            fn drop(&mut self) {
                let mut cnt = self.0.residency_ml_wait.0.lock().unwrap();
                *cnt -= 1;
                let rem = *cnt;
                self.0.residency_ml_active.store(rem, Ordering::Release);
                if rem == 0 {
                    self.0.residency_ml_wait.1.notify_all();
                }
            }
        }
        let need = self.residency_staged_add_seq.load(Ordering::Acquire);
        let out = loop {
            if self.residency_committed_add_seq.load(Ordering::Acquire) < need {
                self.commit_residency_adds();
            }
            let committed_seq = self.residency_metal.read().unwrap();
            if *committed_seq >= need {
                let _ml_guard = if is_ml {
                    let mut cnt = self.residency_ml_wait.0.lock().unwrap();
                    *cnt += 1;
                    self.residency_ml_active.store(*cnt, Ordering::Release);
                    drop(cnt);
                    Some(MlGuard(self))
                } else {
                    None
                };
                let out = f();
                // Release `residency_metal.read()` before notifying waiters so an
                // awakened `commit_residency_adds` acquires the write lock cleanly.
                drop(committed_seq);
                drop(_ml_guard);
                break out;
            }
            drop(committed_seq);
            self.commit_residency_adds();
        };
        self.drain_deferred_removal_cap();
        out
    }
}

/// Safety reserve kept below the iOS Jetsam ceiling (`PORT_IOS_JETSAM_HEADROOM_MB`, default 1536 MiB)
/// for CPU allocations, Metal shader compiler scratch, and level-load spikes.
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

/// Upper bound on DXGI `QueryVideoMemoryInfo` local budget on iOS.
///
/// If `PORT_IOS_GPU_BUDGET_CAP_MB` is set, uses that explicit cap. Otherwise scales
/// proportionally to the process's actual Jetsam ceiling (`phys_footprint + proc_avail`,
/// 45% clamped to `[1536 MiB, 4096 MiB]`) so 6 GiB devices stay near ~1.8 GiB while
/// 8+ GiB Jetsam devices (e.g. iPhone 17 Pro Max, ~8192 MiB ceiling) give D3D12 texture
/// streamers ~3.6 GiB instead of permanently reporting `CurrentUsage > Budget` and
/// triggering non-stop mip eviction/thrashing.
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

/// Pure iOS Jetsam-safe DXGI local memory budget formula (unit-tested on macOS too).
///
/// - When `proc_avail > headroom`: allows GPU usage to grow by `proc_avail - headroom`
///   up to `reported_vram`.
/// - When `proc_avail <= headroom`: pulls `budget` down below `gpu_used` by the shortfall
///   (down to a `512 MiB` floor) so D3D12 streamers observe `current_usage > budget` and
///   evict mips / transient pools proactively.
pub fn compute_ios_vram_budget(reported_vram: u64, gpu_used: u64, proc_avail: u64, headroom: u64) -> u64 {
    const MIN_BUDGET: u64 = 512 << 20;
    let raw = if proc_avail >= headroom {
        gpu_used.saturating_add(proc_avail - headroom)
    } else {
        gpu_used.saturating_sub(headroom - proc_avail)
    };
    raw.clamp(MIN_BUDGET.min(reported_vram), reported_vram)
}

/// Mach `task_vm_info` breakdown used by [`process_phys_footprint`] and [`log_memory_snapshot`].
#[derive(Clone, Copy, Default, Debug)]
struct VmSnapshot {
    phys_footprint: u64,
    internal: u64,
    compressed: u64,
    device: u64,
}

fn process_vm_snapshot() -> VmSnapshot {
    // Mach `TASK_VM_INFO` (flavor 22). Only the prefix up to `phys_footprint` is needed;
    // use a generous `u32` buffer matching `TASK_VM_INFO_COUNT` across Darwin versions.
    #[repr(C)]
    struct TaskVmInfoPrefix {
        virtual_size: u64,
        region_count: i32,
        page_size: i32,
        resident_size: u64,
        resident_size_peak: u64,
        device: u64,
        device_peak: u64,
        internal: u64,
        internal_peak: u64,
        external: u64,
        external_peak: u64,
        reusable: u64,
        reusable_peak: u64,
        purgeable_volatile_pmap: u64,
        purgeable_volatile_resident: u64,
        purgeable_volatile_virtual: u64,
        compressed: u64,
        compressed_peak: u64,
        compressed_lifetime: u64,
        phys_footprint: u64,
        _rest: [u64; 32],
    }
    const TASK_VM_INFO: i32 = 22;
    unsafe extern "C" {
        fn mach_task_self() -> u32;
        fn task_info(target_task: u32, flavor: i32, task_info_out: *mut u32, task_info_out_cnt: *mut u32) -> i32;
    }
    unsafe {
        let mut info: TaskVmInfoPrefix = std::mem::zeroed();
        let mut count = (std::mem::size_of::<TaskVmInfoPrefix>() / std::mem::size_of::<u32>()) as u32;
        let rc = task_info(mach_task_self(), TASK_VM_INFO, &mut info as *mut _ as *mut u32, &mut count);
        if rc == 0 {
            VmSnapshot {
                phys_footprint: info.phys_footprint,
                internal: info.internal,
                compressed: info.compressed,
                device: info.device,
            }
        } else {
            VmSnapshot::default()
        }
    }
}

/// Current process physical memory footprint in bytes (`task_vm_info.phys_footprint`),
/// the exact accounting metric iOS Jetsam enforces.
pub fn process_phys_footprint() -> u64 {
    process_vm_snapshot().phys_footprint
}

/// Remaining bytes before iOS Jetsam terminates this process (`os_proc_available_memory()`).
/// Returns `None` on macOS (no hard per-app Jetsam limit).
pub fn available_headroom_bytes() -> Option<u64> {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn os_proc_available_memory() -> usize;
        }
        Some(unsafe { os_proc_available_memory() } as u64)
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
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

/// Current Darwin thermal state via `NSProcessInfo.processInfo.thermalState`:
/// `0` = Nominal, `1` = Fair, `2` = Serious, `3` = Critical (`-1` if unavailable).
pub fn thermal_state() -> i32 {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    objc2::rc::autoreleasepool(|_| unsafe {
        let info: *mut AnyObject = msg_send![class!(NSProcessInfo), processInfo];
        if info.is_null() {
            return -1;
        }
        let state: isize = msg_send![info, thermalState];
        state as i32
    })
}

/// Physical RAM in bytes.
pub fn physical_memory() -> u64 {
    let mut v: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    unsafe extern "C" {
        fn sysctlbyname(name: *const u8, oldp: *mut std::ffi::c_void, oldlenp: *mut usize, newp: *const std::ffi::c_void, newlen: usize) -> i32;
    }
    unsafe { sysctlbyname(b"hw.memsize\0".as_ptr(), &mut v as *mut u64 as *mut _, &mut len, std::ptr::null(), 0) };
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ios_vram_budget_tracks_jetsam_headroom() {
        let reported = MIN_REPORTED_VRAM; // 5504 MiB
        let headroom = 1024 << 20; // 1 GiB
        // Plenty of headroom (3 GiB avail, 1 GiB used) -> budget = 1 + 2 = 3 GiB
        assert_eq!(compute_ios_vram_budget(reported, 1024 << 20, 3072 << 20, headroom), 3072 << 20);
        // Very high headroom never exceeds reported VRAM
        assert_eq!(compute_ios_vram_budget(reported, 2048 << 20, 8192 << 20, headroom), reported);
        // Inside pressure band (512 MiB avail < 1024 MiB headroom, 2048 MiB used) -> budget drops to 1536 MiB (< gpu_used!)
        let pressured = compute_ios_vram_budget(reported, 2048 << 20, 512 << 20, headroom);
        assert_eq!(pressured, 1536 << 20);
        assert!(pressured < (2048 << 20));
        // Extreme pressure floors at 512 MiB (never zero)
        assert_eq!(compute_ios_vram_budget(reported, 600 << 20, 10 << 20, headroom), 512 << 20);
    }

    #[test]
    fn ios_gpu_budget_cap_scales_with_jetsam_ceiling() {
        // 4 GiB Jetsam ceiling -> 45% = ~1843 MiB (safe for 6 GiB iPhones)
        let cap_4g = compute_ios_gpu_budget_cap(2048 << 20, 2048 << 20);
        assert!(cap_4g >= (1800 << 20) && cap_4g <= (1900 << 20), "cap_4g={}", cap_4g >> 20);
        // 8 GiB Jetsam ceiling (iPhone 17 Pro Max: 5739 MiB phys + 2453 MiB avail) -> ~3686 MiB
        // so 2686 MiB GPU usage has real headroom instead of permanent panic-eviction at 1536 MiB!
        let cap_8g = compute_ios_gpu_budget_cap(5739 << 20, 2453 << 20);
        assert!(cap_8g >= (3600 << 20) && cap_8g <= (3800 << 20), "cap_8g={}", cap_8g >> 20);
        let budget_8g = compute_ios_vram_budget(cap_8g, 2686 << 20, 2453 << 20, 1536 << 20);
        assert!(budget_8g > (3500 << 20), "expected healthy headroom above 2686 MiB, got {} MiB", budget_8g >> 20);
        // Under real Jetsam pressure (avail < 1536 MiB), still pulls budget below gpu_used!
        let pressured_8g = compute_ios_vram_budget(cap_8g, 2686 << 20, 1024 << 20, 1536 << 20);
        assert!(pressured_8g < (2686 << 20), "pressured_8g={} MiB", pressured_8g >> 20);
        // Huge 16 GiB device caps cleanly at 4096 MiB
        assert_eq!(compute_ios_gpu_budget_cap(4096 << 20, 12288 << 20), 4096 << 20);
        // Tiny device floors at 1536 MiB
        assert_eq!(compute_ios_gpu_budget_cap(1024 << 20, 1024 << 20), 1536 << 20);
    }

    #[test]
    fn process_phys_footprint_nonzero_on_darwin() {
        let fp = process_phys_footprint();
        assert!(fp > 0, "expected non-zero Mach task_vm_info.phys_footprint, got {fp}");
    }

    #[test]
    fn thermal_state_in_valid_range() {
        let st = thermal_state();
        assert!((0..=3).contains(&st), "expected NSProcessInfoThermalState in 0..=3, got {st}");
    }

    #[test]
    fn residency_pending_removals_stay_retained_until_commit_and_flush_at_cap() {
        let Some(dev) = device() else {
            return;
        };
        dev.commit_residency();

        // Removing an allocation buffers a retain until commit_residency() runs.
        let b = dev
            .dev
            .newBufferWithLength_options(4096, MTLResourceOptions::StorageModeShared)
            .unwrap();
        let alloc = ProtocolObject::from_ref(&*b);
        dev.add_resident(alloc);
        dev.commit_residency();
        assert!(dev.residency.containsAllocation(alloc));
        dev.remove_resident(alloc);
        drop(b);
        {
            let st = dev.residency_staging.lock().unwrap();
            let committed_seq = dev.residency_committed_add_seq.load(Ordering::Acquire);
            assert_eq!(st.add_seq, committed_seq, "removal alone must not advance add_seq");
            assert!(
                dev.residency_staged_op_seq.load(Ordering::Acquire)
                    > dev.residency_committed_op_seq.load(Ordering::Acquire)
            );
            assert_eq!(st.removal_count, 1);
            assert!(st.removal_bytes >= 4096);
        }
        // `with_committed_residency` must skip committing on removal-only updates while
        // keeping the removed allocation retained until an explicit commit or cap.
        let commits_before = super::super::encstats::c::res_commit.load(Ordering::Relaxed);
        dev.with_committed_residency(|| {
            let st = dev.residency_staging.lock().unwrap();
            assert_eq!(st.removal_count, 1);
        });
        assert_eq!(
            super::super::encstats::c::res_commit.load(Ordering::Relaxed),
            commits_before,
            "with_committed_residency must not commit for removal-only residency updates"
        );
        dev.commit_residency();
        {
            let st = dev.residency_staging.lock().unwrap();
            assert_eq!(st.add_seq, dev.residency_committed_add_seq.load(Ordering::Acquire));
            assert_eq!(st.op_seq, dev.residency_committed_op_seq.load(Ordering::Acquire));
            assert_eq!(st.removal_count, 0);
            assert_eq!(st.removal_bytes, 0);
            assert!(st.ops.is_empty());
        }

        // Removing PENDING_REMOVAL_MAX_COUNT allocations eagerly commits and drains so
        // bulk drops cannot pin GPU memory indefinitely without a queue submit.
        for _ in 0..PENDING_REMOVAL_MAX_COUNT {
            let tmp = dev
                .dev
                .newBufferWithLength_options(4096, MTLResourceOptions::StorageModeShared)
                .unwrap();
            let a = ProtocolObject::from_ref(&*tmp);
            dev.add_resident(a);
            dev.remove_resident(a);
        }
        {
            let st = dev.residency_staging.lock().unwrap();
            assert_eq!(st.add_seq, dev.residency_committed_add_seq.load(Ordering::Acquire));
            assert_eq!(st.op_seq, dev.residency_committed_op_seq.load(Ordering::Acquire));
            assert_eq!(st.removal_count, 0);
            assert_eq!(st.removal_bytes, 0);
            assert!(st.ops.is_empty());
        }
    }

    #[test]
    fn residency_staging_never_blocks_behind_inflight_commit_or_convoys_readers() {
        use std::sync::{Arc, Barrier};
        use std::time::{Duration, Instant};

        let Some(dev) = device() else {
            return;
        };
        dev.commit_residency();

        let in_commit = Arc::new(Barrier::new(2));
        let release_commit = Arc::new(Barrier::new(2));
        let in_commit_bg = in_commit.clone();
        let release_commit_bg = release_commit.clone();

        // Thread 1 holds `with_committed_residency` open (modeling CommitWorker's
        // 2-3 ms ANE/MPSGraph `preCommit`).
        let commit_worker = std::thread::spawn(move || {
            dev.with_committed_residency(|| {
                in_commit_bg.wait();
                release_commit_bg.wait();
            });
        });

        in_commit.wait();

        // 1. Concurrent `with_committed_residency` with no new adds proceeds immediately.
        let t0 = Instant::now();
        let ran = dev.with_committed_residency(|| 42u32);
        assert_eq!(ran, 42);
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "concurrent reader must not block behind in-flight commit"
        );

        // 2. Concurrent `add_resident` and `remove_resident` (even exceeding the removal
        //    cap!) must complete immediately without waiting for `commit_worker` and
        //    without enqueuing a writer that would convoy readers.
        let t1 = Instant::now();
        let kept = dev
            .dev
            .newBufferWithLength_options(4096, MTLResourceOptions::StorageModeShared)
            .unwrap();
        let kept_alloc = ProtocolObject::from_ref(&*kept);
        dev.add_resident(kept_alloc);
        for _ in 0..PENDING_REMOVAL_MAX_COUNT {
            let tmp = dev
                .dev
                .newBufferWithLength_options(4096, MTLResourceOptions::StorageModeShared)
                .unwrap();
            let a = ProtocolObject::from_ref(&*tmp);
            dev.add_resident(a);
            dev.remove_resident(a);
        }
        assert!(
            t1.elapsed() < Duration::from_millis(200),
            "add_resident/remove_resident must never stall behind in-flight preCommit"
        );
        assert!(
            dev.residency_removal_cap_hit.load(Ordering::Acquire),
            "removal cap hit while commit is in flight must flag deferred drain"
        );

        // 3. Releasing `commit_worker` automatically triggers the deferred cap drain.
        release_commit.wait();
        commit_worker.join().unwrap();

        {
            let st = dev.residency_staging.lock().unwrap();
            assert!(st.ops.is_empty(), "deferred cap drain should flush on commit exit");
            assert_eq!(st.removal_count, 0);
            assert!(!dev.residency_removal_cap_hit.load(Ordering::Acquire));
        }
        assert!(
            dev.residency.containsAllocation(kept_alloc),
            "staged add must be committed in MTLResidencySet"
        );

        // Clean up `kept`.
        dev.remove_resident(kept_alloc);
        dev.commit_residency();
        assert!(!dev.residency.containsAllocation(kept_alloc));
    }

    #[test]
    fn residency_fifo_order_preserves_remove_then_readd_and_add_then_remove() {
        let Some(dev) = device() else {
            return;
        };
        dev.commit_residency();

        let b1 = dev
            .dev
            .newBufferWithLength_options(4096, MTLResourceOptions::StorageModeShared)
            .unwrap();
        let a1 = ProtocolObject::from_ref(&*b1);
        dev.add_resident(a1);
        dev.commit_residency();
        assert!(dev.residency.containsAllocation(a1));

        // Remove then re-add in the same uncommitted batch must leave `a1` resident.
        dev.remove_resident(a1);
        dev.add_resident(a1);
        dev.with_committed_residency(|| {
            assert!(
                dev.residency.containsAllocation(a1),
                "remove followed by add in one batch must leave allocation resident"
            );
        });

        // Add then remove in the same uncommitted batch must leave `b2` non-resident.
        let b2 = dev
            .dev
            .newBufferWithLength_options(4096, MTLResourceOptions::StorageModeShared)
            .unwrap();
        let a2 = ProtocolObject::from_ref(&*b2);
        dev.add_resident(a2);
        dev.remove_resident(a2);
        dev.commit_residency();
        assert!(!dev.residency.containsAllocation(a2));

        // Clean up `a1`.
        dev.remove_resident(a1);
        dev.commit_residency();
        assert!(!dev.residency.containsAllocation(a1));
    }

    #[test]
    fn residency_writer_exit_drains_concurrent_capped_removals() {
        use std::time::{Duration, Instant};

        let Some(dev) = device() else {
            return;
        };
        dev.commit_residency();

        // Model an active residency writer (e.g. inside `MTLResidencySet::commit()`)
        // holding `residency_metal.write()` while a background reaper reaches the
        // removal cap.
        let writer = dev.residency_metal.write().unwrap();
        let t0 = Instant::now();
        for _ in 0..PENDING_REMOVAL_MAX_COUNT {
            let tmp = dev
                .dev
                .newBufferWithLength_options(4096, MTLResourceOptions::StorageModeShared)
                .unwrap();
            let a = ProtocolObject::from_ref(&*tmp);
            dev.add_resident(a);
            dev.remove_resident(a);
        }
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "reaper reaching removal cap must not block on an active residency writer"
        );
        assert!(
            dev.residency_removal_cap_hit.load(Ordering::Acquire),
            "capped removals staged during an active writer must set deferred drain flag"
        );
        // Exiting the writer invokes `drain_deferred_removal_cap()` (as `commit_residency`,
        // `commit_residency_adds`, and `try_commit_residency` all do on exit).
        drop(writer);
        dev.drain_deferred_removal_cap();

        let st = dev.residency_staging.lock().unwrap();
        assert!(st.ops.is_empty(), "writer exit must drain deferred capped removals");
        assert_eq!(st.removal_count, 0);
        assert_eq!(st.removal_bytes, 0);
        assert!(!dev.residency_removal_cap_hit.load(Ordering::Acquire));
        assert_eq!(st.op_seq, dev.residency_committed_op_seq.load(Ordering::Acquire));
    }

    #[test]
    fn apple_gpu_family_and_rog_capabilities() {
        let Some(dev) = device() else {
            return;
        };
        assert!(dev.metal4);
        assert!(
            dev.apple_gpu_family >= 7,
            "expected Apple Silicon GPU family >= 7 (M1+), got Apple{}",
            dev.apple_gpu_family
        );
        assert_eq!(dev.apple10, dev.apple_gpu_family >= 10);
        assert_eq!(dev.supports_raster_order_groups(), dev.dev.areRasterOrderGroupsSupported());
        assert!(dev.supports_raster_order_groups(), "Apple Silicon Metal 4 GPUs support ROGs");
        assert_ne!(dev.pci_device_id(), 0, "PCI device ID must be non-zero");
    }

    #[test]
    fn residency_ml_guard_defers_add_commit_without_blocking_concurrent_readers() {
        let Some(dev) = device() else {
            return;
        };
        dev.commit_residency();
        let buf = dev
            .dev
            .newBufferWithLength_options(256, MTLResourceOptions::StorageModeShared)
            .expect("buffer");
        let alloc = ProtocolObject::from_ref(&*buf);

        let entered = std::sync::Arc::new((Mutex::new(false), Condvar::new()));
        let release = std::sync::Arc::new((Mutex::new(false), Condvar::new()));
        let e1 = std::sync::Arc::clone(&entered);
        let r1 = std::sync::Arc::clone(&release);

        let ml_thread = std::thread::spawn(move || {
            let d = device().unwrap();
            d.with_committed_residency_mode(true, || {
                {
                    let mut g = e1.0.lock().unwrap();
                    *g = true;
                    e1.1.notify_all();
                }
                let mut g = r1.0.lock().unwrap();
                while !*g {
                    g = r1.1.wait(g).unwrap();
                }
            });
        });

        {
            let mut g = entered.0.lock().unwrap();
            while !*g {
                g = entered.1.wait(g).unwrap();
            }
        }
        assert!(dev.residency_ml_commit_active());
        dev.add_resident(alloc);
        assert!(dev.has_pending_residency_add());

        let adder_done = std::sync::Arc::new(AtomicBool::new(false));
        let ad = std::sync::Arc::clone(&adder_done);
        let adder_thread = std::thread::spawn(move || {
            device().unwrap().commit_residency_adds();
            ad.store(true, Ordering::Release);
        });

        // Wait briefly for `adder_thread` to enter `commit_residency_adds()` and park
        // on `residency_ml_wait` instead of queuing a writer on `residency_metal`.
        std::thread::sleep(std::time::Duration::from_millis(10));
        assert!(!adder_done.load(Ordering::Acquire));
        assert!(
            dev.residency_metal.try_read().is_ok(),
            "deferred add commit must not queue a writer-preferring lock on residency_metal"
        );

        {
            let mut g = release.0.lock().unwrap();
            *g = true;
            release.1.notify_all();
        }
        ml_thread.join().unwrap();
        adder_thread.join().unwrap();
        assert!(!dev.residency_ml_commit_active());
        assert!(!dev.has_pending_residency_add());
        dev.remove_resident(alloc);
        dev.commit_residency();
    }
}
