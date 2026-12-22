//! Shared Metal 4 device singleton, batched device-wide `MTLResidencySet`,
//! synchronous single-command-buffer submission helper, and Darwin memory/thermal
//! helpers used across all graphics API backends (`d3d12-metal`, `vulkan-metal`,
//! `opengl-metal`, `sm13-metal`).

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::Message;
use objc2_metal::*;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};

pub type MtlDevice = ProtocolObject<dyn MTLDevice>;

/// Floor of the reported VRAM budget (~5.375 GiB, satisfying desktop startup gates).
pub const MIN_REPORTED_VRAM: u64 = 0x1_5800_0000;
/// Ceiling of the reported VRAM budget (48 GiB; avoids overflowing 32-bit-ish pool
/// math on large unified-memory Macs).
pub const MAX_REPORTED_VRAM: u64 = 48 << 30;

/// Maximum allocations or bytes buffered in staged removals before
/// `remove_resident` eagerly commits `Device::residency` (when uncontended) so
/// bulk drops and memory-pressure evictions release GPU memory promptly without
/// waiting for a submit.
const PENDING_REMOVAL_MAX_COUNT: usize = 64;
const PENDING_REMOVAL_MAX_BYTES: usize = 32 << 20;

static RES_ADD_COUNT: AtomicU64 = AtomicU64::new(0);
static RES_REMOVE_COUNT: AtomicU64 = AtomicU64::new(0);
static RES_COMMIT_COUNT: AtomicU64 = AtomicU64::new(0);

/// Optional telemetry callbacks invoked on residency additions, removals, and commits
/// (used by `d3d12-metal` to mirror counts into `encstats`).
#[derive(Clone, Copy)]
pub struct ResidencyHooks {
    pub on_add: fn(),
    pub on_remove: fn(),
    pub on_commit: fn(),
}

static RESIDENCY_HOOKS: OnceLock<ResidencyHooks> = OnceLock::new();

pub fn register_residency_hooks(hooks: ResidencyHooks) {
    let _ = RESIDENCY_HOOKS.set(hooks);
}

/// Process-wide `(adds, removes, commits)` counters for the shared residency set.
#[inline]
pub fn residency_counts() -> (u64, u64, u64) {
    (
        RES_ADD_COUNT.load(Ordering::Relaxed),
        RES_REMOVE_COUNT.load(Ordering::Relaxed),
        RES_COMMIT_COUNT.load(Ordering::Relaxed),
    )
}

enum StagedResidencyOp {
    Add(Retained<ProtocolObject<dyn MTLAllocation>>),
    Remove(Retained<ProtocolObject<dyn MTLAllocation>>),
}

