//! Metal 4.1 (`macOS 27` / `iOS 27` / MSL 4.1) feature switches and call helpers
//! shared by every graphics backend (`d3d12-metal`, `vulkan-metal`, `sm13-metal`,
//! `opengl-metal`).
//!
//! `objc2-metal` 0.3 has no Metal 4.1 bindings, so each helper checks for the class or
//! selector first and leaves macOS 26 behavior unchanged when it is missing.
//!
//! Feature switches are opt-in so baseline Metal 4 behavior and shader/PSO disk cache
//! keys stay untouched until enabled via the master `PORT_METAL41=1` switch or any
//! individual sub-knob. Run-time MSL (utility kernels, SM 1-3) has no disk key, so
//! [`library_from_source`] prefers MSL 4.1 and only `PORT_METAL41=0` pins it to 4.0.
//!
//! | Knob | Default | Purpose |
//! |---|---|---|
//! | `PORT_METAL41` | `0` | Master switch enabling all Metal 4.1 options below (unless individually overridden to `0`) |
//! | `PORT_METAL41_RTZ_FP` | follows `PORT_METAL41` | MSL 4.1 `MTLFloatingPointConversionRoundingModeTowardZero` / `-fmetal-rtz-fp-conversion` |
//! | `PORT_METAL41_SPIRV` | follows `PORT_METAL41` | `-std=metal4.1` for offline MSL. Unset, explicit OS 27+ targets already use it and `0` pins them to 4.0 |
//! | `PORT_METAL41_VIEW_MIN_LOD` | follows `PORT_METAL41` | Hardware `MTLTextureViewDescriptor.minLOD` for D3D12 `ResourceMinLODClamp`, D3D11 `SetResourceMinLOD` & `VK_EXT_image_view_min_lod` |
//! | `PORT_METAL41_BLOCK_READ` | `1` (unless `PORT_METAL41=0`) | MSL 4.1 multipixel `block_read<2, 1>` + SIMD/acq-rel variants for internal `clear.rs` utility kernels |
//! | `PORT_METAL41_METALFX_OFFSETS` | `1` (unless `PORT_METAL41=0`) | Zero-copy `MTL4FXTemporalScaler` content & output offsets (`colorContentOffsetX/Y`, `outputOffsetX/Y`, etc.) |
//! | `PORT_METAL41_RGB32_TBUF` | follows `PORT_METAL41` | Read-only `MTLPixelFormatRGB{8,16,32}*` texture-buffer SRVs & Vulkan uniform texel buffers on `Apple10`+ GPUs |
//! | `PORT_METAL41_DIRECTML_GPU` | follows `PORT_METAL41` | GPU DirectML GEMM offload via MSL 4.1 `tensor_inline` + `mpp::tensor_ops::matmul2d` |
//! | `PORT_METAL41_FORWARD_PROGRESS` | `""` | `MTL4ComputePipelineDescriptor.forwardProgressUsage` (`auto`, `weak`, `simdgroup_parallel`) |
//! | `PORT_METAL41_CONTENTION_RELIEF` | `""` | `MTL4ComputePipelineDescriptor.contentionRelief` (`auto`, `none`) |
//! | `PORT_METAL41_PERSISTENT_KERNEL` | `0` | `MTL4ComputePipelineDescriptor.optimizeForPersistentKernel` (ignored when `forward_progress == Weak`) |

use crate::device::{Device, MtlDevice};
use dxil_metal::pso_cache::{Library, LANGUAGE_VERSION_4_1};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ProtocolObject};
use objc2::{msg_send, sel};
use objc2_foundation::{NSRange, NSString};
use objc2_metal::*;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::OnceLock;

/// Parse a boolean knob value (`"0"`, `"false"`, `"no"`, `"off"` => `false`; any
/// other nonempty value => `true`).
#[inline]
pub fn parse_bool_knob(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty()
        && !(t == "0"
            || t.eq_ignore_ascii_case("false")
            || t.eq_ignore_ascii_case("no")
            || t.eq_ignore_ascii_case("off"))
}

fn env_bool_opt(name: &str) -> Option<bool> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| parse_bool_knob(&v))
}