#[derive(Default)]
struct StagedResidency {
    /// Ordered residency mutations staged by `add_resident` / `remove_resident`
    /// without calling Metal or blocking behind in-flight command-queue commits.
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
        if matched != 0 {
            matched
        } else {
            fallback
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn detect_gpu_core_count(_registry_id: u64) -> u32 {
    0
}

/// Per-Apple-Silicon-GPU-generation tuning profile shared across Metal 4 backends.
///
/// Families:
/// - `7` (M1 / A14), `8` (M2 / A15–A16): static register file partitioning, `1024`
///   mesh-grid ceiling, software ray tracing.
/// - `9` (M3 / M4 / A17 Pro / A18): Dynamic Caching, hardware ray tracing,
///   `1_048_575` (`65_535` per dim) mesh-grid ceiling.
/// - `10` (M5 / A19 Pro), `11+` (M6 / A20+): Dynamic Caching, hardware ray tracing,
///   sampler min/max reduction, and read-only RGB32 texture buffers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppleGpuProfile {
    pub family: u32,
    pub gpu_core_count: u32,
    pub simd_width: u32,
    pub dynamic_caching: bool,
    pub hardware_ray_tracing: bool,
    pub sampler_minmax: bool,
    pub rgb32_texture_buffers: bool,
    pub max_mesh_grid_total: u32,
    pub max_mesh_grid_dim: u32,
    pub preferred_task_workgroup_size: u32,
    pub preferred_mesh_workgroup_size: u32,
    pub util_tg_1d: u32,
    pub geom_expand_tg: u32,
    pub ray_tile_2d: [u32; 2],
    pub max_ray_recursion_depth: u32,
    pub tess_inline_scratch_budget: usize,
}

impl AppleGpuProfile {
    pub fn for_family(
        family: u32,
        gpu_core_count: u32,
        recommended_working_set: u64,
        is_ios: bool,
    ) -> Self {
        let dynamic_caching = family >= 9;
        let hardware_ray_tracing = family >= 9;
        let sampler_minmax = family >= 10;
        let rgb32_texture_buffers = family >= 10;
        let (max_mesh_grid_total, max_mesh_grid_dim) = if family >= 9 {
            (1_048_575, 65_535)
        } else {
            (1024, 1024)
        };
        let preferred_wg = if family >= 10 {
            128
        } else if family >= 9 {
            64
        } else {
            32
        };
        let util_tg_1d = if family >= 9 { 256 } else { 128 };
        let geom_expand_tg = if family >= 10 {
            256
        } else if family >= 9 {
            128
        } else {
            64
        };
        let ray_tile_2d = if family >= 10 {
            [16, 8]
        } else if family >= 9 {
            [8, 8]
        } else {
            [8, 4]
        };
        let max_ray_recursion_depth = if family >= 9 { 8 } else { 3 };
        let base_budget: usize = match (family >= 10, family >= 9, is_ios) {
            (true, _, false) => 32 << 20,
            (true, _, true) => 8 << 20,
            (false, true, false) => 16 << 20,
            _ => 4 << 20,
        };
        let ws_cap = if recommended_working_set > 0 {
            ((recommended_working_set / 64) as usize).max(1 << 20)
        } else {
            base_budget
        };
        Self {
            family,
            gpu_core_count,
            simd_width: 32,
            dynamic_caching,
            hardware_ray_tracing,
            sampler_minmax,
            rgb32_texture_buffers,
            max_mesh_grid_total,
            max_mesh_grid_dim,
            preferred_task_workgroup_size: preferred_wg,
            preferred_mesh_workgroup_size: preferred_wg,
            util_tg_1d,
            geom_expand_tg,
            ray_tile_2d,
            max_ray_recursion_depth,
            tess_inline_scratch_budget: base_budget.min(ws_cap),
        }
    }

    /// SIMD-aligned (`% 32 == 0` when `pso_max_tg >= 32`) 1D threadgroup width for
    /// bounded `dispatchThreadgroups` utility kernels.
    #[inline]
    pub fn util_tg_for(&self, threads: u32, pso_max_tg: usize) -> usize {
        let cap = (self.util_tg_1d as usize).min(pso_max_tg.max(1));
        if cap < 32 {
            return (threads as usize).clamp(1, cap);
        }
        let aligned_cap = cap & !31;
        let n = (threads as usize).max(1);
        if n <= 32 {
            32
        } else {
            n.next_multiple_of(32).min(aligned_cap).max(32)
        }
    }

    /// Threadgroup width for non-uniform `dispatchThreads` geometry expansion.
    #[inline]
    pub fn geom_expand_tg_for(&self, threads: u32, pso_max_tg: usize) -> usize {
        let cap = (self.geom_expand_tg as usize).min(pso_max_tg.max(1));
        let aligned_cap = if cap >= 32 { cap & !31 } else { cap };
        (threads as usize).clamp(1, aligned_cap.max(1))
    }

    /// Coherent 2D threadgroup tile for `dispatchThreads` ray tracing grids.
    #[inline]
    pub fn ray_tile_for(&self, dims: (u32, u32, u32), pso_max_tg: usize) -> (u32, u32, u32) {
        let gx = dims.0.max(1);
        let gy = dims.1.max(1);
        let gz = dims.2.max(1);
        let max_t = (pso_max_tg.max(1)).min(u32::MAX as usize) as u32;
        if gy == 1 && gz == 1 {
            let budget = (self.ray_tile_2d[0] * self.ray_tile_2d[1]).min(max_t).max(1);
            let tx = gx.min(budget);
            return (tx, 1, 1);
        }
        let mut tx = self.ray_tile_2d[0].max(1);
        let mut ty = self.ray_tile_2d[1].max(1);
        while tx.saturating_mul(ty) > max_t && (tx > 1 || ty > 1) {
            if tx >= ty && tx > 1 {
                tx = (tx / 2).max(1);
            } else {
                ty = (ty / 2).max(1);
            }
        }
        while ty > gy && ty > 1 {
            let ny = (ty / 2).max(1);
            if tx < gx && tx.saturating_mul(2).saturating_mul(ny) <= max_t {
                tx *= 2;
            }
            ty = ny;
        }
        (tx.min(gx).max(1), ty.min(gy).max(1), 1)
    }
}

struct SyncRunner {
    queue: Retained<ProtocolObject<dyn MTL4CommandQueue>>,
    alloc: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
    cb: Retained<ProtocolObject<dyn MTL4CommandBuffer>>,
}
unsafe impl Send for SyncRunner {}

/// Thread-safe shared Metal 4 device (`MTLDevice` is documented as thread-safe).
pub struct Device {
    pub dev: Retained<MtlDevice>,
    pub name: String,
    pub registry_id: u64,
    pub unified_memory: bool,
    pub recommended_working_set: u64,
    pub metal4: bool,
    /// Highest recognized Apple GPU family (`7` = M1/A14, `8` = M2/A15–A16,
    /// `9` = M3/M4/A17–A18, `10` = M5/A19, `11` = M6/A20+).
    pub apple_gpu_family: u32,
    /// True on Apple GPU Family 10+ (e.g. M5 / A19 / M6 / A20 Pro+), required for per-core
    /// GPU Neural Accelerators (NAX) and macOS 27 `Apple10`+ graphics features.
    pub apple10: bool,
    /// True on Apple GPU Family 11+ (e.g. M6 / A20 Pro+), which adds native double-rate
    /// plain FP8 throughput on the per-core GPU Neural Accelerators.
    pub apple11: bool,
    /// True when the GPU supports hardware fragment Raster Order Groups.
    pub raster_order_groups: bool,
    /// True when the GPU supports fixed-function color blending on 32-bit float
    /// attachments (`MTLGPUFamily::Mac2`); false on iOS Apple7–9 devices.
    pub float32_blend: bool,
    /// True when Apple Metal GPU Shader Validation (`MTL_SHADER_VALIDATION` /
    /// `MTLGPUDebugDevice`) is active for this process.
    pub shader_validation: bool,
    /// Physical GPU core count (`0` when unavailable, e.g. iOS sandbox).
    pub gpu_core_count: u32,
    /// Per-generation tuning parameters derived from `apple_gpu_family` and memory.
    pub profile: AppleGpuProfile,
    /// Device-wide residency set shared across all backends (Metal 4 has no
    /// implicit residency). Commit is batched: see [`Device::commit_residency`].
    pub residency: Retained<ProtocolObject<dyn MTLResidencySet>>,
    /// Lock ordering: always acquire `residency_metal` before `residency_staging`.
    residency_staging: Mutex<StagedResidency>,
    residency_metal: RwLock<u64>,
    residency_staged_add_seq: AtomicU64,
    residency_committed_add_seq: AtomicU64,
    residency_staged_op_seq: AtomicU64,
    residency_committed_op_seq: AtomicU64,
    residency_removal_cap_hit: AtomicBool,
    residency_ml_active: AtomicUsize,
    residency_ml_wait: (Mutex<usize>, Condvar),
    sync_runner: Mutex<Option<SyncRunner>>,
}
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

/// True when Apple Metal Shader Validation (`MTL_SHADER_VALIDATION` or an active
/// `MTLGPUDebug*` device wrapper) is enabled. Cached once on first query.
#[inline]
pub fn shader_validation_enabled() -> bool {
    device().is_some_and(|d| d.shader_validation)
}

#[link(name = "Metal", kind = "framework")]
extern "C" {}
#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}

/// The system default Metal 4 device, or `None` (no GPU / no Metal 4).
pub fn device() -> Option<&'static Device> {
    static D: OnceLock<Option<Device>> = OnceLock::new();
    D.get_or_init(|| {
        objc2::rc::autoreleasepool(|_| {
            crate::gpucapture::pre_device_init();
            let dev = MTLCreateSystemDefaultDevice()?;
            let metal4 = dev.supportsFamily(MTLGPUFamily::Metal4);
            let apple_gpu_family = detect_apple_gpu_family(&dev);
            let apple10 = apple_gpu_family >= 10;
            let apple11 = apple_gpu_family >= 11;
            let raster_order_groups = dev.areRasterOrderGroupsSupported();
            #[allow(deprecated)]
            let float32_blend = dev.supportsFamily(MTLGPUFamily::Mac2);
            if !metal4 {
                log::error!(
                    target: "metal",
                    "{}: Metal 4 not supported; no GPU backend available",
                    dev.name()
                );
                return None;
            }
            let rsd = MTLResidencySetDescriptor::new();
            unsafe { rsd.setInitialCapacity(1024) };
            rsd.setLabel(Some(&objc2_foundation::NSString::from_str(
                "port metal4 device residency",
            )));
            let residency = match dev.newResidencySetWithDescriptor_error(&rsd) {
                Ok(r) => r,
                Err(e) => {
                    log::error!(target: "metal", "newResidencySet failed: {e}");
                    return None;
                }
            };
            let shader_validation = dxil_metal::pso_cache::shader_validation_requested(&dev);
            let name = dev.name().to_string();
            let registry_id = dev.registryID();
            let recommended_working_set = dev.recommendedMaxWorkingSetSize();
            let gpu_core_count = detect_gpu_core_count(registry_id);
            let profile = AppleGpuProfile::for_family(
                apple_gpu_family,
                gpu_core_count,
                recommended_working_set,
                cfg!(target_os = "ios"),
            );
            Some(Device {
                name,
                registry_id,
                unified_memory: dev.hasUnifiedMemory(),
                recommended_working_set,
                metal4,
                apple_gpu_family,
                apple10,
                apple11,
                raster_order_groups,
                float32_blend,
                shader_validation,
                gpu_core_count,
                profile,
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
                sync_runner: Mutex::new(None),
                dev,
            })
        })
    })
    .as_ref()
}