#[inline]
fn cached_bool(slot: &AtomicU8, compute: impl FnOnce() -> bool) -> bool {
    match slot.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let v = compute();
            slot.store(if v { 2 } else { 1 }, Ordering::Relaxed);
            v
        }
    }
}

#[inline]
fn cached_opt_bool(slot: &AtomicU8, compute: impl FnOnce() -> Option<bool>) -> Option<bool> {
    match slot.load(Ordering::Relaxed) {
        1 => None,
        2 => Some(false),
        3 => Some(true),
        _ => {
            let v = compute();
            let enc = match v {
                None => 1,
                Some(false) => 2,
                Some(true) => 3,
            };
            slot.store(enc, Ordering::Relaxed);
            v
        }
    }
}

static CACHE_MASTER_OPT: AtomicU8 = AtomicU8::new(0);
static CACHE_VIEW_MIN_LOD_OPT: AtomicU8 = AtomicU8::new(0);
static CACHE_BLOCK_READ_OPT: AtomicU8 = AtomicU8::new(0);
static CACHE_METALFX_OFFSETS_OPT: AtomicU8 = AtomicU8::new(0);
static CACHE_RGB32_TBUF_OPT: AtomicU8 = AtomicU8::new(0);
static CACHE_DIRECTML_GPU_OPT: AtomicU8 = AtomicU8::new(0);
static CACHE_AUTO_COMPAT: AtomicU8 = AtomicU8::new(0);
static CACHE_COMPUTE_SCHED: AtomicU32 = AtomicU32::new(0);

/// Clear cached `PORT_METAL41*` / `PORT_SHADER_PROFILE` reads. For unit tests that
/// mutate environment variables mid-process.
pub fn reset_env_cache() {
    CACHE_MASTER_OPT.store(0, Ordering::Relaxed);
    CACHE_VIEW_MIN_LOD_OPT.store(0, Ordering::Relaxed);
    CACHE_BLOCK_READ_OPT.store(0, Ordering::Relaxed);
    CACHE_METALFX_OFFSETS_OPT.store(0, Ordering::Relaxed);
    CACHE_RGB32_TBUF_OPT.store(0, Ordering::Relaxed);
    CACHE_DIRECTML_GPU_OPT.store(0, Ordering::Relaxed);
    CACHE_AUTO_COMPAT.store(0, Ordering::Relaxed);
    CACHE_COMPUTE_SCHED.store(0, Ordering::Relaxed);
}

#[inline]
fn master_opt() -> Option<bool> {
    cached_opt_bool(&CACHE_MASTER_OPT, || env_bool_opt("PORT_METAL41"))
}

/// Master Metal 4.1 opt-in knob (`PORT_METAL41=1`, default `false`).
#[inline]
pub fn master_enabled() -> bool {
    master_opt().unwrap_or(false)
}

#[inline]
fn sub_knob_opt_cached(slot: &AtomicU8, name: &str) -> Option<bool> {
    cached_opt_bool(slot, || env_bool_opt(name).or_else(master_opt))
}

#[inline]
fn sub_knob_opt(name: &str) -> Option<bool> {
    match name {
        "PORT_METAL41_VIEW_MIN_LOD" => sub_knob_opt_cached(&CACHE_VIEW_MIN_LOD_OPT, name),
        "PORT_METAL41_BLOCK_READ" => sub_knob_opt_cached(&CACHE_BLOCK_READ_OPT, name),
        "PORT_METAL41_METALFX_OFFSETS" => sub_knob_opt_cached(&CACHE_METALFX_OFFSETS_OPT, name),
        "PORT_METAL41_RGB32_TBUF" => sub_knob_opt_cached(&CACHE_RGB32_TBUF_OPT, name),
        "PORT_METAL41_DIRECTML_GPU" => sub_knob_opt_cached(&CACHE_DIRECTML_GPU_OPT, name),
        _ => env_bool_opt(name).or_else(master_opt),
    }
}

/// True when `PORT_SHADER_PROFILE` (or compile-time profile feature) selects a
/// `compat` profile (`compat`, `auto`, or `debug-faults`).
#[inline]
pub fn auto_compat_enabled() -> bool {
    cached_bool(&CACHE_AUTO_COMPAT, || {
        dxil_metal::native_dxil::Profile::from_env().is_ok_and(|p| p.is_compat())
    })
}