impl Device {
    /// True when the GPU includes per-core Neural Accelerators (NAX: `Apple10`+,
    /// i.e. M5 / A19 / M6 / A20 Pro and later) on Metal 4, reached via
    /// `mpp::tensor_ops::matmul2d` rather than legacy `simdgroup_multiply_accumulate`.
    #[inline]
    pub fn has_neural_accelerators(&self) -> bool {
        self.apple10 && self.metal4
    }

    /// True on `Apple11`+ (M6 / A20 Pro and later) where the GPU Neural Accelerators
    /// provide native double-rate plain FP8 throughput over FP16.
    #[inline]
    pub fn has_native_fp8_nax(&self) -> bool {
        self.apple11 && self.metal4
    }

    /// Reported dedicated VRAM / device-local heap budget in bytes: honors
    /// `PORT_VRAM_MB` / `AW2_VRAM_MB` if set; clamps to `MIN_REPORTED_VRAM` on iOS
    /// and `[MIN_REPORTED_VRAM, MAX_REPORTED_VRAM]` on macOS.
    pub fn reported_vram(&self) -> u64 {
        static OVERRIDE_MB: OnceLock<Option<u64>> = OnceLock::new();
        if let Some(mb) = *OVERRIDE_MB.get_or_init(|| {
            std::env::var("PORT_VRAM_MB")
                .or_else(|_| std::env::var("AW2_VRAM_MB"))
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
        })
        {
            return mb << 20;
        }
        if cfg!(target_os = "ios") {
            return MIN_REPORTED_VRAM;
        }
        self.recommended_working_set
            .clamp(MIN_REPORTED_VRAM, MAX_REPORTED_VRAM)
    }

    #[inline]
    pub fn supports_sample_count(&self, samples: u32) -> bool {
        self.dev.supportsTextureSampleCount(samples as usize)
    }

    #[inline]
    pub fn supports_programmable_sample_positions(&self) -> bool {
        self.dev.areProgrammableSamplePositionsSupported()
    }

    #[inline]
    pub fn supports_raster_order_groups(&self) -> bool {
        self.raster_order_groups
    }

    pub fn add_resident(&self, a: &ProtocolObject<dyn MTLAllocation>) {
        let retained = a.retain();
        {
            let mut st = self.residency_staging.lock().unwrap();
            st.ops.push(StagedResidencyOp::Add(retained));
            st.add_seq += 1;
            st.op_seq += 1;
            self.residency_staged_add_seq
                .store(st.add_seq, Ordering::Release);
            self.residency_staged_op_seq
                .store(st.op_seq, Ordering::Release);
        }
        RES_ADD_COUNT.fetch_add(1, Ordering::Relaxed);
        if let Some(h) = RESIDENCY_HOOKS.get() {
            (h.on_add)();
        }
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
            self.residency_staged_op_seq
                .store(st.op_seq, Ordering::Release);
            st.removal_count >= PENDING_REMOVAL_MAX_COUNT
                || st.removal_bytes >= PENDING_REMOVAL_MAX_BYTES
        };
        RES_REMOVE_COUNT.fetch_add(1, Ordering::Relaxed);
        if let Some(h) = RESIDENCY_HOOKS.get() {
            (h.on_remove)();
        }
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
                self.residency_removal_cap_hit
                    .store(false, Ordering::Release);
                return Vec::new();
            }
            let ops = std::mem::take(&mut st.ops);
            let add_seq = st.add_seq;
            let op_seq = st.op_seq;
            st.removal_count = 0;
            st.removal_bytes = 0;
            self.residency_removal_cap_hit
                .store(false, Ordering::Release);
            (ops, add_seq, op_seq)
        };
        let mut i = 0;
        let mut batch: [std::mem::MaybeUninit<NonNull<ProtocolObject<dyn MTLAllocation>>>; 64] =
            [std::mem::MaybeUninit::uninit(); 64];
        while i < ops.len() {
            let is_add = matches!(ops[i], StagedResidencyOp::Add(_));
            let mut n = 0;
            while i + n < ops.len() && n < batch.len() {
                match (&ops[i + n], is_add) {
                    (StagedResidencyOp::Add(a), true) | (StagedResidencyOp::Remove(a), false) => {
                        batch[n].write(NonNull::from(&**a));
                        n += 1;
                    }
                    _ => break,
                }
            }
            if n == 1 {
                let ptr = unsafe { batch[0].assume_init().as_ref() };
                if is_add {
                    self.residency.addAllocation(ptr);
                } else {
                    self.residency.removeAllocation(ptr);
                }
            } else if let Some(first) =
                NonNull::new(batch.as_ptr() as *mut NonNull<ProtocolObject<dyn MTLAllocation>>)
            {
                unsafe {
                    if is_add {
                        self.residency.addAllocations_count(first, n);
                    } else {
                        self.residency.removeAllocations_count(first, n);
                    }
                }
            }
            i += n;
        }
        self.residency.commit();
        RES_COMMIT_COUNT.fetch_add(1, Ordering::Relaxed);
        if let Some(h) = RESIDENCY_HOOKS.get() {
            (h.on_commit)();
        }
        *committed_seq = drained_add_seq;
        self.residency_committed_add_seq
            .store(drained_add_seq, Ordering::Release);
        self.residency_committed_op_seq
            .store(drained_op_seq, Ordering::Release);
        ops
    }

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

    fn try_commit_residency(&self) -> bool {
        if !self.try_commit_residency_once() {
            return false;
        }
        self.drain_deferred_removal_cap();
        true
    }

    /// Commit all pending residency additions and removals.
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
    pub fn has_pending_residency_add(&self) -> bool {
        self.residency_staged_add_seq.load(Ordering::Acquire)
            > self.residency_committed_add_seq.load(Ordering::Acquire)
    }

    /// True while a long-running ML commit currently holds `residency_metal.read()`.
    #[inline]
    pub fn residency_ml_commit_active(&self) -> bool {
        self.residency_ml_active.load(Ordering::Acquire) > 0
    }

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
    /// execute `f` while holding a shared read lock on `residency_metal`.
    #[inline]
    pub fn with_committed_residency<R>(&self, f: impl FnOnce() -> R) -> R {
        self.with_committed_residency_mode(false, f)
    }

    /// Like [`Self::with_committed_residency`], marking the read hold as a
    /// long-running ML commit when `is_ml` is true.
    #[inline]
    pub fn with_committed_residency_mode<R>(&self, is_ml: bool, f: impl FnOnce() -> R) -> R {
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

    fn run_sync_inner(
        &self,
        residency: Option<&ProtocolObject<dyn MTLResidencySet>>,
        label: &str,
        encode: impl FnOnce(&ProtocolObject<dyn MTL4CommandBuffer>) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some(r) = residency {
            r.commit();
        }
        let mut guard = self.sync_runner.lock().unwrap();
        if guard.is_none() {
            let queue = self
                .dev
                .newMTL4CommandQueue()
                .ok_or("Metal 4 command queue")?;
            self.attach_residency(&queue);
            let alloc = self
                .dev
                .newCommandAllocator()
                .ok_or("Metal 4 allocator")?;
            let cb = self
                .dev
                .newCommandBuffer()
                .ok_or("Metal 4 command buffer")?;
            *guard = Some(SyncRunner { queue, alloc, cb });
        }
        let runner = guard.as_mut().unwrap();
        runner.alloc.reset();
        if self.shader_validation {
            if let Some(fresh) = self.dev.newCommandBuffer() {
                runner.cb = fresh;
            }
        }
        runner.cb.beginCommandBufferWithAllocator(&runner.alloc);
        if let Some(r) = residency {
            runner.cb.useResidencySet(r);
        }
        let result = encode(&runner.cb);
        runner.cb.endCommandBuffer();
        result?;
        let state = std::sync::Arc::new((Mutex::new(None::<Option<String>>), Condvar::new()));
        let state_cb = std::sync::Arc::clone(&state);
        let callback = block2::RcBlock::new(
            move |feedback: NonNull<ProtocolObject<dyn MTL4CommitFeedback>>| {
                let error = unsafe { feedback.as_ref() }.error().map(|e| e.to_string());
                let (mtx, cv) = &*state_cb;
                *mtx.lock().unwrap() = Some(error);
                cv.notify_one();
            },
        );
        let opts = MTL4CommitOptions::new();
        let mut ptr = NonNull::from(&*runner.cb);
        let mut commit = || unsafe {
            opts.addFeedbackHandler(&*callback as *const _ as *mut _);
            #[cfg(target_os = "ios")]
            let _submission = crate::lifecycle::enter();
            #[cfg(target_os = "ios")]
            crate::lifecycle::track(&opts);
            runner
                .queue
                .commit_count_options(NonNull::from(&mut ptr), 1, &opts);
        };
        if residency.is_some() {
            commit();
        } else {
            self.with_committed_residency(commit);
        }
        // Keep allocations, allocator, and residency alive until feedback completes.
        let (mtx, cv) = &*state;
        let mut done = mtx.lock().unwrap();
        while done.is_none() {
            done = cv.wait(done).unwrap();
        }
        if let Some(e) = done.take().flatten() {
            return Err(format!("{label} GPU execution failed: {e}"));
        }
        Ok(())
    }

    /// Commit `residency`, record a single Metal 4 command buffer via `encode`,
    /// submit it under the iOS lifecycle gate, and wait for `MTL4CommitFeedback`.
    pub fn run_sync(
        &self,
        residency: &ProtocolObject<dyn MTLResidencySet>,
        label: &str,
        encode: impl FnOnce(&ProtocolObject<dyn MTL4CommandBuffer>) -> Result<(), String>,
    ) -> Result<(), String> {
        self.run_sync_inner(Some(residency), label, encode)
    }

    /// Like [`Self::run_sync`], using the shared device-wide [`Self::residency`] set
    /// instead of a per-call `MTLResidencySet`.
    pub fn run_sync_resident(
        &self,
        label: &str,
        encode: impl FnOnce(&ProtocolObject<dyn MTL4CommandBuffer>) -> Result<(), String>,
    ) -> Result<(), String> {
        self.run_sync_inner(None, label, encode)
    }
}