/// Resolve a Metal 4.1 sub-knob: explicit `name` or master `PORT_METAL41` wins;
/// otherwise enables automatically when `probed` is true and a `compat` shader
/// profile is active (keeping `Profile::Strict` and baseline cache keys untouched).
#[inline]
pub fn resolve_with_probe(name: &str, probed: bool) -> bool {
    sub_knob_opt(name).unwrap_or_else(|| probed && auto_compat_enabled())
}

/// A sub-knob for features that never reach a disk cache key: on wherever the hardware
/// supports it, off only when `name` or `PORT_METAL41` is explicitly false.
#[inline]
pub fn enabled_unless_disabled(name: &str) -> bool {
    sub_knob_opt(name).unwrap_or(true)
}

/// Hardware `MTLTextureViewDescriptor.minLOD` for D3D12 `ResourceMinLODClamp` and
/// D3D11 `SetResourceMinLOD` (`PORT_METAL41_VIEW_MIN_LOD`, follows `PORT_METAL41`).
#[inline]
pub fn view_min_lod_enabled() -> bool {
    sub_knob_opt_cached(&CACHE_VIEW_MIN_LOD_OPT, "PORT_METAL41_VIEW_MIN_LOD").unwrap_or(false)
}

/// MSL 4.1 multipixel `block_read<2, 1>` + SIMD reduction / release-atomic utility kernels.
/// Does not reach any PSO disk cache key, so enabled unless `PORT_METAL41_BLOCK_READ=0`
/// or `PORT_METAL41=0`.
#[inline]
pub fn block_read_kernels_enabled() -> bool {
    sub_knob_opt_cached(&CACHE_BLOCK_READ_OPT, "PORT_METAL41_BLOCK_READ").unwrap_or(true)
}

/// Zero-copy `MTL4FXTemporalScaler` content/output subrect offsets.
/// Does not reach any PSO disk cache key, so enabled unless `PORT_METAL41_METALFX_OFFSETS=0`
/// or `PORT_METAL41=0`.
#[inline]
pub fn metalfx_offsets_enabled() -> bool {
    sub_knob_opt_cached(&CACHE_METALFX_OFFSETS_OPT, "PORT_METAL41_METALFX_OFFSETS").unwrap_or(true)
}

/// Read-only `MTLPixelFormatRGB32{Float,Uint,Sint}` texture-buffer SRVs on `Apple10`+ GPUs
/// (`PORT_METAL41_RGB32_TBUF`, follows `PORT_METAL41`).
#[inline]
pub fn rgb32_texture_buffer_enabled() -> bool {
    sub_knob_opt_cached(&CACHE_RGB32_TBUF_OPT, "PORT_METAL41_RGB32_TBUF").unwrap_or(false)
}

/// GPU DirectML GEMM offload via MSL 4.1 `tensor_inline` + `mpp::tensor_ops::matmul2d`
/// (`PORT_METAL41_DIRECTML_GPU`, follows `PORT_METAL41`).
#[inline]
pub fn directml_gpu_enabled() -> bool {
    sub_knob_opt_cached(&CACHE_DIRECTML_GPU_OPT, "PORT_METAL41_DIRECTML_GPU").unwrap_or(false)
}

/// `MTLForwardProgressUsage` (`MTLPipeline.h`, macOS 27 / iOS 27).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(isize)]
pub enum ForwardProgressUsage {
    Automatic = 0,
    Weak = 1,
    SimdGroupParallel = 2,
}

/// `MTLContentionRelief` (`MTLTypes.h`, macOS 27 / iOS 27).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(isize)]
pub enum ContentionRelief {
    Automatic = 0,
    None = 1,
}

/// Metal 4.1 `MTL4ComputePipelineDescriptor` scheduling configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ComputeSchedulingOpts {
    pub forward_progress: Option<ForwardProgressUsage>,
    pub contention_relief: Option<ContentionRelief>,
    pub optimize_for_persistent_kernel: bool,
}

impl ComputeSchedulingOpts {
    /// True when at least one non-default scheduling override is requested.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.forward_progress.is_some()
            || self.contention_relief.is_some()
            || self.optimize_for_persistent_kernel
    }

    /// Reads `PORT_METAL41_FORWARD_PROGRESS`, `PORT_METAL41_CONTENTION_RELIEF`, and
    /// `PORT_METAL41_PERSISTENT_KERNEL` from the environment (cached until [`reset_env_cache`]).
    #[inline]
    pub fn from_env() -> Self {
        let bits = CACHE_COMPUTE_SCHED.load(Ordering::Relaxed);
        if bits != 0 {
            return Self::decode(bits);
        }
        let parsed = Self::read_env();
        CACHE_COMPUTE_SCHED.store(parsed.encode(), Ordering::Relaxed);
        parsed
    }

    fn encode(self) -> u32 {
        let fp = match self.forward_progress {
            None => 0,
            Some(ForwardProgressUsage::Automatic) => 1,
            Some(ForwardProgressUsage::Weak) => 2,
            Some(ForwardProgressUsage::SimdGroupParallel) => 3,
        };
        let cr = match self.contention_relief {
            None => 0,
            Some(ContentionRelief::Automatic) => 1,
            Some(ContentionRelief::None) => 2,
        };
        (1 << 16) | (fp << 8) | (cr << 4) | u32::from(self.optimize_for_persistent_kernel)
    }

    #[inline]
    fn decode(bits: u32) -> Self {
        let forward_progress = match (bits >> 8) & 0xF {
            1 => Some(ForwardProgressUsage::Automatic),
            2 => Some(ForwardProgressUsage::Weak),
            3 => Some(ForwardProgressUsage::SimdGroupParallel),
            _ => None,
        };
        let contention_relief = match (bits >> 4) & 0xF {
            1 => Some(ContentionRelief::Automatic),
            2 => Some(ContentionRelief::None),
            _ => None,
        };
        Self {
            forward_progress,
            contention_relief,
            optimize_for_persistent_kernel: (bits & 1) != 0,
        }
    }

    fn read_env() -> Self {
        let forward_progress = std::env::var("PORT_METAL41_FORWARD_PROGRESS")
            .ok()
            .and_then(|v| match v.trim().to_ascii_lowercase().as_str() {
                "auto" | "automatic" => Some(ForwardProgressUsage::Automatic),
                "weak" => Some(ForwardProgressUsage::Weak),
                "simd" | "simdgroup" | "simdgroup_parallel" | "parallel" => {
                    Some(ForwardProgressUsage::SimdGroupParallel)
                }
                _ => None,
            });
        let contention_relief = std::env::var("PORT_METAL41_CONTENTION_RELIEF")
            .ok()
            .and_then(|v| match v.trim().to_ascii_lowercase().as_str() {
                "auto" | "automatic" => Some(ContentionRelief::Automatic),
                "none" | "off" | "0" => Some(ContentionRelief::None),
                _ => None,
            });
        let mut optimize_for_persistent_kernel =
            env_bool_opt("PORT_METAL41_PERSISTENT_KERNEL").unwrap_or(false);
        // Metal 4.1 contract (`MTL4ComputePipeline.h`): `optimizeForPersistentKernel = YES`
        // is invalid when `forwardProgressUsage == MTLForwardProgressUsageWeak`.
        if optimize_for_persistent_kernel && forward_progress == Some(ForwardProgressUsage::Weak) {
            log::warn!(
                target: "d3d",
                "m41: ignoring PORT_METAL41_PERSISTENT_KERNEL=1 because forwardProgressUsage=Weak is incompatible"
            );
            optimize_for_persistent_kernel = false;
        }
        Self { forward_progress, contention_relief, optimize_for_persistent_kernel }
    }

    /// Deterministic PSO cache key salt (0 when inactive so default PSO keys never change).
    pub fn cache_key_salt(&self) -> u128 {
        if !self.is_active() {
            return 0;
        }
        let fp = self.forward_progress.map_or(0u128, |v| (v as u128) + 1);
        let cr = self.contention_relief.map_or(0u128, |v| (v as u128) + 1);
        let pk = self.optimize_for_persistent_kernel as u128;
        0x4d34_315f_5343_4844_0000_0000_0000_0000_u128 | (fp << 8) | (cr << 4) | pk
    }
}