/// Mach `task_vm_info` breakdown used by [`process_phys_footprint`] and memory logging.
#[derive(Clone, Copy, Default, Debug)]
pub struct VmSnapshot {
    pub phys_footprint: u64,
    pub internal: u64,
    pub compressed: u64,
    pub device: u64,
}

pub fn process_vm_snapshot() -> VmSnapshot {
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
        fn task_info(
            target_task: u32,
            flavor: i32,
            task_info_out: *mut u32,
            task_info_out_cnt: *mut u32,
        ) -> i32;
    }
    unsafe {
        let mut info: TaskVmInfoPrefix = std::mem::zeroed();
        let mut count =
            (std::mem::size_of::<TaskVmInfoPrefix>() / std::mem::size_of::<u32>()) as u32;
        let rc = task_info(
            mach_task_self(),
            TASK_VM_INFO,
            &mut info as *mut _ as *mut u32,
            &mut count,
        );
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

/// Current process physical memory footprint in bytes (`task_vm_info.phys_footprint`).
pub fn process_phys_footprint() -> u64 {
    process_vm_snapshot().phys_footprint
}

/// Remaining bytes before iOS Jetsam terminates this process (`os_proc_available_memory()`).
/// Returns `None` on macOS.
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

/// Return freed libmalloc magazines back to XNU under memory pressure.
#[cfg(target_vendor = "apple")]
pub fn release_malloc_pressure() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    unsafe {
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

#[cfg(not(target_vendor = "apple"))]
pub fn release_malloc_pressure() {}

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
        fn sysctlbyname(
            name: *const u8,
            oldp: *mut std::ffi::c_void,
            oldlenp: *mut usize,
            newp: *const std::ffi::c_void,
            newlen: usize,
        ) -> i32;
    }
    unsafe {
        sysctlbyname(
            b"hw.memsize\0".as_ptr(),
            &mut v as *mut u64 as *mut _,
            &mut len,
            std::ptr::null(),
            0,
        )
    };
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_phys_footprint_nonzero_on_darwin() {
        let fp = process_phys_footprint();
        assert!(fp > 0, "expected non-zero phys_footprint, got {fp}");
    }

    #[test]
    fn thermal_state_in_valid_range() {
        let st = thermal_state();
        assert!((0..=3).contains(&st), "expected thermalState in 0..=3, got {st}");
    }

    #[test]
    fn residency_pending_removals_stay_retained_until_commit_and_flush_at_cap() {
        let Some(dev) = device() else {
            return;
        };
        dev.commit_residency();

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
        let commits_before = residency_counts().2;
        dev.with_committed_residency(|| {
            let st = dev.residency_staging.lock().unwrap();
            assert_eq!(st.removal_count, 1);
        });
        assert_eq!(
            residency_counts().2,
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

        let commit_worker = std::thread::spawn(move || {
            dev.with_committed_residency(|| {
                in_commit_bg.wait();
                release_commit_bg.wait();
            });
        });

        in_commit.wait();

        let t0 = Instant::now();
        assert_eq!(dev.with_committed_residency(|| 42u32), 42);
        assert!(t0.elapsed() < Duration::from_millis(200));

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
        assert!(t1.elapsed() < Duration::from_millis(200));
        assert!(dev.residency_removal_cap_hit.load(Ordering::Acquire));

        release_commit.wait();
        commit_worker.join().unwrap();

        {
            let st = dev.residency_staging.lock().unwrap();
            assert!(st.ops.is_empty());
            assert_eq!(st.removal_count, 0);
            assert!(!dev.residency_removal_cap_hit.load(Ordering::Acquire));
        }
        assert!(dev.residency.containsAllocation(kept_alloc));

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

        dev.remove_resident(a1);
        dev.add_resident(a1);
        dev.with_committed_residency(|| {
            assert!(dev.residency.containsAllocation(a1));
        });

        let b2 = dev
            .dev
            .newBufferWithLength_options(4096, MTLResourceOptions::StorageModeShared)
            .unwrap();
        let a2 = ProtocolObject::from_ref(&*b2);
        dev.add_resident(a2);
        dev.remove_resident(a2);
        dev.commit_residency();
        assert!(!dev.residency.containsAllocation(a2));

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
        assert!(t0.elapsed() < Duration::from_millis(200));
        assert!(dev.residency_removal_cap_hit.load(Ordering::Acquire));
        drop(writer);
        dev.drain_deferred_removal_cap();

        let st = dev.residency_staging.lock().unwrap();
        assert!(st.ops.is_empty());
        assert_eq!(st.removal_count, 0);
        assert_eq!(st.removal_bytes, 0);
        assert!(!dev.residency_removal_cap_hit.load(Ordering::Acquire));
        assert_eq!(st.op_seq, dev.residency_committed_op_seq.load(Ordering::Acquire));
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

        std::thread::sleep(std::time::Duration::from_millis(10));
        assert!(!adder_done.load(Ordering::Acquire));
        assert!(dev.residency_metal.try_read().is_ok());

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

    #[test]
    fn apple_gpu_profile_matches_generations_and_tiles() {
        let a7 = AppleGpuProfile::for_family(7, 8, 16 << 30, false);
        assert!(!a7.dynamic_caching && !a7.hardware_ray_tracing && !a7.sampler_minmax);
        assert_eq!((a7.max_mesh_grid_total, a7.max_mesh_grid_dim), (1024, 1024));
        assert_eq!(a7.preferred_mesh_workgroup_size, 32);
        assert_eq!(a7.max_ray_recursion_depth, 3);
        assert_eq!(a7.util_tg_1d, 128);
        assert_eq!(a7.geom_expand_tg, 64);
        assert_eq!(a7.ray_tile_2d, [8, 4]);
        assert_eq!(a7.tess_inline_scratch_budget, 4 << 20);

        let a9 = AppleGpuProfile::for_family(9, 60, 128 << 30, false);
        assert!(a9.dynamic_caching && a9.hardware_ray_tracing && !a9.sampler_minmax);
        assert_eq!((a9.max_mesh_grid_total, a9.max_mesh_grid_dim), (1_048_575, 65_535));
        assert_eq!(a9.preferred_mesh_workgroup_size, 64);
        assert_eq!(a9.max_ray_recursion_depth, 8);
        assert_eq!(a9.util_tg_1d, 256);
        assert_eq!(a9.geom_expand_tg, 128);
        assert_eq!(a9.ray_tile_2d, [8, 8]);
        assert_eq!(a9.tess_inline_scratch_budget, 16 << 20);

        let a9_ios = AppleGpuProfile::for_family(9, 0, 4 << 30, true);
        assert_eq!(a9_ios.tess_inline_scratch_budget, 4 << 20);

        let a10 = AppleGpuProfile::for_family(10, 16, 64 << 30, false);
        assert!(a10.sampler_minmax && a10.rgb32_texture_buffers);
        assert_eq!(a10.preferred_mesh_workgroup_size, 128);
        assert_eq!(a10.geom_expand_tg, 256);
        assert_eq!(a10.ray_tile_2d, [16, 8]);
        assert_eq!(a10.tess_inline_scratch_budget, 32 << 20);

        // SIMD alignment & tile clamping.
        assert_eq!(a9.util_tg_for(1, 1024), 32);
        assert_eq!(a9.util_tg_for(33, 1024), 64);
        assert_eq!(a9.util_tg_for(10_000, 1024), 256);
        assert_eq!(a9.util_tg_for(10_000, 192), 192);
        assert_eq!(a9.geom_expand_tg_for(5, 1024), 5);
        assert_eq!(a9.geom_expand_tg_for(500, 1024), 128);
        assert_eq!(a9.ray_tile_for((2, 1, 1), 1024), (2, 1, 1));
        assert_eq!(a9.ray_tile_for((100, 1, 1), 1024), (64, 1, 1));
        assert_eq!(a9.ray_tile_for((19, 13, 1), 1024), (8, 8, 1));
        assert_eq!(a9.ray_tile_for((19, 13, 1), 32), (4, 8, 1));
        assert_eq!(a9.ray_tile_for((32, 2, 1), 1024), (32, 2, 1));
    }
}