/// Applies `sched` to a compute pipeline descriptor. A no-op by default and on OSes
/// without the Metal 4.1 selectors.
pub fn apply_compute_scheduling_options(
    desc: &MTL4ComputePipelineDescriptor,
    sched: &ComputeSchedulingOpts,
) {
    if !sched.is_active() {
        return;
    }
    static HAS_SELS: OnceLock<(bool, bool, bool)> = OnceLock::new();
    let &(has_fp, has_cr, has_pk) = HAS_SELS.get_or_init(|| unsafe {
        let fp: Bool = msg_send![desc, respondsToSelector: sel!(setForwardProgressUsage:)];
        let cr: Bool = msg_send![desc, respondsToSelector: sel!(setContentionRelief:)];
        let pk: Bool = msg_send![desc, respondsToSelector: sel!(setOptimizeForPersistentKernel:)];
        (fp.as_bool(), cr.as_bool(), pk.as_bool())
    });
    unsafe {
        if let Some(fp) = sched.forward_progress {
            if has_fp {
                let _: () = msg_send![desc, setForwardProgressUsage: fp as isize];
            }
        }
        if let Some(cr) = sched.contention_relief {
            if has_cr {
                let _: () = msg_send![desc, setContentionRelief: cr as isize];
            }
        }
        if sched.optimize_for_persistent_kernel
            && sched.forward_progress != Some(ForwardProgressUsage::Weak)
            && has_pk
        {
            let _: () = msg_send![desc, setOptimizeForPersistentKernel: Bool::YES];
        }
    }
}

/// True when the host Metal runtime accepts `MTLLanguageVersion4_1`.
/// Cached after a single probe with a minimal snippet so macOS 26 hosts and
/// unrelated compile errors never pay a double compile.
pub fn runtime_supports_msl41(dev: &MtlDevice) -> bool {
    static SUPPORTS: OnceLock<bool> = OnceLock::new();
    *SUPPORTS.get_or_init(|| {
        let opts = MTLCompileOptions::new();
        opts.setLanguageVersion(LANGUAGE_VERSION_4_1);
        let probe = NSString::from_str("kernel void _pf_m41_probe() {}");
        dev.newLibraryWithSource_options_error(&probe, Some(&opts))
            .is_ok()
    })
}

/// Compiles run-time MSL as 4.1 when the OS supports it, otherwise 4.0.
/// `configure` sets every option except the language version.
pub fn library_from_source(
    dev: &MtlDevice,
    source: &str,
    configure: impl Fn(&MTLCompileOptions),
) -> Result<Library, String> {
    let source = NSString::from_str(source);
    let opts = MTLCompileOptions::new();
    configure(&opts);
    let version = if master_opt() != Some(false) && runtime_supports_msl41(dev) {
        LANGUAGE_VERSION_4_1
    } else {
        MTLLanguageVersion::Version4_0
    };
    opts.setLanguageVersion(version);
    dev.newLibraryWithSource_options_error(&source, Some(&opts))
        .map_err(|e| e.to_string())
}

/// Cached `MTLTextureViewDescriptor` Objective-C class, when provided by the OS.
#[inline]
pub fn texture_view_descriptor_class() -> Option<&'static AnyClass> {
    static CLS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *CLS.get_or_init(|| AnyClass::get(c"MTLTextureViewDescriptor"))
}

/// True when this OS exposes `MTLTextureViewDescriptor.minLOD`. The GPU must also be
/// `Apple10`+: earlier families ignore the value, and Metal validation rejects it.
#[inline]
pub fn view_min_lod_selector_available() -> bool {
    static AVAIL: OnceLock<bool> = OnceLock::new();
    *AVAIL.get_or_init(|| {
        texture_view_descriptor_class().is_some_and(|cls| {
            let ok: Bool = unsafe { msg_send![cls, instancesRespondToSelector: sel!(setMinLOD:)] };
            ok.as_bool()
        })
    })
}

/// Resolves a resource-relative LOD clamp (`ResourceMinLODClamp`, `SetResourceMinLOD`,
/// `VkImageViewMinLodCreateInfoEXT::minLod`) into `MTLTextureViewDescriptor.minLOD`,
/// which is also resource-relative (applied after adding `levelRange.location`).
///
/// Returns `0.0` when `min_lod` does not restrict beyond `mips.0`, otherwise clamps to
/// `mips.0 + mips.1`.
pub fn resolve_view_min_lod(mips: (u32, u32), min_lod: f32) -> f32 {
    if !min_lod.is_finite() || min_lod <= mips.0 as f32 || mips.1 == 0 {
        return 0.0;
    }
    min_lod.min(mips.0.saturating_add(mips.1) as f32)
}

/// Creates a texture view with a hardware `minLOD`. Returns `None` when the OS lacks the
/// descriptor or selector, so callers can fall back to a standard view.
///
/// # Safety
/// `fmt`, `ty`, `levels` and `slices` must be valid for a view of `tex`, and a nonzero
/// `min_lod` requires [`Device::supports_texture_view_min_lod`].
pub unsafe fn texture_view_with_min_lod(
    tex: &ProtocolObject<dyn MTLTexture>,
    fmt: MTLPixelFormat,
    ty: MTLTextureType,
    levels: NSRange,
    slices: NSRange,
    swizzle: Option<MTLTextureSwizzleChannels>,
    min_lod: f32,
) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
    if !view_min_lod_selector_available() {
        return None;
    }
    let cls = texture_view_descriptor_class()?;
    let has_new_view: Bool =
        msg_send![tex, respondsToSelector: sel!(newTextureViewWithDescriptor:)];
    if !has_new_view.as_bool() {
        return None;
    }
    let desc: Retained<AnyObject> = msg_send![cls, new];
    let _: () = msg_send![&*desc, setPixelFormat: fmt];
    let _: () = msg_send![&*desc, setTextureType: ty];
    let _: () = msg_send![&*desc, setLevelRange: levels];
    let _: () = msg_send![&*desc, setSliceRange: slices];
    if let Some(s) = swizzle {
        let _: () = msg_send![&*desc, setSwizzle: s];
    }
    let _: () = msg_send![&*desc, setMinLOD: min_lod];
    msg_send![tex, newTextureViewWithDescriptor: &*desc]
}

impl Device {
    /// Hardware `MTLTextureViewDescriptor.minLOD` (`Apple10`+, Metal 4.1), subject to
    /// `PORT_METAL41_VIEW_MIN_LOD`.
    pub fn supports_texture_view_min_lod(&self) -> bool {
        self.apple10
            && resolve_with_probe("PORT_METAL41_VIEW_MIN_LOD", view_min_lod_selector_available())
    }

    /// Read-only three-component texture buffers (`Apple10`+, Metal 4.1), subject to
    /// `PORT_METAL41_RGB32_TBUF`.
    pub fn supports_rgb32_texture_buffer(&self) -> bool {
        self.apple10 && resolve_with_probe("PORT_METAL41_RGB32_TBUF", self.apple10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    fn env_test_lock() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn master_and_sub_knobs_override_cleanly() {
        let _lock = env_test_lock();
        let keys = [
            "PORT_METAL41",
            "PORT_METAL41_VIEW_MIN_LOD",
            "PORT_METAL41_BLOCK_READ",
            "PORT_METAL41_METALFX_OFFSETS",
            "PORT_METAL41_RGB32_TBUF",
            "PORT_METAL41_DIRECTML_GPU",
            "PORT_METAL41_FORWARD_PROGRESS",
            "PORT_METAL41_CONTENTION_RELIEF",
            "PORT_METAL41_PERSISTENT_KERNEL",
        ];
        let saved: Vec<_> = keys.iter().map(|&k| (k, std::env::var_os(k))).collect();
        for &k in &keys {
            std::env::remove_var(k);
        }
        reset_env_cache();
        assert!(!master_enabled());
        assert!(!view_min_lod_enabled());
        assert!(block_read_kernels_enabled());
        assert!(metalfx_offsets_enabled());
        assert!(!rgb32_texture_buffer_enabled());
        assert!(!directml_gpu_enabled());
        assert_eq!(ComputeSchedulingOpts::from_env().cache_key_salt(), 0);

        std::env::set_var("PORT_METAL41", "1");
        reset_env_cache();
        assert!(master_enabled());
        assert!(view_min_lod_enabled());
        assert!(block_read_kernels_enabled());
        assert!(metalfx_offsets_enabled());
        assert!(rgb32_texture_buffer_enabled());
        assert!(directml_gpu_enabled());

        std::env::set_var("PORT_METAL41_BLOCK_READ", "0");
        reset_env_cache();
        assert!(!block_read_kernels_enabled());
        assert!(view_min_lod_enabled());

        std::env::set_var("PORT_METAL41", "0");
        std::env::set_var("PORT_METAL41_VIEW_MIN_LOD", "1");
        reset_env_cache();
        assert!(!master_enabled());
        assert!(view_min_lod_enabled());
        assert!(!metalfx_offsets_enabled());

        // Weak + Persistent must auto-clear persistent flag per Metal 4.1 contract.
        std::env::set_var("PORT_METAL41_FORWARD_PROGRESS", "weak");
        std::env::set_var("PORT_METAL41_PERSISTENT_KERNEL", "1");
        reset_env_cache();
        let s = ComputeSchedulingOpts::from_env();
        assert_eq!(s.forward_progress, Some(ForwardProgressUsage::Weak));
        assert!(!s.optimize_for_persistent_kernel);
        assert_ne!(s.cache_key_salt(), 0);

        std::env::set_var("PORT_METAL41_FORWARD_PROGRESS", "simdgroup_parallel");
        std::env::set_var("PORT_METAL41_CONTENTION_RELIEF", "none");
        reset_env_cache();
        let s2 = ComputeSchedulingOpts::from_env();
        assert_eq!(s2.forward_progress, Some(ForwardProgressUsage::SimdGroupParallel));
        assert_eq!(s2.contention_relief, Some(ContentionRelief::None));
        assert!(s2.optimize_for_persistent_kernel);
        assert_ne!(s2.cache_key_salt(), s.cache_key_salt());

        for (k, v) in saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
        reset_env_cache();
    }

    #[test]
    fn resolve_with_probe_enables_in_compat_and_respects_overrides() {
        let _lock = env_test_lock();
        let keys = ["PORT_METAL41", "PORT_METAL41_VIEW_MIN_LOD", "PORT_SHADER_PROFILE"];
        let saved: Vec<_> = keys.iter().map(|&k| (k, std::env::var_os(k))).collect();
        for &k in &keys {
            std::env::remove_var(k);
        }
        std::env::set_var("PORT_SHADER_PROFILE", "strict");
        reset_env_cache();
        assert!(!resolve_with_probe("PORT_METAL41_VIEW_MIN_LOD", true));
        assert!(!resolve_with_probe("PORT_METAL41_VIEW_MIN_LOD", false));
        std::env::set_var("PORT_METAL41_VIEW_MIN_LOD", "1");
        reset_env_cache();
        assert!(resolve_with_probe("PORT_METAL41_VIEW_MIN_LOD", false));
        std::env::remove_var("PORT_METAL41_VIEW_MIN_LOD");

        std::env::set_var("PORT_SHADER_PROFILE", "auto");
        reset_env_cache();
        assert!(resolve_with_probe("PORT_METAL41_VIEW_MIN_LOD", true));
        assert!(!resolve_with_probe("PORT_METAL41_VIEW_MIN_LOD", false));
        std::env::set_var("PORT_METAL41", "0");
        reset_env_cache();
        assert!(!resolve_with_probe("PORT_METAL41_VIEW_MIN_LOD", true));
        std::env::set_var("PORT_METAL41_VIEW_MIN_LOD", "1");
        reset_env_cache();
        assert!(resolve_with_probe("PORT_METAL41_VIEW_MIN_LOD", true));
        std::env::remove_var("PORT_METAL41");
        std::env::set_var("PORT_METAL41_VIEW_MIN_LOD", "0");
        reset_env_cache();
        assert!(!resolve_with_probe("PORT_METAL41_VIEW_MIN_LOD", true));

        for (k, v) in saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
        reset_env_cache();
    }
}
