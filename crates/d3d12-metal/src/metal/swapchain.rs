//! DXGI flip-model swapchain on a `CAMetalLayer`.
//!
//! The swapchain owns private `MTLTexture` back buffers (what
//! `GetBuffer` returns); `Present` renders the current one into the next
//! drawable and presents it. On macOS the `CAMetalLayer`'s `drawableSize`
//! tracks the window's content bounds × Retina `contentsScale`, and when the
//! back-buffer dimensions differ from the drawable dimensions (live resize or
//! non-native fullscreen mode), `render_present_pass` scales the image with
//! centered aspect-preserving fit (`PresentViewport::aspect_fit`, opaque black
//! margins, never stretched). On iOS the swapchain owns `drawableSize` at the
//! normalized logical display resolution.
//!
//! Sync-interval-0 presents (tearing allowed) copy the back buffer into a
//! staging texture on the swapchain's queue and hand it to the present
//! thread ([`super::present_thread`]), which waits for a drawable and blits
//! and presents on a separate present queue; frames it cannot take are
//! dropped (mailbox). `nextDrawable` can block for milliseconds per frame
//! even with every present on screen, and that must not stall the app's
//! render thread.
//!
//! Vsync'd presents blit the back buffer on the render thread, on the
//! present queue, which waits for the frame's work on the swapchain's queue
//! (`waitForDrawable` would otherwise stall all later work on that queue).
//!
//! Without a layer (headless runs, `AW2_HEADLESS`) the swapchain is
//! offscreen: back buffers, barriers and `AW2_PRESENT_CAPTURE` work as usual,
//! `Present` has no drawable and paces sync-interval presents to 60 Hz.

use super::cmdlist::CommandAllocator;
use super::queue::{ListType, Queue};
use super::resource::Resource;
use crate::types::*;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use std::sync::{Arc, Mutex};

/// Runs a closure on the main thread and waits (layer properties are
/// main-thread state). Provided by the caller (win32-rt: `macos::run_sync`).
pub type MainSync<'a> = &'a dyn Fn(Box<dyn FnOnce() + Send + '_>);

pub struct LayerRef(pub Retained<CAMetalLayer>);
unsafe impl Send for LayerRef {}
unsafe impl Sync for LayerRef {}

const RING: usize = 8;

/// Read `PORT_VSYNC` (legacy alias `AW2_VSYNC`; default on). Returns `true` when
/// VSync is explicitly disabled (`0`, `false`, `no`, `off`).
fn vsync_disabled_from_env() -> bool {
    super::env_canonical_or_alias("PORT_VSYNC", "AW2_VSYNC")
        .is_some_and(|v| !super::parse_bool_knob(&v))
}

fn vsync_disabled_by_env() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(vsync_disabled_from_env)
}

/// `PORT_PRESENT_OFF_MAIN` (legacy alias `AW2_PRESENT_OFF_MAIN`): offload sync-0
/// `present_async` back-buffer -> staging-texture blit from the main render queue
/// `q0` onto a dedicated staging `MTL4CommandQueue` (`sq`).
///
/// Default **off** (`PORT_PRESENT_OFF_MAIN=1` opts in): keeping the lightweight
/// back-buffer -> staging blit on `q0` with a stage-narrowed queue barrier
/// (`Fragment | Blit`, plus `Dispatch` if `ShaderWrite` is set) avoids dual-queue
/// `q0 <-> sq` `MTLSharedEvent` arbitration (`present_sq_wait`) right after
/// MetalFX/end-of-frame work while `PresentThread` still acquires drawables and
/// presents asynchronously on `pq`.
pub fn present_off_main() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        super::env_canonical_or_alias("PORT_PRESENT_OFF_MAIN", "AW2_PRESENT_OFF_MAIN")
            .is_some_and(|v| super::parse_bool_knob(&v))
    })
}

/// Producer stages that can legally write a swapchain back buffer on `q0`
/// before a sync-0 staging blit (`Fragment` RTV writes, `Blit` copies, plus
/// `Dispatch` when `ShaderWrite` usage is enabled on the texture).
#[inline]
pub(crate) fn main_queue_present_after_stages(src_usage: MTLTextureUsage) -> MTLStages {
    if src_usage.contains(MTLTextureUsage::ShaderWrite) {
        MTLStages::Fragment | MTLStages::Blit | MTLStages::Dispatch
    } else {
        MTLStages::Fragment | MTLStages::Blit
    }
}

/// `PORT_PRESENT_BLIT_NARROW` (alias `AW2_PRESENT_BLIT_NARROW`, default **on**; `=0` disables):
/// emit stage-narrowed queue barriers for swapchain present blits:
/// - `MTLStages::Blit -> MTLStages::Blit` on dedicated queues `sq` and `pq`
///   (cross-queue producer visibility is already synchronized via `MTLSharedEvent`),
/// - `Fragment | Blit` (plus `Dispatch` when `ShaderWrite` is set) `-> MTLStages::Blit`
///   for sync-0 staging copies on `q0`, avoiding `MTLStages::All` stalls across
///   unrelated stages (`PRE_RASTER`, `AccelerationStructure`, `MachineLearning`).
pub fn present_blit_narrow() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        std::env::var_os("PORT_PRESENT_BLIT_NARROW")
            .or_else(|| std::env::var_os("AW2_PRESENT_BLIT_NARROW"))
            .is_none_or(|v| v != "0")
    })
}

/// Result of [`Swapchain::present_detailed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentResult {
    /// Swapchain queue timeline value covering this frame's work (for the
    /// frame-latency waitable).
    pub timeline_value: u64,
    /// True when this present accepted and encoded a backbuffer capture copy.
    pub captured: bool,
    /// Number of synthesized intermediate frames encoded/presented before this
    /// real rendered frame (`0` when `PORT_FRAME_GEN` is off or on skipped frames).
    pub generated_frames: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RingOwner {
    Main,
    Present,
    Stage,
}

struct PresentState {
    allocs: Vec<CommandAllocator>,
    cbs: Vec<Retained<super::queue::MtlCommandBuffer>>,
    ring_values: [u64; RING],
    /// Which queue owns the ring slot's recorded command buffer / allocator.
    ring_owner: [RingOwner; RING],
    ring: usize,
    display_sync: bool,
}

pub struct Swapchain {
    /// `None` = offscreen (headless).
    pub layer: Option<LayerRef>,
    last_present: Option<std::time::Instant>,
    pub queue: Arc<Queue>,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub mtl_format: MTLPixelFormat,
    /// Active `DXGI_COLOR_SPACE_TYPE` configured on the `CAMetalLayer`.
    pub color_space: u32,
    pub buffers: Vec<Arc<Resource>>,
    /// Pre-created linear UNORM views for `*_sRGB` back buffers so compute
    /// staging/present blits never allocate an ObjC texture view per frame.
    buf_linear_views: Vec<Option<super::present_thread::SendTex>>,
    pub current: usize,
    pub presents: u64,
    /// Number of auxiliary frames presented via `present_aux_resource` since
    /// the last real `Present` (used to label scheduled `genN` captures).
    aux_since_present: u32,
    /// Host display refresh rate in Hz used to compute `presentAfterMinimumDuration`
    /// for `sync_interval >= 2` (e.g. 60 fps on 120 Hz ProMotion panels).
    refresh_hz: u32,
    state: Mutex<PresentState>,
    /// Present queue (on-screen swapchains): the drawable wait and blit run
    /// here, so the main queue never stalls on drawable availability.
    pq: Option<Arc<Queue>>,
    /// Dedicated staging queue (`AW2_PRESENT_OFF_MAIN=1`): copies the rendered
    /// back buffer into a `PresentThread` staging texture off `q0`.
    sq: Option<Arc<Queue>>,
    /// Present-queue value of each back buffer's last vsync'd present (its
    /// blit read).
    buf_pv: Vec<u64>,
    last_pv: u64,
    /// Staging-queue value of each back buffer's last async staging read.
    buf_sv: Vec<u64>,
    last_sv: u64,
    /// Main-queue value of each back buffer's last async capture readback copy.
    buf_cap_v: Vec<u64>,
    /// Sync-0 presents (on-screen swapchains).
    pthread: Option<super::present_thread::PresentThread>,
    /// The last present went to the present thread.
    async_mode: bool,
    pub(crate) opt_present_off_main: bool,
    pub(crate) opt_present_blit_narrow: bool,
    /// Optional isolated capture manager override for deterministic tests (`None` = process-wide).
    capture_mgr: Option<Arc<super::capture::CaptureManager>>,
    /// Optional opt-in motion-assisted frame generator (`PORT_FRAME_GEN=2x|3x|4x`).
    framegen: Option<super::framegen::SwapchainFrameGen>,
}
unsafe impl Send for Swapchain {}
unsafe impl Sync for Swapchain {}

// Opaque CoreGraphics color space tag matching Objective-C encoding `^{CGColorSpace=}`.
#[repr(C)]
struct CgColorSpace {
    _opaque: [u8; 0],
}
unsafe impl objc2::encode::RefEncode for CgColorSpace {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("CGColorSpace", &[]));
}

// CoreGraphics color space FFI (available on both macOS 14+ and iOS 17+).
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGColorSpaceSRGB: *const std::ffi::c_void;
    static kCGColorSpaceExtendedLinearSRGB: *const std::ffi::c_void;
    static kCGColorSpaceITUR_2020: *const std::ffi::c_void;
    static kCGColorSpaceITUR_2100_PQ: *const std::ffi::c_void;
    static kCGColorSpaceITUR_2100_HLG: *const std::ffi::c_void;
    fn CGColorSpaceCreateWithName(name: *const std::ffi::c_void) -> *mut CgColorSpace;
    fn CGColorSpaceRelease(space: *mut CgColorSpace);
    #[cfg(target_os = "macos")]
    fn CGMainDisplayID() -> u32;
    #[cfg(target_os = "macos")]
    fn CGDisplayCopyDisplayMode(display: u32) -> *mut std::ffi::c_void;
    #[cfg(target_os = "macos")]
    fn CGDisplayModeGetRefreshRate(mode: *mut std::ffi::c_void) -> f64;
    #[cfg(target_os = "macos")]
    fn CGDisplayModeRelease(mode: *mut std::ffi::c_void);
}

/// Minimum presentation duration (seconds) for `MTLDrawable::presentAfterMinimumDuration:`
/// when `sync_interval >= 2`. Returns `None` for `sync_interval <= 1` (use `present()`).
#[inline]
pub fn present_min_duration(sync_interval: u32, refresh_hz: u32) -> Option<f64> {
    if sync_interval < 2 {
        return None;
    }
    let clamped = sync_interval.min(4) as f64;
    let hz = refresh_hz.max(1) as f64;
    Some(clamped / hz)
}

/// Exact offscreen VSync pacing period in nanoseconds for `sync_interval` (clamped
/// to `1..=4`) at `refresh_hz` (clamped to `>= 1`).
#[inline]
pub(crate) fn offscreen_vsync_period(sync_interval: u32, refresh_hz: u32) -> std::time::Duration {
    let interval = sync_interval.clamp(1, 4) as u64;
    let hz = refresh_hz.max(1) as u64;
    std::time::Duration::from_nanos((1_000_000_000u64 * interval) / hz)
}

/// Next offscreen VSync phase anchor after waking at `done` for target `deadline`.
///
/// Preserves exact phase (`deadline`) when the wake landed within `period / 4` of
/// the target so small OS jitter cannot accumulate drift across frames; re-anchors
/// to `done` if preempted far past `deadline` so the next frame does not rush in a
/// catch-up burst.
#[inline]
pub(crate) fn offscreen_vsync_anchor(
    deadline: std::time::Instant,
    done: std::time::Instant,
    period: std::time::Duration,
) -> std::time::Instant {
    if done.saturating_duration_since(deadline) <= period / 4 {
        deadline
    } else {
        done
    }
}

/// Pace an offscreen VSync present to `sync_interval / refresh_hz` without
/// `std::thread::sleep` timer-coalescing overshoot or cumulative phase drift.
///
/// On macOS, a single `std::thread::sleep(rem)` regularly overshoots by 1–6 ms
/// (and occasionally >10 ms under load) due to kernel timer coalescing, and
/// resetting `last_present = Instant::now()` after each overshoot permanently
/// drifts the cadence slower. Instead, sleep in progressively halved steps while
/// more than `SPIN_MARGIN` remains, spin-wait over the final margin, and preserve
/// phase via [`offscreen_vsync_anchor`].
pub(crate) fn pace_offscreen_present(
    last_present: Option<std::time::Instant>,
    sync_interval: u32,
    refresh_hz: u32,
) -> std::time::Instant {
    const SPIN_MARGIN: std::time::Duration = std::time::Duration::from_micros(2500);
    const MIN_SLEEP: std::time::Duration = std::time::Duration::from_micros(500);

    let now = std::time::Instant::now();
    if sync_interval == 0 {
        return now;
    }
    let Some(prev) = last_present else {
        return now;
    };
    let period = offscreen_vsync_period(sync_interval, refresh_hz);
    let deadline = prev + period;

    if now >= deadline {
        // Frame already missed VSync deadline; re-anchor to avoid burst catch-up.
        return now;
    }

    loop {
        let cur = std::time::Instant::now();
        let Some(rem) = deadline.checked_duration_since(cur) else {
            break;
        };
        if rem <= SPIN_MARGIN {
            break;
        }
        let budget = rem - SPIN_MARGIN;
        let step = (budget / 2).max(MIN_SLEEP).min(budget);
        std::thread::sleep(step);
    }
    while std::time::Instant::now() < deadline {
        std::hint::spin_loop();
    }

    offscreen_vsync_anchor(deadline, std::time::Instant::now(), period)
}

fn default_host_refresh_hz() -> u32 {
    #[cfg(target_os = "macos")]
    unsafe {
        let id = CGMainDisplayID();
        if id != 0 {
            let mode = CGDisplayCopyDisplayMode(id);
            if !mode.is_null() {
                let rate = CGDisplayModeGetRefreshRate(mode);
                CGDisplayModeRelease(mode);
                if rate.is_finite() && rate >= 24.0 {
                    return rate.round() as u32;
                }
            }
        }
    }
    60
}

fn make_linear_views(buffers: &[Arc<Resource>]) -> Vec<Option<super::present_thread::SendTex>> {
    buffers
        .iter()
        .map(|b| {
            let tex = b.texture()?;
            let lf = super::present_thread::srgb_linear_twin(tex.pixelFormat())?;
            tex.newTextureViewWithPixelFormat(lf)
                .map(super::present_thread::SendTex)
        })
        .collect()
}

/// CoreGraphics target for a `DXGI_COLOR_SPACE_TYPE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorSpaceSpec {
    pub dxgi: u32,
    pub name: &'static str,
    pub edr: bool,
}

/// Map a `DXGI_COLOR_SPACE_TYPE` value to its Apple color space and EDR flag.
///
/// Leaving `CAMetalLayer.colorspace == nil` disables color matching completely,
/// causing Rec.709/sRGB game frames to display uncorrected on wide-gamut P3
/// macOS/iOS displays and breaking HDR10 PQ / scRGB output.
pub fn dxgi_color_space_spec(dxgi_cs: u32) -> Option<ColorSpaceSpec> {
    Some(match dxgi_cs {
        // DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 (standard SDR sRGB/Rec.709)
        0 => ColorSpaceSpec { dxgi: 0, name: "kCGColorSpaceSRGB", edr: false },
        // DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709 (linear scRGB / FP16 HDR)
        1 => ColorSpaceSpec { dxgi: 1, name: "kCGColorSpaceExtendedLinearSRGB", edr: true },
        // DXGI_COLOR_SPACE_RGB_STUDIO_G22_NONE_P709
        2 => ColorSpaceSpec { dxgi: 2, name: "kCGColorSpaceSRGB", edr: false },
        // DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P2020 / STUDIO_G22_NONE_P2020
        10 => ColorSpaceSpec { dxgi: 10, name: "kCGColorSpaceITUR_2020", edr: false },
        11 => ColorSpaceSpec { dxgi: 11, name: "kCGColorSpaceITUR_2020", edr: false },
        // DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 / STUDIO_G2084_NONE_P2020 (HDR10 PQ)
        12 => ColorSpaceSpec { dxgi: 12, name: "kCGColorSpaceITUR_2100_PQ", edr: true },
        17 => ColorSpaceSpec { dxgi: 17, name: "kCGColorSpaceITUR_2100_PQ", edr: true },
        // DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P709 (HLG / PQ fallback)
        14 => ColorSpaceSpec { dxgi: 14, name: "kCGColorSpaceITUR_2100_HLG", edr: true },
        _ => return None,
    })
}

/// True when `dxgi_cs` (`DXGI_COLOR_SPACE_TYPE`) can be presented accurately on
/// Apple `CAMetalLayer`.
pub fn color_space_supported(dxgi_cs: u32) -> bool {
    dxgi_color_space_spec(dxgi_cs).is_some()
}

/// Default `DXGI_COLOR_SPACE_TYPE` for a newly created swapchain back-buffer format.
///
/// Per DXGI docs, `R16G16B16A16_FLOAT` defaults to linear scRGB (`G10_NONE_P709 = 1`);
/// all UNORM formats (`R8G8B8A8`, `B8G8R8A8`, `R10G10B10A2`) default to SDR sRGB (`0`).
pub fn default_color_space_for_format(dxgi_fmt: u32) -> u32 {
    match dxgi_fmt {
        9 | 10 => 1, // DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709
        _ => 0,      // DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
    }
}

/// Apply `dxgi_cs` (`CAMetalLayer.colorspace` + `wantsExtendedDynamicRangeContent`)
/// on the main thread.
pub(crate) unsafe fn apply_layer_colorspace(layer: &CAMetalLayer, dxgi_cs: u32) -> Result<ColorSpaceSpec, String> {
    let spec = dxgi_color_space_spec(dxgi_cs)
        .ok_or_else(|| format!("unsupported DXGI_COLOR_SPACE_TYPE {dxgi_cs}"))?;
    let cg_name = match dxgi_cs {
        0 | 2 => kCGColorSpaceSRGB,
        1 => kCGColorSpaceExtendedLinearSRGB,
        10 | 11 => kCGColorSpaceITUR_2020,
        12 | 17 => kCGColorSpaceITUR_2100_PQ,
        14 => kCGColorSpaceITUR_2100_HLG,
        _ => kCGColorSpaceSRGB,
    };
    let cs_ref = CGColorSpaceCreateWithName(cg_name);
    if cs_ref.is_null() {
        return Err(format!("CGColorSpaceCreateWithName({}) returned null", spec.name));
    }
    let _: () = objc2::msg_send![layer, setColorspace: cs_ref];
    CGColorSpaceRelease(cs_ref);
    let _: () = objc2::msg_send![layer, setWantsExtendedDynamicRangeContent: spec.edr];
    Ok(spec)
}

/// DXGI back-buffer format + color space → layer pixel format.
///
/// On iOS, `CAMetalLayer` does not support `RGB10A2Unorm` (macOS-only):
/// - In SDR (`edr == false`), route `R10G10B10A2_*` through `BGRA8Unorm` and
///   convert via `port_present_copy_2d` / `port_present_scale_2d`.
/// - In HDR/EDR (`edr == true`, e.g. HDR10 PQ `cs = 12`), route through
///   `RGBA16Float` so all 10 bits of PQ/wide-gamut precision survive on iOS OLED.
pub fn layer_format_for(dxgi: u32, dxgi_cs: u32) -> Option<MTLPixelFormat> {
    let edr = dxgi_color_space_spec(dxgi_cs).is_some_and(|s| s.edr);
    Some(match dxgi {
        27 | 28 | 87 | 88 | 90 | 92 => MTLPixelFormat::BGRA8Unorm,
        29 | 91 | 93 => MTLPixelFormat::BGRA8Unorm_sRGB,
        #[cfg(target_os = "ios")]
        23 | 24 if edr => MTLPixelFormat::RGBA16Float,
        #[cfg(target_os = "ios")]
        23 | 24 => MTLPixelFormat::BGRA8Unorm,
        #[cfg(not(target_os = "ios"))]
        23 | 24 => {
            let _ = edr;
            MTLPixelFormat::RGB10A2Unorm
        }
        9 | 10 => MTLPixelFormat::RGBA16Float,
        _ => return None,
    })
}

/// DXGI back-buffer format → default layer pixel format.
pub fn layer_format(dxgi: u32) -> Option<MTLPixelFormat> {
    layer_format_for(dxgi, default_color_space_for_format(dxgi))
}

fn make_buffers(w: u32, h: u32, dxgi: u32, n: u32) -> Result<Vec<Arc<Resource>>, String> {
    let desc = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Alignment: 0,
        Width: w as u64,
        Height: h,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: dxgi,
        SampleCount: 1,
        SampleQuality: 0,
        Layout: 0,
        Flags: resource_flags::ALLOW_RENDER_TARGET,
    };
    let heap = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
    (0..n)
        .map(|i| {
            Resource::new_committed(&desc, &heap, MTLTextureUsage::PixelFormatView, &format!("swapchain buffer {i}"))
                .map(|r| {
                    let a = Arc::new(r);
                    a.register_ptr();
                    a
                })
                .map_err(|e| format!("{e:?}"))
        })
        .collect()
}

/// Prepared GPU readback capture for one present's back buffer.
///
/// Holds the reserved capture budget, resident shared readback `MTLBuffer`, and
/// source backbuffer `Arc<Resource>`. Dropping a `PreparedCapture` without
/// calling [`PreparedCapture::submit`] automatically removes the buffer from
/// residency, releases the reserved slot/bytes, and marks the handle `Failed`.
struct PreparedCapture {
    reservation: super::capture::CaptureReservation,
    buf: super::capture::ResidentBufGuard,
    src_keep: Option<Arc<Resource>>,
    w: usize,
    h: usize,
    bytes_per_row: usize,
    pf: MTLPixelFormat,
}

impl PreparedCapture {
    /// Encode the GPU `copyFromTexture -> MTLBuffer` blit on `e`.
    fn encode(
        &self,
        e: &ProtocolObject<dyn MTL4ComputeCommandEncoder>,
        src: &ProtocolObject<dyn MTLTexture>,
    ) {
        let Some(buf) = self.buf.buffer() else {
            return;
        };
        unsafe {
            e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                src,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize {
                    width: self.w,
                    height: self.h,
                    depth: 1,
                },
                buf,
                0,
                self.bytes_per_row,
                self.bytes_per_row * self.h,
            )
        };
    }

    /// Hand the submitted GPU capture off to the background capture worker thread.
    fn submit(self, queue: Arc<Queue>, signal_value: u64) {
        self.reservation.submit_metal(
            queue,
            signal_value,
            self.buf,
            self.src_keep,
            self.bytes_per_row,
            self.pf,
        );
    }
}

/// Validate the backbuffer format/dimensions, reserve bounded in-flight capture
/// capacity, and allocate a resident shared readback buffer without blocking.
fn prepare_capture(
    mgr: &Arc<super::capture::CaptureManager>,
    req: super::capture::PendingCaptureRequest,
    src_res: &Arc<Resource>,
    n: u64,
) -> Option<PreparedCapture> {
    let Some(src) = src_res.texture() else {
        req.fail(Some(n), "back buffer is not a texture");
        return None;
    };
    prepare_capture_tex(mgr, req, src, Some(Arc::clone(src_res)), n)
}

fn prepare_capture_tex(
    mgr: &Arc<super::capture::CaptureManager>,
    req: super::capture::PendingCaptureRequest,
    src: &ProtocolObject<dyn MTLTexture>,
    src_keep: Option<Arc<Resource>>,
    n: u64,
) -> Option<PreparedCapture> {
    let pf = src.pixelFormat();
    let Some(bpp) = super::capture::bytes_per_pixel(pf) else {
        req.fail(Some(n), format!("capture of {pf:?} not supported"));
        return None;
    };
    let (w, h) = (src.width(), src.height());
    if w == 0 || h == 0 || w > u32::MAX as usize || h > u32::MAX as usize {
        req.fail(Some(n), format!("invalid back buffer dimensions {w}x{h}"));
        return None;
    }
    let Some(bytes_per_row) = w.checked_mul(bpp) else {
        req.fail(Some(n), format!("capture row stride overflow for {w}x{h}"));
        return None;
    };
    let Some(byte_len) = bytes_per_row.checked_mul(h) else {
        req.fail(Some(n), format!("capture buffer size overflow for {w}x{h}"));
        return None;
    };
    let reservation = mgr.try_reserve(req, n, w as u32, h as u32, byte_len)?;
    let Some(d) = super::device() else {
        reservation.fail("no Metal device");
        return None;
    };
    let Some(buf) = d
        .dev
        .newBufferWithLength_options(byte_len, MTLResourceOptions::StorageModeShared)
    else {
        let path = reservation.path().to_string();
        reservation.fail(format!(
            "failed to allocate {byte_len}-byte shared readback buffer for {path}"
        ));
        return None;
    };
    // Stage residency addition; `Queue::submit` commits staged residency additions
    // atomically before `MTL4CommandQueue::commit` without stalling `Present`.
    d.add_resident(ProtocolObject::from_ref(&*buf));
    Some(PreparedCapture {
        reservation,
        buf: super::capture::ResidentBufGuard::new(buf),
        src_keep,
        w,
        h,
        bytes_per_row,
        pf,
    })
}

/// Synchronize `CAMetalLayer.drawableSize` on the main thread.
///
/// On macOS, a window-attached layer tracks its real `bounds * contentsScale`
/// Retina backing pixel size so live resizes and non-native fullscreen modes
/// never stomp `drawableSize` back to a stale or mismatched swapchain size
/// (while bare offscreen test layers with zero bounds fall back to `(w, h)`).
/// On iOS, the swapchain owns `drawableSize` at the normalized logical surface size.
#[inline]
fn sync_layer_drawable_size(layer: &CAMetalLayer, fallback_w: u32, fallback_h: u32) {
    #[cfg(target_os = "macos")]
    let (dw, dh) = {
        let bounds = layer.bounds();
        let scale = layer.contentsScale();
        crate::viewport::backing_drawable_size(
            bounds.size.width,
            bounds.size.height,
            scale,
            fallback_w,
            fallback_h,
        )
    };
    #[cfg(not(target_os = "macos"))]
    let (dw, dh) = (fallback_w.max(1), fallback_h.max(1));
    layer.setDrawableSize(objc2_core_foundation::CGSize {
        width: dw as f64,
        height: dh as f64,
    });
}

impl Swapchain {
    /// # Safety
    /// `layer` must be a live `CAMetalLayer*`, or null for an offscreen
    /// (headless) swapchain.
    pub unsafe fn new(layer: *mut std::ffi::c_void, queue: Arc<Queue>, w: u32, h: u32, dxgi: u32, count: u32, main: MainSync) -> Result<Swapchain, String> {
        let d = super::device().ok_or("no device")?;
        if queue.kind != ListType::Direct {
            return Err(format!("swapchain on a {:?} queue", queue.kind));
        }
        let init_cs = default_color_space_for_format(dxgi);
        let mtl_format = layer_format_for(dxgi, init_cs).ok_or_else(|| format!("unsupported back buffer format {}", crate::format::name(dxgi)))?;
        let layer = Retained::retain(layer as *mut CAMetalLayer).map(LayerRef);
        let init_sync = !vsync_disabled_by_env();
        if let Some(layer) = &layer {
            let l = layer;
            let dev = &d.dev;
            main(Box::new(move || {
                l.0.setDevice(Some(dev));
                l.0.setPixelFormat(mtl_format);
                l.0.setFramebufferOnly(true);
                l.0.setMaximumDrawableCount(3);
                #[cfg(target_os = "macos")]
                l.0.setDisplaySyncEnabled(init_sync);
                sync_layer_drawable_size(&l.0, w, h);
                if let Err(e) = unsafe { apply_layer_colorspace(&l.0, init_cs) } {
                    log::warn!(target: "d3d", "swapchain: initial colorspace({init_cs}) failed: {e}");
                }
            }));
        }
        let buffers = make_buffers(w, h, dxgi, count)?;
        let buf_linear_views = make_linear_views(&buffers);
        let mut allocs = Vec::new();
        let mut cbs = Vec::new();
        for _ in 0..RING {
            allocs.push(CommandAllocator::new(ListType::Direct).ok_or("allocator")?);
            cbs.push(d.dev.newCommandBuffer().ok_or("command buffer")?);
        }
        let pq = match &layer {
            Some(l) => {
                let pq = Queue::new(ListType::Direct, "present").ok_or("present queue")?;
                pq.q.addResidencySet(&l.0.residencySet());
                Some(Arc::new(pq))
            }
            None => None,
        };
        let sq = match &layer {
            Some(_) => Some(Arc::new(Queue::new(ListType::Direct, "present staging").ok_or("present staging queue")?)),
            None => None,
        };
        let pthread = match (&layer, &pq) {
            (Some(l), Some(pq)) => {
                let pt = super::present_thread::PresentThread::new(l, pq.clone(), queue.clone(), sq.clone())?;
                pt.set_staging(w, h, staging_format(&buffers)?)?;
                Some(pt)
            }
            _ => None,
        };
        let fg_slots = if pthread.is_some() { super::present_thread::SLOTS } else { 1 };
        let framegen = super::framegen::SwapchainFrameGen::new(w, h, staging_format(&buffers)?, fg_slots)?;
        let cs_name = dxgi_color_space_spec(init_cs).map(|s| s.name).unwrap_or("unknown");
        log::info!(target: "d3d", "swapchain: {w}x{h} {} ({mtl_format:?}, {cs_name}), {count} buffers{}", crate::format::name(dxgi), if layer.is_none() { ", offscreen" } else { "" });
        Ok(Swapchain {
            layer,
            last_present: None,
            queue,
            width: w,
            height: h,
            format: dxgi,
            mtl_format,
            color_space: init_cs,
            buffers,
            buf_linear_views,
            current: 0,
            presents: 0,
            aux_since_present: 0,
            refresh_hz: default_host_refresh_hz(),
            state: Mutex::new(PresentState {
                allocs,
                cbs,
                ring_values: [0; RING],
                ring_owner: [RingOwner::Present; RING],
                ring: 0,
                display_sync: init_sync,
            }),
            pq,
            sq,
            buf_pv: vec![0; count as usize],
            last_pv: 0,
            buf_sv: vec![0; count as usize],
            last_sv: 0,
            buf_cap_v: vec![0; count as usize],
            pthread,
            async_mode: false,
            opt_present_off_main: present_off_main(),
            opt_present_blit_narrow: present_blit_narrow(),
            capture_mgr: None,
            framegen,
        })
    }

    #[cfg(test)]
    pub(crate) fn set_capture_manager(&mut self, mgr: Arc<super::capture::CaptureManager>) {
        self.capture_mgr = Some(mgr);
    }

    #[inline]
    fn active_capture_manager(&self) -> &Arc<super::capture::CaptureManager> {
        self.capture_mgr
            .as_ref()
            .unwrap_or_else(|| super::capture::global())
    }

    #[inline]
    fn is_capture_due(&self, n: u64) -> bool {
        if let Some(mgr) = &self.capture_mgr {
            return mgr.has_pending();
        }
        super::capture::is_due_for_frame(n)
    }

    fn take_capture_request(&self, n: u64) -> Option<super::capture::PendingCaptureRequest> {
        if let Some(mgr) = &self.capture_mgr {
            return mgr.take_pending_request();
        }
        super::capture::take_request_for_frame(n)
    }

    /// Update the active display refresh rate (Hz) used for `sync_interval >= 2`
    /// frame pacing via `MTLDrawable::presentAfterMinimumDuration:`.
    pub fn set_refresh_hz(&mut self, hz: u32) {
        if hz > 0 {
            self.refresh_hz = hz;
        }
    }

    /// Active display refresh rate (Hz) configured on this swapchain.
    pub fn refresh_hz(&self) -> u32 {
        self.refresh_hz
    }

    /// `SetColorSpace1`: configure `CAMetalLayer.colorspace`, EDR headroom, and
    /// (on iOS when switching `R10G10B10A2` between SDR and HDR) the drawable format.
    pub fn set_color_space(&mut self, dxgi_cs: u32, main: MainSync) -> Result<(), String> {
        let spec = dxgi_color_space_spec(dxgi_cs)
            .ok_or_else(|| format!("unsupported DXGI_COLOR_SPACE_TYPE {dxgi_cs}"))?;
        let new_mtl = layer_format_for(self.format, dxgi_cs)
            .ok_or_else(|| format!("unsupported back buffer format {}", crate::format::name(self.format)))?;
        if self.color_space == dxgi_cs && self.mtl_format == new_mtl {
            return Ok(());
        }
        if new_mtl != self.mtl_format {
            if let Some(pt) = &self.pthread {
                pt.drain();
            }
            if let Some(pq) = &self.pq {
                pq.wait_idle();
            }
        }
        if let Some(l) = &self.layer {
            let mut err: Option<String> = None;
            let err_ref = &mut err;
            let prev_mtl = self.mtl_format;
            main(Box::new(move || {
                if new_mtl != prev_mtl {
                    l.0.setPixelFormat(new_mtl);
                }
                if let Err(e) = unsafe { apply_layer_colorspace(&l.0, dxgi_cs) } {
                    *err_ref = Some(e);
                }
            }));
            if let Some(e) = err {
                return Err(e);
            }
        }
        self.color_space = dxgi_cs;
        self.mtl_format = new_mtl;
        log::info!(
            target: "d3d",
            "swapchain: SetColorSpace1({dxgi_cs} -> {}, edr={}, layer={new_mtl:?})",
            spec.name,
            spec.edr,
        );
        Ok(())
    }

    /// `ResizeBuffers` (the caller checks that no buffer references remain).
    pub fn resize(&mut self, w: u32, h: u32, dxgi: u32, count: u32, main: MainSync) -> Result<(), String> {
        if let Some(pt) = &self.pthread {
            pt.drain();
        }
        self.queue.wait_idle();
        if let Some(sq) = &self.sq {
            sq.wait_idle();
        }
        if let Some(pq) = &self.pq {
            pq.wait_idle();
        }
        let cs = self.color_space;
        let mtl_format = layer_format_for(dxgi, cs).ok_or_else(|| format!("unsupported back buffer format {}", crate::format::name(dxgi)))?;
        if let Some(l) = &self.layer {
            main(Box::new(move || {
                l.0.setPixelFormat(mtl_format);
                l.0.setFramebufferOnly(true);
                sync_layer_drawable_size(&l.0, w, h);
                let _ = unsafe { apply_layer_colorspace(&l.0, cs) };
            }));
        }
        self.framegen = None;
        self.buffers = make_buffers(w, h, dxgi, count)?;
        self.buf_linear_views = make_linear_views(&self.buffers);
        let stage_fmt = staging_format(&self.buffers)?;
        if let Some(pt) = &self.pthread {
            pt.set_staging(w, h, stage_fmt)?;
        }
        let fg_slots = if self.pthread.is_some() { super::present_thread::SLOTS } else { 1 };
        self.framegen = super::framegen::SwapchainFrameGen::new(w, h, stage_fmt, fg_slots)?;
        self.buf_pv = vec![0; count as usize];
        self.last_pv = 0;
        self.buf_sv = vec![0; count as usize];
        self.last_sv = 0;
        self.buf_cap_v = vec![0; count as usize];
        self.width = w;
        self.height = h;
        self.format = dxgi;
        self.mtl_format = mtl_format;
        self.current = 0;
        Ok(())
    }

    /// Index of the current swapchain back buffer (`GetCurrentBackBufferIndex`).
    pub fn current_buffer_index(&self) -> usize {
        self.current
    }

    /// Wait until a prior [`present_aux_resource`] completion token finishes on
    /// the present queue (or main queue when headless).
    pub fn wait_aux_present(&self, token: (u64, u64)) {
        if token.0 != 0 {
            self.queue.timeline.wait_cpu(token.0, u64::MAX);
        }
        if token.1 != 0 {
            if let Some(pq) = &self.pq {
                pq.timeline.wait_cpu(token.1, u64::MAX);
            }
        }
    }

    #[inline]
    fn apply_display_sync(&self, st: &mut PresentState, want_sync: bool) {
        if st.display_sync != want_sync {
            st.display_sync = want_sync;
            #[cfg(target_os = "macos")]
            if let Some(l) = &self.layer {
                l.0.setDisplaySyncEnabled(want_sync);
            }
        }
    }

    /// Present an auxiliary (e.g. frame-generated) texture without advancing
    /// `self.current` or disturbing the game's back-buffer index. Returns
    /// `(main_queue_v, present_queue_v)` so the caller can safely recycle `res`.
    pub fn present_aux_resource(
        &mut self,
        res: &Arc<Resource>,
        min_duration: Option<f64>,
    ) -> Result<(u64, u64), String> {
        objc2::rc::autoreleasepool(|_| {
            if self.async_mode {
                if let Some(pt) = &self.pthread {
                    pt.drain();
                }
                if let Some(sq) = self.sq.as_deref() {
                    if sq.timeline.completed() < self.last_sv {
                        self.queue.wait(&sq.timeline, self.last_sv);
                    }
                }
                self.async_mode = false;
            }
            let src = res.texture().ok_or("aux present resource is not a texture")?;
            let pq = self.pq.clone();
            let aux_idx = self.aux_since_present;
            self.aux_since_present = self.aux_since_present.wrapping_add(1);
            let next_frame = self.presents + 1;
            let want_sync = !vsync_disabled_by_env()
                && min_duration.is_some_and(|d| d.is_finite() && d > 1e-4);
            let mut st = self.state.lock().unwrap();
            self.apply_display_sync(&mut st, want_sync);
            let pres_q: &Queue = pq.as_deref().unwrap_or(&self.queue);
            let i = st.ring;
            let ring_q: &Queue = match st.ring_owner[i] {
                RingOwner::Main => &self.queue,
                RingOwner::Stage => self.sq.as_deref().unwrap_or(&self.queue),
                RingOwner::Present => pres_q,
            };
            ring_q.timeline.wait_cpu(st.ring_values[i], u64::MAX);
            st.allocs[i].reset();
            if super::device::shader_validation_enabled() {
                if let Some(fresh) = super::device().and_then(|d| d.dev.newCommandBuffer()) {
                    st.cbs[i] = fresh;
                }
            }
            let drawable = match &self.layer {
                Some(l) => Some(l.0.nextDrawable().ok_or("nextDrawable returned nil (aux)")?),
                None => None,
            };
            st.ring = (i + 1) % RING;
            let cb = st.cbs[i].clone();
            cb.beginCommandBufferWithAllocator(&st.allocs[i].a);
            let keep_views = if let Some(dst) = drawable.as_ref().map(|d| d.texture()) {
                super::present_thread::render_present_pass(
                    &cb,
                    src,
                    None,
                    &dst,
                    MTLStages::All,
                    None,
                )?
            } else {
                Vec::new()
            };
            let capture = if self.capture_mgr.is_none() {
                let suffix = format!("gen{aux_idx}");
                super::capture::take_aux_request_for_frame(next_frame, &suffix).and_then(|req| {
                    let cap = prepare_capture(super::capture::global(), req, res, next_frame)?;
                    let e = cb.computeCommandEncoder()?;
                    e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                        MTLStages::All,
                        MTLStages::Blit,
                        MTL4VisibilityOptions::Device,
                    );
                    cap.encode(&e, src);
                    e.endEncoding();
                    Some(cap)
                })
            } else {
                None
            };
            cb.endCommandBuffer();
            let (vm, pv, owner, cap_queue) = match &drawable {
                Some(drawable) => {
                    let md: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&**drawable);
                    let pq = pq.as_ref().ok_or("no present queue")?;
                    let vm = self.queue.flush_timeline();
                    pq.wait(&self.queue.timeline, vm);
                    pq.q.waitForDrawable(md);
                    let pv = Self::submit_present_for(pq, &cb, res, Retained::as_ptr(&st.allocs[i].a) as usize);
                    if !keep_views.is_empty() {
                        pq.defer_release(Box::new(keep_views));
                    }
                    pq.q.signalDrawable(md);
                    if let Some(dur) = min_duration.filter(|d| d.is_finite() && *d > 0.0) {
                        md.presentAfterMinimumDuration(dur);
                    } else {
                        md.present();
                    }
                    self.last_pv = pv;
                    (vm, pv, RingOwner::Present, Arc::clone(pq))
                }
                None => {
                    let v = Self::submit_present_for(&self.queue, &cb, res, Retained::as_ptr(&st.allocs[i].a) as usize);
                    (v, 0, RingOwner::Main, Arc::clone(&self.queue))
                }
            };
            let done_v = if owner == RingOwner::Present { pv } else { vm };
            st.ring_values[i] = done_v;
            st.ring_owner[i] = owner;
            drop(st);
            if let Some(c) = capture {
                c.submit(cap_queue, done_v);
            }
            Ok((vm, pv))
        })
    }

    /// Present the current back buffer, honoring an optional minimum display
    /// duration (used when pacing a real frame immediately after frame-generated
    /// auxiliary frames so the mailbox never drops them).
    pub fn present_detailed_paced(
        &mut self,
        sync_interval: u32,
        min_duration: Option<f64>,
    ) -> Result<PresentResult, String> {
        if min_duration.is_none() {
            return self.present_detailed(sync_interval);
        }
        objc2::rc::autoreleasepool(|_| {
            // CoreAnimation only enforces `presentAfterMinimumDuration` FIFO
            // pacing while `displaySyncEnabled` is true; release it when the
            // user disables vsync or DLSS-G pacing (`1e-6` sentinel).
            let want_sync = !vsync_disabled_by_env()
                && (sync_interval > 0 || min_duration.is_some_and(|d| d.is_finite() && d > 1e-4));
            {
                let mut st = self.state.lock().unwrap();
                self.apply_display_sync(&mut st, want_sync);
            }
            let r = self.present_sync_with_min_dur(sync_interval, want_sync, min_duration);
            self.aux_since_present = 0;
            if r.is_err() {
                return r;
            }
            self.current = (self.current + 1) % self.buffers.len();
            self.presents += 1;
            r
        })
    }

    /// Present the current back buffer. Returns the swapchain queue's
    /// timeline value covering the frame's work (for the frame-latency
    /// waitable).
    pub fn present(&mut self, sync_interval: u32) -> Result<u64, String> {
        self.present_detailed(sync_interval).map(|r| r.timeline_value)
    }

    /// Present the current back buffer, returning both the swapchain queue's
    /// timeline value and whether an asynchronous capture copy was accepted for
    /// this frame.
    pub fn present_detailed(&mut self, sync_interval: u32) -> Result<PresentResult, String> {
        objc2::rc::autoreleasepool(|_| {
            let want_sync = sync_interval > 0 && !vsync_disabled_by_env();
            {
                let mut st = self.state.lock().unwrap();
                self.apply_display_sync(&mut st, want_sync);
            }
            let r = if !want_sync && self.pthread.is_some() {
                self.present_async()
            } else {
                self.present_sync(sync_interval, want_sync)
            };
            self.aux_since_present = 0;
            if r.is_err() {
                return r;
            }
            self.current = (self.current + 1) % self.buffers.len();
            self.presents += 1;
            r
        })
    }

    /// Sync-0 on-screen present: copy the back buffer into a staging texture
    /// (on `sq` when `PORT_PRESENT_OFF_MAIN=1`, otherwise on `self.queue`) and
    /// hand it to the present thread.
    fn present_async(&mut self) -> Result<PresentResult, String> {
        let (Some(pq), Some(pt)) = (self.pq.as_deref(), self.pthread.as_ref()) else {
            return Err("no present thread".into());
        };
        if !self.async_mode {
            // Back buffers may still be read by vsync'd blits.
            if pq.timeline.completed() < self.last_pv {
                self.queue.wait(&pq.timeline, self.last_pv);
                if let Some(sq) = self.sq.as_deref() {
                    sq.wait(&pq.timeline, self.last_pv);
                }
            }
            self.async_mode = true;
        }
        let n = self.presents + 1;
        let slot = match pt.free_slot() {
            Some(s) => s,
            None => {
                super::encstats::inc(&super::encstats::c::present_drop);
                if self.framegen.is_some() {
                    super::framegen::note_skipped_no_slot();
                }
                // Even when all display staging slots are occupied by the present
                // thread, satisfy a due capture directly on `self.queue` without
                // stalling `Present` on `sq.wait_idle()` / `pq.wait_idle()`.
                if !self.is_capture_due(n) {
                    return Ok(PresentResult {
                        timeline_value: self.queue.flush_timeline(),
                        captured: false,
                        generated_frames: 0,
                    });
                }
                let capture = self.take_capture_request(n).and_then(|req| {
                    prepare_capture(self.active_capture_manager(), req, &self.buffers[self.current], n)
                });
                let Some(cap) = capture else {
                    return Ok(PresentResult {
                        timeline_value: self.queue.flush_timeline(),
                        captured: false,
                        generated_frames: 0,
                    });
                };
                let src = self.buffers[self.current]
                    .texture()
                    .ok_or("back buffer is not a texture")?;
                let mut st = self.state.lock().unwrap();
                let i = st.ring;
                st.ring = (i + 1) % RING;
                let ring_q: &Queue = match st.ring_owner[i] {
                    RingOwner::Main => &self.queue,
                    RingOwner::Stage => self.sq.as_deref().unwrap_or(&self.queue),
                    RingOwner::Present => pq,
                };
                ring_q.timeline.wait_cpu(st.ring_values[i], u64::MAX);
                st.allocs[i].reset();
                if super::device::shader_validation_enabled() {
                    if let Some(fresh) = super::device().and_then(|d| d.dev.newCommandBuffer()) {
                        st.cbs[i] = fresh;
                    }
                }
                let cb = st.cbs[i].clone();
                cb.beginCommandBufferWithAllocator(&st.allocs[i].a);
                let e = cb.computeCommandEncoder().ok_or("compute encoder")?;
                let after_stages = if self.opt_present_blit_narrow {
                    main_queue_present_after_stages(src.usage())
                } else {
                    MTLStages::All
                };
                e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                    after_stages,
                    MTLStages::Blit,
                    MTL4VisibilityOptions::Device,
                );
                cap.encode(&e, src);
                e.endEncoding();
                cb.endCommandBuffer();
                let v = self.submit_present(&self.queue, &cb, Retained::as_ptr(&st.allocs[i].a) as usize);
                st.ring_values[i] = v;
                st.ring_owner[i] = RingOwner::Main;
                self.buf_cap_v[self.current] = v;
                let nb = (self.current + 1) % self.buffers.len();
                if self.buf_cap_v[nb] > self.queue.timeline.completed() {
                    self.queue.wait_with(&self.queue.timeline, self.buf_cap_v[nb], true);
                }
                drop(st);
                cap.submit(self.queue.clone(), v);
                return Ok(PresentResult {
                    timeline_value: v,
                    captured: true,
                    generated_frames: 0,
                });
            }
        };
        let dst = pt.staging(slot).ok_or("no staging texture")?;
        let src = self.buffers[self.current].texture().ok_or("back buffer is not a texture")?;
        let src_linear = self.buf_linear_views[self.current].as_ref().map(|v| &*v.0);
        let mut st = self.state.lock().unwrap();
        let i = st.ring;
        st.ring = (i + 1) % RING;
        let ring_q: &Queue = match st.ring_owner[i] {
            RingOwner::Main => &self.queue,
            RingOwner::Stage => self.sq.as_deref().unwrap_or(&self.queue),
            RingOwner::Present => pq,
        };
        ring_q.timeline.wait_cpu(st.ring_values[i], u64::MAX);
        st.allocs[i].reset();
        if super::device::shader_validation_enabled() {
            if let Some(fresh) = super::device().and_then(|d| d.dev.newCommandBuffer()) {
                st.cbs[i] = fresh;
            }
        }
        let cb = st.cbs[i].clone();
        cb.beginCommandBufferWithAllocator(&st.allocs[i].a);
        let fg_active = self.framegen.is_some();
        let use_sq = self.opt_present_off_main && self.sq.is_some() && !fg_active;
        let after_stages = if self.opt_present_blit_narrow {
            super::encstats::inc(&super::encstats::c::present_blit_narrow);
            if use_sq {
                MTLStages::Blit
            } else {
                main_queue_present_after_stages(src.usage())
            }
        } else {
            MTLStages::All
        };
        let mut fg_gen = 0u32;
        let mut fg_outputs: [Option<super::present_thread::SendTex>; super::framegen::MAX_GENERATED_PER_PRESENT] = [None, None, None];
        let mut fg_prev: Option<super::present_thread::SendTex> = None;
        if let Some(fg) = self.framegen.as_mut() {
            let enc = fg.encode_present(&cb, i, slot, src, src_linear, after_stages)?;
            fg_gen = enc.generated;
            fg_outputs = enc.outputs;
            fg_prev = enc.prev_tex;
        }
        let e = cb.computeCommandEncoder().ok_or("compute encoder")?;
        let blit_after = if fg_active {
            MTLStages::Dispatch | MTLStages::Fragment | MTLStages::Blit
        } else {
            after_stages
        };
        e.barrierAfterQueueStages_beforeStages_visibilityOptions(blit_after, MTLStages::Blit, MTL4VisibilityOptions::Device);
        let keep_views = super::present_thread::blit(&e, src, &dst);
        let mut extra_caps: Vec<PreparedCapture> = Vec::new();
        let mut keep_fg_caps: Vec<super::present_thread::SendTex> = Vec::new();
        let capture = if self.is_capture_due(n) {
            let mgr = self.active_capture_manager().clone();
            self.take_capture_request(n).and_then(|req| {
                let base_path = req.path().to_string();
                let cap = prepare_capture(&mgr, req, &self.buffers[self.current], n)?;
                cap.encode(&e, src);
                if fg_gen > 0 && super::framegen::capture_triplets_enabled() {
                    if let Some(prev) = fg_prev.take() {
                        let preq = mgr.create_scheduled_request(
                            super::framegen::sibling_capture_path(&base_path, "_prev"),
                        );
                        if let Some(pc) = prepare_capture_tex(&mgr, preq, &prev.0, None, n) {
                            pc.encode(&e, &prev.0);
                            extra_caps.push(pc);
                            keep_fg_caps.push(prev);
                        }
                    }
                    for (k, out_opt) in fg_outputs.iter().take(fg_gen as usize).enumerate() {
                        if let Some(out) = out_opt {
                            let oreq = mgr.create_scheduled_request(
                                super::framegen::sibling_capture_path(&base_path, &format!("_fg{k}")),
                            );
                            if let Some(oc) = prepare_capture_tex(&mgr, oreq, &out.0, None, n) {
                                oc.encode(&e, &out.0);
                                extra_caps.push(oc);
                                keep_fg_caps.push(super::present_thread::SendTex(out.0.clone()));
                            }
                        }
                    }
                }
                Some(cap)
            })
        } else {
            None
        };
        e.endEncoding();
        cb.endCommandBuffer();
        if use_sq {
            if let Some(sq) = self.sq.clone() {
                super::encstats::inc(&super::encstats::c::present_sq);
                let vm = self.queue.flush_timeline();
                sq.wait(&self.queue.timeline, vm);
                let sv = self.submit_present(&sq, &cb, Retained::as_ptr(&st.allocs[i].a) as usize);
                if !keep_views.is_empty() {
                    sq.defer_release(Box::new(keep_views));
                }
                st.ring_values[i] = sv;
                st.ring_owner[i] = RingOwner::Stage;
                self.buf_sv[self.current] = sv;
                self.last_sv = sv;
                // Protect the next frame's back buffer if its earlier staging/capture
                // read on `sq` is somehow still in flight.
                let nb = (self.current + 1) % self.buffers.len();
                if self.buf_sv[nb] > sq.timeline.completed() {
                    super::encstats::inc(&super::encstats::c::present_sq_wait);
                    self.queue.wait(&sq.timeline, self.buf_sv[nb]);
                }
                drop(st);
                pt.claim(slot);
                pt.submit(slot, sv, true);
                let captured = if let Some(c) = capture {
                    c.submit(sq, sv);
                    true
                } else {
                    false
                };
                return Ok(PresentResult {
                    timeline_value: vm,
                    captured,
                    generated_frames: 0,
                });
            }
        }
        let v = self.submit_present(&self.queue, &cb, Retained::as_ptr(&st.allocs[i].a) as usize);
        if !keep_views.is_empty() {
            self.queue.defer_release(Box::new(keep_views));
        }
        if !keep_fg_caps.is_empty() {
            self.queue.defer_release(Box::new(keep_fg_caps));
        }
        st.ring_values[i] = v;
        st.ring_owner[i] = RingOwner::Main;
        if capture.is_some() {
            self.buf_cap_v[self.current] = v;
        }
        let nb = (self.current + 1) % self.buffers.len();
        if self.buf_cap_v[nb] > self.queue.timeline.completed() {
            self.queue.wait_with(&self.queue.timeline, self.buf_cap_v[nb], true);
        }
        drop(st);
        pt.claim(slot);
        pt.submit_with_fg(slot, v, false, fg_gen as u8, fg_outputs);
        let captured = if let Some(c) = capture {
            c.submit(self.queue.clone(), v);
            for ec in extra_caps {
                ec.submit(self.queue.clone(), v);
            }
            true
        } else {
            false
        };
        Ok(PresentResult {
            timeline_value: v,
            captured,
            generated_frames: fg_gen,
        })
    }

    // These private encoders can only copy/render the current back buffer
    // to a drawable, private staging texture or fresh capture buffer. The
    // optional linear views come from our own committed buffers. The public
    // buffers vector can change, so verify the actual source at each submit.
    fn submit_present_for(
        q: &Queue,
        cb: &super::queue::MtlCommandBuffer,
        r: &Resource,
        alloc_key: usize,
    ) -> u64 {
        if r.native.is_some() && r.placed_in.is_none() && r.texture().is_some_and(|t| {
            t.heap().is_none() && t.parentTexture().is_none() && t.buffer().is_none()
        }) {
            q.submit_unplaced_present_with_alloc(cb, alloc_key)
        } else {
            q.submit_with_alloc(cb, alloc_key)
        }
    }

    fn submit_present(
        &self,
        q: &Queue,
        cb: &super::queue::MtlCommandBuffer,
        alloc_key: usize,
    ) -> u64 {
        Self::submit_present_for(q, cb, &self.buffers[self.current], alloc_key)
    }

    /// Vsync'd on-screen present (blit on the present queue from this
    /// thread) or offscreen present.
    fn present_sync(&mut self, sync_interval: u32, want_sync: bool) -> Result<PresentResult, String> {
        self.present_sync_with_min_dur(sync_interval, want_sync, None)
    }

    fn present_sync_with_min_dur(
        &mut self,
        sync_interval: u32,
        want_sync: bool,
        override_min_dur: Option<f64>,
    ) -> Result<PresentResult, String> {
        if self.async_mode {
            if let Some(pt) = &self.pthread {
                pt.drain();
            }
            if let Some(sq) = self.sq.as_deref() {
                if sq.timeline.completed() < self.last_sv {
                    self.queue.wait(&sq.timeline, self.last_sv);
                }
            }
            self.async_mode = false;
        }
        let src = self.buffers[self.current].texture().ok_or("back buffer is not a texture")?;
        let src_linear = self.buf_linear_views[self.current].as_ref().map(|v| &*v.0);
        let pq = self.pq.clone();
        let mut st = self.state.lock().unwrap();
        let pres_q: &Queue = pq.as_deref().unwrap_or(&self.queue);
        // On-screen sync present with frame generation: synthesize intermediate
        // frame(s) on `self.queue` and present each to its own drawable on `pq`
        // before acquiring the drawable for the real rendered frame.
        let mut fg_gen = 0u32;
        let mut fg_outputs_keep: [Option<super::present_thread::SendTex>; super::framegen::MAX_GENERATED_PER_PRESENT] = [None, None, None];
        let mut fg_prev_keep: Option<super::present_thread::SendTex> = None;
        let mut fg_vm: Option<u64> = None;
        let mut fg_pq_waited = false;
        let mut fg_onscreen_mult = 1u32;
        if self.layer.is_some() {
            if let (Some(fg), Some(l), Some(pq_ref)) =
                (self.framegen.as_mut(), self.layer.as_ref(), pq.as_deref())
            {
                let fi = st.ring;
                let fq: &Queue = match st.ring_owner[fi] {
                    RingOwner::Main => &self.queue,
                    RingOwner::Stage => self.sq.as_deref().unwrap_or(&self.queue),
                    RingOwner::Present => pres_q,
                };
                fq.timeline.wait_cpu(st.ring_values[fi], u64::MAX);
                st.allocs[fi].reset();
                st.ring = (fi + 1) % RING;
                if super::device::shader_validation_enabled() {
                    if let Some(fresh) = super::device().and_then(|d| d.dev.newCommandBuffer()) {
                        st.cbs[fi] = fresh;
                    }
                }
                let fcb = st.cbs[fi].clone();
                fcb.beginCommandBufferWithAllocator(&st.allocs[fi].a);
                let enc = fg.encode_present(&fcb, fi, 0, src, src_linear, MTLStages::All)?;
                fcb.endCommandBuffer();
                let vm = self.submit_present(&self.queue, &fcb, Retained::as_ptr(&st.allocs[fi].a) as usize);
                st.ring_values[fi] = vm;
                st.ring_owner[fi] = RingOwner::Main;
                fg_vm = Some(vm);
                fg_gen = enc.generated;
                fg_onscreen_mult = fg_gen + 1;
                let sub_dur = if want_sync && fg_gen > 0 {
                    present_min_duration(sync_interval, self.refresh_hz).map(|d| d / fg_onscreen_mult as f64)
                } else {
                    None
                };
                for (k, out_opt) in enc.outputs.into_iter().take(fg_gen as usize).enumerate() {
                    let Some(out_tex) = out_opt else { continue };
                    let pi = st.ring;
                    let pq_wait: &Queue = match st.ring_owner[pi] {
                        RingOwner::Main => &self.queue,
                        RingOwner::Stage => self.sq.as_deref().unwrap_or(&self.queue),
                        RingOwner::Present => pres_q,
                    };
                    pq_wait.timeline.wait_cpu(st.ring_values[pi], u64::MAX);
                    st.allocs[pi].reset();
                    st.ring = (pi + 1) % RING;
                    let Some(fd) = l.0.nextDrawable() else { break };
                    if super::device::shader_validation_enabled() {
                        if let Some(fresh) = super::device().and_then(|d| d.dev.newCommandBuffer()) {
                            st.cbs[pi] = fresh;
                        }
                    }
                    let pcb = st.cbs[pi].clone();
                    pcb.beginCommandBufferWithAllocator(&st.allocs[pi].a);
                    let fdst = fd.texture();
                    let kv = super::present_thread::render_present_pass(
                        &pcb,
                        &out_tex.0,
                        None,
                        &fdst,
                        MTLStages::All,
                        None,
                    )?;
                    pcb.endCommandBuffer();
                    let md: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*fd);
                    if k == 0 {
                        pq_ref.wait(&self.queue.timeline, vm);
                        fg_pq_waited = true;
                    }
                    pq_ref.q.waitForDrawable(md);
                    let pv = pq_ref.submit_unplaced_present_with_alloc(&pcb, Retained::as_ptr(&st.allocs[pi].a) as usize);
                    if !kv.is_empty() {
                        pq_ref.defer_release(Box::new(kv));
                    }
                    #[cfg(target_os = "ios")]
                    let submission = crate::lifecycle::enter();
                    pq_ref.q.signalDrawable(md);
                    if let Some(dur) = sub_dur {
                        md.presentAfterMinimumDuration(dur);
                    } else {
                        md.present();
                    }
                    #[cfg(target_os = "ios")]
                    {
                        crate::lifecycle::presented();
                        drop(submission);
                    }
                    st.ring_values[pi] = pv;
                    st.ring_owner[pi] = RingOwner::Present;
                    self.last_pv = pv;
                    super::encstats::inc(&super::encstats::c::present_pq);
                    fg_outputs_keep[k] = Some(out_tex);
                }
                fg_prev_keep = enc.prev_tex;
            }
        }
        let i = st.ring;
        // Wait for the ring slot's previous submission BEFORE acquiring `nextDrawable()`
        // so a CAMetalDrawable is never held across a CPU timeline wait.
        let ring_q: &Queue = match st.ring_owner[i] {
            RingOwner::Main => &self.queue,
            RingOwner::Stage => self.sq.as_deref().unwrap_or(&self.queue),
            RingOwner::Present => pres_q,
        };
        ring_q.timeline.wait_cpu(st.ring_values[i], u64::MAX);
        st.allocs[i].reset();
        let t_acq = super::encstats::active().then(std::time::Instant::now);
        let drawable = match &self.layer {
            Some(l) => Some(l.0.nextDrawable().ok_or("nextDrawable returned nil")?),
            None => None,
        };
        if let Some(t) = t_acq {
            super::encstats::add(&super::encstats::c::present_acq_us, t.elapsed().as_micros() as u64);
        }
        st.ring = (i + 1) % RING;
        if super::device::shader_validation_enabled() {
            if let Some(fresh) = super::device().and_then(|d| d.dev.newCommandBuffer()) {
                st.cbs[i] = fresh;
            }
        }
        let cb = st.cbs[i].clone();
        cb.beginCommandBufferWithAllocator(&st.allocs[i].a);
        let use_pq = drawable.is_some() && pq.is_some();
        let after_stages = if use_pq && self.opt_present_blit_narrow {
            super::encstats::inc(&super::encstats::c::present_blit_narrow);
            MTLStages::Fragment
        } else {
            MTLStages::All
        };
        let dst_tex = drawable.as_ref().map(|d| d.texture());
        if self.presents == 0 {
            if let Some(dst) = &dst_tex {
                log::info!(
                    target: "d3d",
                    "swapchain first present: src={:?} {}x{}, dst={:?} {}x{}, fb_only={}",
                    src.pixelFormat(),
                    src.width(),
                    src.height(),
                    dst.pixelFormat(),
                    dst.width(),
                    dst.height(),
                    dst.isFramebufferOnly(),
                );
            }
        }
        let n = self.presents + 1;
        if drawable.is_none() {
            if let Some(fg) = self.framegen.as_mut() {
                let enc = fg.encode_present(&cb, i, 0, src, src_linear, MTLStages::All)?;
                fg_gen = enc.generated;
                fg_outputs_keep = enc.outputs;
                fg_prev_keep = enc.prev_tex;
            }
        }
        let keep_views = if let Some(dst) = &dst_tex {
            super::present_thread::render_present_pass(
                &cb,
                src,
                src_linear,
                dst,
                after_stages,
                None,
            )?
        } else {
            Vec::new()
        };
        let mut extra_caps: Vec<PreparedCapture> = Vec::new();
        let mut keep_fg_caps: Vec<super::present_thread::SendTex> = Vec::new();
        let capture = if self.is_capture_due(n) {
            let mgr = self.active_capture_manager().clone();
            if let Some(req) = self.take_capture_request(n) {
                let base_path = req.path().to_string();
                if let Some(cap) = prepare_capture(&mgr, req, &self.buffers[self.current], n) {
                    let e = cb.computeCommandEncoder().ok_or("compute encoder")?;
                    e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                        MTLStages::All,
                        MTLStages::Blit,
                        MTL4VisibilityOptions::Device,
                    );
                    cap.encode(&e, src);
                    if fg_gen > 0 && super::framegen::capture_triplets_enabled() {
                        if let Some(prev) = fg_prev_keep.take() {
                            let preq = mgr.create_scheduled_request(
                                super::framegen::sibling_capture_path(&base_path, "_prev"),
                            );
                            if let Some(pc) = prepare_capture_tex(&mgr, preq, &prev.0, None, n) {
                                pc.encode(&e, &prev.0);
                                extra_caps.push(pc);
                                keep_fg_caps.push(prev);
                            }
                        }
                        for (k, out_opt) in fg_outputs_keep.iter_mut().take(fg_gen as usize).enumerate() {
                            if let Some(out) = out_opt.take() {
                                let oreq = mgr.create_scheduled_request(
                                    super::framegen::sibling_capture_path(&base_path, &format!("_fg{k}")),
                                );
                                if let Some(oc) = prepare_capture_tex(&mgr, oreq, &out.0, None, n) {
                                    oc.encode(&e, &out.0);
                                    extra_caps.push(oc);
                                    keep_fg_caps.push(out);
                                }
                            }
                        }
                    }
                    e.endEncoding();
                    Some(cap)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        cb.endCommandBuffer();
        let (v, pv, owner, cap_queue) = match &drawable {
            Some(drawable) => {
                let md: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&**drawable);
                let pq = pq.as_ref().ok_or("no present queue")?;
                super::encstats::inc(&super::encstats::c::present_pq);
                let vm = fg_vm.unwrap_or_else(|| self.queue.flush_timeline());
                if !fg_pq_waited {
                    pq.wait(&self.queue.timeline, vm);
                }
                pq.q.waitForDrawable(md);
                let pv = self.submit_present(&pq, &cb, Retained::as_ptr(&st.allocs[i].a) as usize);
                if !keep_views.is_empty() {
                    pq.defer_release(Box::new(keep_views));
                }
                if !keep_fg_caps.is_empty() {
                    pq.defer_release(Box::new(keep_fg_caps));
                }
                #[cfg(target_os = "ios")]
                let submission = crate::lifecycle::enter();
                pq.q.signalDrawable(md);
                if let Some(min_dur) = override_min_dur.filter(|d| d.is_finite() && *d > 0.0) {
                    md.presentAfterMinimumDuration(min_dur);
                } else if want_sync {
                    if let Some(min_dur) = present_min_duration(sync_interval, self.refresh_hz) {
                        md.presentAfterMinimumDuration(min_dur / fg_onscreen_mult as f64);
                    } else {
                        md.present();
                    }
                } else {
                    md.present();
                }
                #[cfg(target_os = "ios")]
                {
                    crate::lifecycle::presented();
                    drop(submission);
                }
                self.buf_pv[self.current] = pv;
                self.last_pv = pv;
                // The next frame renders into the next buffer: its
                // previous present's blit/capture must have read it (which also
                // covers `pv` directly when `buffers.len() == 1`).
                let nb = (self.current + 1) % self.buffers.len();
                if self.buf_pv[nb] > pq.timeline.completed() {
                    super::encstats::inc(&super::encstats::c::present_bbwait);
                    self.queue.wait(&pq.timeline, self.buf_pv[nb]);
                }
                (vm, pv, RingOwner::Present, Arc::clone(pq))
            }
            None => {
                let v = self.submit_present(&self.queue, &cb, Retained::as_ptr(&st.allocs[i].a) as usize);
                if !keep_fg_caps.is_empty() {
                    self.queue.defer_release(Box::new(keep_fg_caps));
                }
                if capture.is_some() {
                    self.buf_cap_v[self.current] = v;
                }
                let nb = (self.current + 1) % self.buffers.len();
                if self.buf_cap_v[nb] > self.queue.timeline.completed() {
                    self.queue.wait_with(&self.queue.timeline, self.buf_cap_v[nb], true);
                }
                (v, v, RingOwner::Main, Arc::clone(&self.queue))
            }
        };
        st.ring_values[i] = pv;
        st.ring_owner[i] = owner;
        drop(st);
        let captured = if let Some(c) = capture {
            // Hand off BEFORE offscreen pacing so GPU completion + PNG encoding overlap
            // with any VSync sleep instead of delaying the next frame's phase anchor.
            for ec in extra_caps {
                ec.submit(Arc::clone(&cap_queue), pv);
            }
            c.submit(cap_queue, pv);
            true
        } else {
            false
        };
        if drawable.is_none() {
            // Offscreen: no display to wait on; pace vsync'd presents with sub-ms
            // precision so macOS sleep coalescing does not overshoot or drift.
            self.last_present = Some(if want_sync && sync_interval > 0 {
                pace_offscreen_present(self.last_present, sync_interval, self.refresh_hz)
            } else {
                std::time::Instant::now()
            });
        }
        Ok(PresentResult {
            timeline_value: v,
            captured,
            generated_frames: fg_gen,
        })
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        // Stop the present thread and wait for all queues to go idle before
        // Rust drops `self.buffers`, `self.framegen`, and `self.state` (command allocators).
        drop(self.pthread.take());
        self.queue.wait_idle();
        if let Some(sq) = &self.sq {
            sq.wait_idle();
        }
        if let Some(pq) = &self.pq {
            pq.wait_idle();
        }
        self.framegen = None;
    }
}

/// Staging texture format: the back buffers' own Metal format so `q0`/`sq`
/// executes a pure hardware DMA `copyFromTexture` while `pq` performs the single
/// TBDR fullscreen render pass directly into a `framebufferOnly = true` drawable.
fn staging_format(buffers: &[Arc<Resource>]) -> Result<MTLPixelFormat, String> {
    Ok(buffers.first().and_then(|b| b.texture()).ok_or("back buffer is not a texture")?.pixelFormat())
}

struct RgbaLayerPresenter {
    queue: Queue,
    alloc: CommandAllocator,
    cb: Retained<super::queue::MtlCommandBuffer>,
    upload_tex: Option<(u32, u32, Retained<ProtocolObject<dyn MTLTexture>>)>,
    /// Last `(layer_ptr, width, height, vsync)` configured on the main thread.
    configured_layer: Option<(usize, u32, u32, bool)>,
}
unsafe impl Send for RgbaLayerPresenter {}

fn rgba_layer_presenter() -> Result<&'static Mutex<RgbaLayerPresenter>, String> {
    static PRESENTER: std::sync::OnceLock<Result<Mutex<RgbaLayerPresenter>, String>> =
        std::sync::OnceLock::new();
    PRESENTER
        .get_or_init(|| {
            let d = super::device().ok_or_else(|| "no Metal 4 device".to_string())?;
            let queue = Queue::new(ListType::Direct, "rgba-present")
                .ok_or_else(|| "failed to create rgba-present queue".to_string())?;
            let alloc = CommandAllocator::new(ListType::Direct)
                .ok_or_else(|| "failed to create rgba-present command allocator".to_string())?;
            let cb = d
                .dev
                .newCommandBuffer()
                .ok_or_else(|| "failed to create rgba-present command buffer".to_string())?;
            Ok(Mutex::new(RgbaLayerPresenter {
                queue,
                alloc,
                cb,
                upload_tex: None,
                configured_layer: None,
            }))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Upload a top-down `RGBA8` CPU framebuffer (`width * height * 4` bytes) and
/// present it onto a live `CAMetalLayer` via Metal 4 (`render_present_pass`).
///
/// Used by software-rasterized window surfaces (e.g. `opengl32!wglSwapBuffers`
/// and `gdi32!SwapBuffers`) so rendered frames reach the platform window
/// surface without importing `objc2-metal` outside `d3d12-metal`.
///
/// # Safety
/// `layer_ptr` must be a valid, live `CAMetalLayer*`.
pub unsafe fn present_rgba_to_layer(
    layer_ptr: *mut std::ffi::c_void,
    width: u32,
    height: u32,
    rgba_top_down: &[u8],
    vsync: bool,
    main: MainSync,
) -> Result<(), String> {
    if layer_ptr.is_null() {
        return Err("null CAMetalLayer".into());
    }
    if width == 0 || height == 0 {
        return Err("zero-sized framebuffer".into());
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| "framebuffer row overflow".to_string())?;
    let expected = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| "framebuffer size overflow".to_string())?;
    if rgba_top_down.len() < expected {
        return Err(format!(
            "framebuffer too small: got {} bytes, need {expected}",
            rgba_top_down.len()
        ));
    }

    let d = super::device().ok_or_else(|| "Metal 4 device unavailable".to_string())?;
    let layer = Retained::retain(layer_ptr as *mut CAMetalLayer)
        .map(LayerRef)
        .ok_or_else(|| "failed to retain CAMetalLayer".to_string())?;
    let layer_key = layer_ptr as usize;

    let presenter_mtx = rgba_layer_presenter()?;
    let mut p = presenter_mtx.lock().unwrap_or_else(|e| e.into_inner());
    p.queue.wait_idle();

    let layer_changed = p.configured_layer.map(|(k, _, _, _)| k) != Some(layer_key);
    if p.configured_layer != Some((layer_key, width, height, vsync)) {
        let l = &layer;
        let dev = &d.dev;
        let configured = std::sync::atomic::AtomicBool::new(false);
        let configured_ref = &configured;
        main(Box::new(move || {
            l.0.setDevice(Some(dev));
            l.0.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
            l.0.setFramebufferOnly(true);
            l.0.setMaximumDrawableCount(3);
            #[cfg(target_os = "macos")]
            l.0.setDisplaySyncEnabled(vsync);
            #[cfg(not(target_os = "macos"))]
            let _ = vsync;
            l.0.setDrawableSize(objc2_core_foundation::CGSize {
                width: width as f64,
                height: height as f64,
            });
            if let Err(e) = unsafe { apply_layer_colorspace(&l.0, 0) } {
                log::warn!(target: "d3d", "rgba present: colorspace setup failed: {e}");
            }
            configured_ref.store(true, std::sync::atomic::Ordering::Release);
        }));
        if !configured.load(std::sync::atomic::Ordering::Acquire) {
            return Err("main thread unavailable to configure CAMetalLayer".into());
        }
        if layer_changed {
            p.queue.q.addResidencySet(&layer.0.residencySet());
        }
        p.configured_layer = Some((layer_key, width, height, vsync));
    }

    let need_tex = p
        .upload_tex
        .as_ref()
        .is_none_or(|(tw, th, _)| *tw != width || *th != height);
    if need_tex {
        if let Some((_, _, old)) = p.upload_tex.take() {
            d.remove_resident(ProtocolObject::from_ref(&*old));
        }
        let td = MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA8Unorm,
            width as usize,
            height as usize,
            false,
        );
        td.setStorageMode(MTLStorageMode::Shared);
        td.setUsage(MTLTextureUsage::ShaderRead);
        let tex = d
            .dev
            .newTextureWithDescriptor(&td)
            .ok_or_else(|| "failed to allocate RGBA upload texture".to_string())?;
        tex.setLabel(Some(&objc2_foundation::NSString::from_str(
            "rgba present upload",
        )));
        d.add_resident(ProtocolObject::from_ref(&*tex));
        d.commit_residency();
        p.upload_tex = Some((width, height, tex));
    }

    let upload_tex = p
        .upload_tex
        .as_ref()
        .map(|(_, _, t)| t.clone())
        .ok_or_else(|| "upload texture missing".to_string())?;
    let Some(src_ptr) = std::ptr::NonNull::new(rgba_top_down.as_ptr() as *mut std::ffi::c_void) else {
        return Err("null pixel buffer".into());
    };
    upload_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
        MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: width as usize,
                height: height as usize,
                depth: 1,
            },
        },
        0,
        src_ptr,
        row_bytes,
    );

    objc2::rc::autoreleasepool(|_| {
        let drawable = layer
            .0
            .nextDrawable()
            .ok_or_else(|| "CAMetalLayer nextDrawable returned nil".to_string())?;
        p.alloc.reset();
        if super::device::shader_validation_enabled() {
            if let Some(fresh) = d.dev.newCommandBuffer() {
                p.cb = fresh;
            }
        }
        let cb = p.cb.clone();
        cb.beginCommandBufferWithAllocator(&p.alloc.a);
        let dst_tex = drawable.texture();
        let keep_views = super::present_thread::render_present_pass(
            &cb,
            &upload_tex,
            None,
            &dst_tex,
            MTLStages::All,
            None,
        )?;
        cb.endCommandBuffer();

        let md: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
        p.queue.q.waitForDrawable(md);
        let v = p.queue.submit(&[&cb]);
        if !keep_views.is_empty() {
            p.queue.defer_release(Box::new(keep_views));
        }
        #[cfg(target_os = "ios")]
        let submission = crate::lifecycle::enter();
        p.queue.q.signalDrawable(md);
        md.present();
        #[cfg(target_os = "ios")]
        {
            crate::lifecycle::presented();
            drop(submission);
        }
        p.queue.timeline.wait_cpu(v, u64::MAX);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::cmdlist::{CommandList, TargetView};
    use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};
    use std::sync::atomic::Ordering::Relaxed;

    #[test]
    fn present_off_main_offloads_staging_blit_to_sq_and_preserves_pixels_across_resize_on_gpu() {
        if std::env::var_os("PORT_PRESENT_OFF_MAIN").is_none()
            && std::env::var_os("AW2_PRESENT_OFF_MAIN").is_none()
        {
            assert!(!super::present_off_main(), "PORT_PRESENT_OFF_MAIN must default OFF");
        }
        if super::super::device().is_none() {
            return;
        }
        let q0 = Arc::new(Queue::new(ListType::Direct, "g32 main q0").unwrap());
        let layer = CAMetalLayer::new();
        let layer_ptr = Retained::as_ptr(&layer) as *mut std::ffi::c_void;
        let mut sc = unsafe {
            Swapchain::new(layer_ptr, q0.clone(), 8, 8, 28, 2, &|f| f()).unwrap()
        };
        sc.opt_present_off_main = true;
        assert!(sc.sq.is_some());

        // Clear backbuffer 0 to bright green on `q0`.
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        let rtv0 = TargetView::rtv(&sc.buffers[0], None).unwrap();
        cl.begin(&alloc).unwrap();
        unsafe { cl.clear_rtv(&rtv0, [0.0, 1.0, 0.0, 1.0], &[]).unwrap() };
        cl.close().unwrap();
        let vm1 = q0.submit(&[&cl.cb]);

        let sq_cnt0 = super::super::encstats::c::present_sq.load(Relaxed);
        let ret_v = sc.present_async().unwrap().timeline_value;
        sc.current = (sc.current + 1) % sc.buffers.len();
        sc.presents += 1;

        assert_eq!(ret_v, vm1, "present_async on sq must return q0's last_submitted value");
        assert_eq!(q0.last_submitted(), vm1, "present_async must NOT commit onto q0");
        assert!(super::super::encstats::c::present_sq.load(Relaxed) > sq_cnt0);
        let sq = sc.sq.as_ref().unwrap().clone();
        assert!(sq.last_submitted() >= 1);

        // Drain the present thread and read back `staging(0)` on `q0` after waiting on `sq.timeline`.
        sc.pthread.as_ref().unwrap().drain();
        let staged = sc.pthread.as_ref().unwrap().staging(0).unwrap();
        let rb_desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 256 * 8,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let rb = Resource::new_committed(
            &rb_desc,
            &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
            MTLTextureUsage::empty(),
            "g32 staged rb",
        )
        .unwrap();
        let alloc2 = CommandAllocator::new(ListType::Direct).unwrap();
        let cb2 = super::super::device().unwrap().dev.newCommandBuffer().unwrap();
        cb2.beginCommandBufferWithAllocator(&alloc2.a);
        let enc = cb2.computeCommandEncoder().unwrap();
        enc.barrierAfterQueueStages_beforeStages_visibilityOptions(
            MTLStages::All,
            MTLStages::Blit,
            MTL4VisibilityOptions::Device,
        );
        unsafe {
            enc.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                &staged,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize { width: 8, height: 8, depth: 1 },
                rb.buffer().unwrap(),
                0,
                256,
                256 * 8,
            );
        }
        enc.endEncoding();
        cb2.endCommandBuffer();
        q0.wait(&sq.timeline, sc.last_sv);
        q0.submit(&[&cb2]);
        q0.wait_idle();

        let px0 = unsafe { *(rb.buffer().unwrap().contents().as_ptr() as *const u32) };
        assert_eq!(px0, 0xff00_ff00, "staging texture on sq must contain green backbuffer pixels");

        // Verify `resize` drains `pt` + `sq` cleanly and resets `buf_sv`/`last_sv`.
        sc.resize(16, 16, 28, 2, &|f| f()).unwrap();
        assert_eq!(sc.last_sv, 0);
        assert_eq!(sc.buf_sv, vec![0, 0]);
        let rtv_resized = TargetView::rtv(&sc.buffers[0], None).unwrap();
        alloc.reset();
        cl.begin(&alloc).unwrap();
        unsafe { cl.clear_rtv(&rtv_resized, [1.0, 0.0, 0.0, 1.0], &[]).unwrap() };
        cl.close().unwrap();
        let vm2 = q0.submit(&[&cl.cb]);
        let ret_v2 = sc.present_async().unwrap().timeline_value;
        assert_eq!(ret_v2, vm2);
        sc.pthread.as_ref().unwrap().drain();
    }

    #[test]
    fn submit_coalesce_preserves_nonblack_swapchain_present_and_sq_timeline_on_gpu() {
        if super::super::device().is_none() {
            return;
        }
        let q0 = Arc::new(Queue::new(ListType::Direct, "g35 coalesce q0").unwrap());
        q0.set_submit_coalesce(true);
        let layer = CAMetalLayer::new();
        let layer_ptr = Retained::as_ptr(&layer) as *mut std::ffi::c_void;
        let mut sc = unsafe {
            Swapchain::new(layer_ptr, q0.clone(), 8, 8, 28, 2, &|f| f()).unwrap()
        };
        sc.opt_present_off_main = true;
        // Simulate process-wide `AW2_SUBMIT_COALESCE=1` across all Direct queues (`q0`, `sq`, `pq`).
        if let Some(sq) = &sc.sq {
            sq.set_submit_coalesce(true);
        }
        if let Some(pq) = &sc.pq {
            pq.set_submit_coalesce(true);
        }

        // Submit backbuffer 0 green clear via `submit_d3d_lists` (`ExecuteCommandLists` path).
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        let rtv0 = TargetView::rtv(&sc.buffers[0], None).unwrap();
        cl.begin(&alloc).unwrap();
        unsafe { cl.clear_rtv(&rtv0, [0.0, 1.0, 0.0, 1.0], &[]).unwrap() };
        cl.close().unwrap();
        assert_eq!(
            q0.submit_d3d_lists(&[&cl.cb], Vec::new()),
            0,
            "D3D12 ExecuteCommandLists on q0 must coalesce lazily before Present"
        );

        let ret_v = sc.present_async().unwrap().timeline_value;
        sc.current = (sc.current + 1) % sc.buffers.len();
        sc.presents += 1;

        assert!(ret_v >= 1, "present_async must flush q0.last_submitted() to >= 1");
        assert!(sc.last_sv >= 1, "sq.submit must eagerly signal sq.timeline >= 1 (regression fix for g34_C black%=100%)");
        let sq = sc.sq.as_ref().unwrap().clone();
        sq.timeline.wait_cpu(sc.last_sv, u64::MAX);
        sc.pthread.as_ref().unwrap().drain();

        let staged = sc.pthread.as_ref().unwrap().staging(0).unwrap();
        let rb_desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 256 * 8,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let rb = Resource::new_committed(
            &rb_desc,
            &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
            MTLTextureUsage::empty(),
            "g35 coalesce staged rb",
        )
        .unwrap();
        let alloc2 = CommandAllocator::new(ListType::Direct).unwrap();
        let cb2 = super::super::device().unwrap().dev.newCommandBuffer().unwrap();
        cb2.beginCommandBufferWithAllocator(&alloc2.a);
        let enc = cb2.computeCommandEncoder().unwrap();
        enc.barrierAfterQueueStages_beforeStages_visibilityOptions(
            MTLStages::All,
            MTLStages::Blit,
            MTL4VisibilityOptions::Device,
        );
        unsafe {
            enc.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                &staged,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize { width: 8, height: 8, depth: 1 },
                rb.buffer().unwrap(),
                0,
                256,
                256 * 8,
            );
        }
        enc.endEncoding();
        cb2.endCommandBuffer();
        q0.wait(&sq.timeline, sc.last_sv);
        let read_v = q0.submit(&[&cb2]);
        assert!(read_v > ret_v);
        q0.wait_idle();

        let px0 = unsafe { *(rb.buffer().unwrap().contents().as_ptr() as *const u32) };
        assert_eq!(px0, 0xff00_ff00, "staging texture after coalesced q0 + eager sq must be green (0% black)");
    }

    #[test]
    fn present_blit_narrow_narrows_sq_and_pq_while_preserving_main_queue_guard_on_gpu() {
        if std::env::var_os("PORT_PRESENT_BLIT_NARROW").is_none()
            && std::env::var_os("AW2_PRESENT_BLIT_NARROW").is_none()
        {
            assert!(super::present_blit_narrow(), "PORT_PRESENT_BLIT_NARROW must default ON");
        }
        if super::super::device().is_none() {
            return;
        }
        let q0 = Arc::new(Queue::new(ListType::Direct, "g36 narrow q0").unwrap());
        let layer = CAMetalLayer::new();
        let layer_ptr = Retained::as_ptr(&layer) as *mut std::ffi::c_void;
        let mut sc = unsafe {
            Swapchain::new(layer_ptr, q0.clone(), 8, 8, 28, 2, &|f| f()).unwrap()
        };
        sc.opt_present_off_main = true;
        sc.opt_present_blit_narrow = true;
        sc.pthread.as_ref().unwrap().set_present_blit_narrow(true);

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        let rtv0 = TargetView::rtv(&sc.buffers[0], None).unwrap();
        cl.begin(&alloc).unwrap();
        unsafe { cl.clear_rtv(&rtv0, [0.0, 1.0, 0.0, 1.0], &[]).unwrap() };
        cl.close().unwrap();
        let _ = q0.submit_d3d_lists(&[&cl.cb], Vec::new());

        let narrow0 = super::super::encstats::c::present_blit_narrow.load(Relaxed);
        let ret_v = sc.present_async().unwrap().timeline_value;
        assert!(ret_v >= 1);
        sc.pthread.as_ref().unwrap().drain();
        let narrow1 = super::super::encstats::c::present_blit_narrow.load(Relaxed);
        assert!(
            narrow1 >= narrow0 + 1,
            "present_async on sq (+ pq present_one) must use narrow Blit -> Blit queue barrier"
        );

        let sq = sc.sq.as_ref().unwrap().clone();
        let staged = sc.pthread.as_ref().unwrap().staging(0).unwrap();
        let rb_desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 256 * 8,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let rb = Resource::new_committed(
            &rb_desc,
            &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
            MTLTextureUsage::empty(),
            "g36 narrow staged rb",
        )
        .unwrap();
        let alloc2 = CommandAllocator::new(ListType::Direct).unwrap();
        let cb2 = super::super::device().unwrap().dev.newCommandBuffer().unwrap();
        cb2.beginCommandBufferWithAllocator(&alloc2.a);
        let enc = cb2.computeCommandEncoder().unwrap();
        enc.barrierAfterQueueStages_beforeStages_visibilityOptions(
            MTLStages::All,
            MTLStages::Blit,
            MTL4VisibilityOptions::Device,
        );
        unsafe {
            enc.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                &staged,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize { width: 8, height: 8, depth: 1 },
                rb.buffer().unwrap(),
                0,
                256,
                256 * 8,
            );
        }
        enc.endEncoding();
        cb2.endCommandBuffer();
        q0.wait(&sq.timeline, sc.last_sv);
        q0.submit(&[&cb2]);
        q0.wait_idle();
        let px0 = unsafe { *(rb.buffer().unwrap().contents().as_ptr() as *const u32) };
        assert_eq!(px0, 0xff00_ff00, "narrow Blit -> Blit on sq must preserve green pixels");

        // Main-queue sync-0 staging (`opt_present_off_main = false`, default):
        // narrows to `Fragment | Blit` (plus `Dispatch` if `ShaderWrite` is set)
        // when `opt_present_blit_narrow = true`, and preserves `MTLStages::All` when
        // `opt_present_blit_narrow = false` or on offscreen `present_sync`.
        assert_eq!(
            super::main_queue_present_after_stages(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead),
            MTLStages::Fragment | MTLStages::Blit
        );
        assert_eq!(
            super::main_queue_present_after_stages(
                MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite
            ),
            MTLStages::Fragment | MTLStages::Blit | MTLStages::Dispatch
        );

        sc.current = 1;
        sc.presents += 1;
        sc.opt_present_off_main = false;
        sc.opt_present_blit_narrow = true;
        sc.pthread.as_ref().unwrap().set_present_blit_narrow(false);
        let rtv1 = TargetView::rtv(&sc.buffers[1], None).unwrap();
        alloc.reset();
        cl.begin(&alloc).unwrap();
        unsafe { cl.clear_rtv(&rtv1, [1.0, 0.0, 0.0, 1.0], &[]).unwrap() };
        cl.close().unwrap();
        let _ = q0.submit_d3d_lists(&[&cl.cb], Vec::new());

        let narrow_before_q0 = super::super::encstats::c::present_blit_narrow.load(Relaxed);
        let _ = sc.present_async().unwrap();
        sc.pthread.as_ref().unwrap().drain();
        assert_eq!(
            super::super::encstats::c::present_blit_narrow.load(Relaxed),
            narrow_before_q0 + 1,
            "main-queue sync-0 staging blit must use narrowed Fragment|Blit -> Blit when opt_present_blit_narrow=true"
        );

        sc.opt_present_blit_narrow = false;
        let narrow_before_q0_off = super::super::encstats::c::present_blit_narrow.load(Relaxed);
        let _ = sc.present_async().unwrap();
        sc.pthread.as_ref().unwrap().drain();
        assert_eq!(
            super::super::encstats::c::present_blit_narrow.load(Relaxed),
            narrow_before_q0_off,
            "main-queue fallback must keep MTLStages::All -> MTLStages::Blit when opt_present_blit_narrow=false"
        );

        let mut offscreen = unsafe {
            Swapchain::new(std::ptr::null_mut(), q0.clone(), 8, 8, 28, 2, &|f| f()).unwrap()
        };
        offscreen.opt_present_blit_narrow = true;
        let narrow_before_offscreen = super::super::encstats::c::present_blit_narrow.load(Relaxed);
        offscreen.present_sync(0, false).unwrap();
        q0.wait_idle();
        assert_eq!(
            super::super::encstats::c::present_blit_narrow.load(Relaxed),
            narrow_before_offscreen,
            "offscreen present_sync on q0 must keep MTLStages::All -> MTLStages::Blit"
        );
    }

    #[test]
    fn present_blit_swizzles_rgba8_to_bgra8_and_srgb_without_channel_swap_on_gpu() {
        let Some(d) = super::super::device() else { return };
        let q = Arc::new(Queue::new(ListType::Direct, "present swizzle test").unwrap());

        for (src_fmt, dst_fmt, rgba_bytes) in [
            (MTLPixelFormat::RGBA8Unorm, MTLPixelFormat::BGRA8Unorm, [0xFFu8, 0x40, 0x10, 0xFF]),
            (MTLPixelFormat::RGBA8Unorm_sRGB, MTLPixelFormat::BGRA8Unorm_sRGB, [0xCCu8, 0x55, 0x22, 0xFF]),
        ] {
            let src_td = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(src_fmt, 4, 4, false)
            };
            src_td.setStorageMode(MTLStorageMode::Shared);
            src_td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::PixelFormatView);
            let src = d.dev.newTextureWithDescriptor(&src_td).unwrap();

            let dst_td = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(dst_fmt, 4, 4, false)
            };
            dst_td.setStorageMode(MTLStorageMode::Shared);
            dst_td.setUsage(
                if dst_fmt == MTLPixelFormat::BGRA8Unorm_sRGB {
                    MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead | MTLTextureUsage::PixelFormatView
                } else {
                    MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite | MTLTextureUsage::PixelFormatView
                },
            );
            let dst = d.dev.newTextureWithDescriptor(&dst_td).unwrap();

            // Fill source with 4x4 copies of `rgba_bytes` = [R, G, B, A].
            let src_pixels: Vec<u8> = rgba_bytes.iter().copied().cycle().take(4 * 4 * 4).collect();
            unsafe {
                src.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                    MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 4, height: 4, depth: 1 } },
                    0,
                    std::ptr::NonNull::new(src_pixels.as_ptr() as *mut std::ffi::c_void).unwrap(),
                    16,
                );
            }

            d.add_resident(ProtocolObject::from_ref(&*src));
            d.add_resident(ProtocolObject::from_ref(&*dst));
            d.commit_residency();

            assert!(super::super::present_thread::needs_compute_blit(&src, &dst));

            let alloc = CommandAllocator::new(ListType::Direct).unwrap();
            let cb = d.dev.newCommandBuffer().unwrap();
            cb.beginCommandBufferWithAllocator(&alloc.a);
            let enc = cb.computeCommandEncoder().unwrap();
            let keep = super::super::present_thread::blit(&enc, &src, &dst);
            enc.endEncoding();
            cb.endCommandBuffer();

            q.submit(&[&cb]);
            if !keep.is_empty() {
                q.defer_release(Box::new(keep));
            }
            q.wait_idle();

            let mut out = [0u8; 4 * 4 * 4];
            unsafe {
                dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    std::ptr::NonNull::new(out.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
                    16,
                    MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 4, height: 4, depth: 1 } },
                    0,
                );
            }
            // BGRA8 memory order must be [B, G, R, A] (swizzled from [R, G, B, A]).
            let expect_bgra = [rgba_bytes[2], rgba_bytes[1], rgba_bytes[0], rgba_bytes[3]];
            for px in 0..16 {
                assert_eq!(
                    &out[px * 4..px * 4 + 4],
                    &expect_bgra,
                    "present blit {:?} -> {:?} pixel {px} must preserve R/G/B channels without swap",
                    src_fmt,
                    dst_fmt
                );
            }

            d.remove_resident(ProtocolObject::from_ref(&*src));
            d.remove_resident(ProtocolObject::from_ref(&*dst));
        }
    }

    #[test]
    fn present_blit_converts_rgb10a2_to_bgra8_on_gpu() {
        let Some(d) = super::super::device() else { return };
        let q = Arc::new(Queue::new(ListType::Direct, "present rgb10a2 test").unwrap());

        let src_td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGB10A2Unorm,
                4,
                4,
                false,
            )
        };
        src_td.setStorageMode(MTLStorageMode::Shared);
        src_td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::PixelFormatView);
        let src = d.dev.newTextureWithDescriptor(&src_td).unwrap();

        let dst_td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                4,
                4,
                false,
            )
        };
        dst_td.setStorageMode(MTLStorageMode::Shared);
        dst_td.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        let dst = d.dev.newTextureWithDescriptor(&dst_td).unwrap();

        // Pack RGB10A2: R=1023 (~1.0 -> 0xFF), G=512 (~0.5 -> 0x80), B=256 (~0.25 -> 0x40), A=3 (1.0 -> 0xFF).
        let packed: u32 = 1023u32 | (512u32 << 10) | (256u32 << 20) | (3u32 << 30);
        let src_pixels: Vec<u8> = (0..16).flat_map(|_| packed.to_le_bytes()).collect();
        unsafe {
            src.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 4, height: 4, depth: 1 } },
                0,
                std::ptr::NonNull::new(src_pixels.as_ptr() as *mut std::ffi::c_void).unwrap(),
                16,
            );
        }

        d.add_resident(ProtocolObject::from_ref(&*src));
        d.add_resident(ProtocolObject::from_ref(&*dst));
        d.commit_residency();

        assert!(super::super::present_thread::needs_compute_blit(&src, &dst));

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let cb = d.dev.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&alloc.a);
        let enc = cb.computeCommandEncoder().unwrap();
        let keep = super::super::present_thread::blit(&enc, &src, &dst);
        enc.endEncoding();
        cb.endCommandBuffer();

        q.submit(&[&cb]);
        if !keep.is_empty() {
            q.defer_release(Box::new(keep));
        }
        q.wait_idle();

        let mut out = [0u8; 4 * 4 * 4];
        unsafe {
            dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(out.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
                16,
                MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 4, height: 4, depth: 1 } },
                0,
            );
        }
        for px in 0..16 {
            let b = out[px * 4];
            let g = out[px * 4 + 1];
            let r = out[px * 4 + 2];
            let a = out[px * 4 + 3];
            assert_eq!(r, 0xFF, "pixel {px} R");
            assert!((g as i32 - 0x80).abs() <= 1, "pixel {px} G={g:#x}");
            assert!((b as i32 - 0x40).abs() <= 1, "pixel {px} B={b:#x}");
            assert_eq!(a, 0xFF, "pixel {px} A");
        }

        d.remove_resident(ProtocolObject::from_ref(&*src));
        d.remove_resident(ProtocolObject::from_ref(&*dst));
    }

    #[test]
    fn present_blit_scales_and_centers_mismatched_sizes_on_gpu() {
        let Some(d) = super::super::device() else { return };
        let q = Arc::new(Queue::new(ListType::Direct, "present scale test").unwrap());

        // 4x2 RGB10A2Unorm back buffer -> 8x8 BGRA8Unorm drawable.
        // Aspect-preserving centered fit maps 4x2 into the centered 8x4 band (y in 2..6),
        // with opaque black letterbox bars at y in 0..2 and y in 6..8.
        let src_td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGB10A2Unorm,
                4,
                2,
                false,
            )
        };
        src_td.setStorageMode(MTLStorageMode::Shared);
        src_td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::PixelFormatView);
        let src = d.dev.newTextureWithDescriptor(&src_td).unwrap();

        let dst_td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                8,
                8,
                false,
            )
        };
        dst_td.setStorageMode(MTLStorageMode::Shared);
        dst_td.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        let dst = d.dev.newTextureWithDescriptor(&dst_td).unwrap();

        // Fill source with solid orange-ish color: R=1.0, G=0.5, B=0.25, A=1.0.
        let packed: u32 = 1023u32 | (512u32 << 10) | (256u32 << 20) | (3u32 << 30);
        let src_pixels: Vec<u8> = (0..8).flat_map(|_| packed.to_le_bytes()).collect();
        unsafe {
            src.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 4, height: 2, depth: 1 } },
                0,
                std::ptr::NonNull::new(src_pixels.as_ptr() as *mut std::ffi::c_void).unwrap(),
                16,
            );
        }
        // Pre-fill dst with non-zero sentinel bytes to verify letterbox margins are cleared to black.
        let sentinel = vec![0x77u8; 8 * 8 * 4];
        unsafe {
            dst.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 8, height: 8, depth: 1 } },
                0,
                std::ptr::NonNull::new(sentinel.as_ptr() as *mut std::ffi::c_void).unwrap(),
                32,
            );
        }

        d.add_resident(ProtocolObject::from_ref(&*src));
        d.add_resident(ProtocolObject::from_ref(&*dst));
        d.commit_residency();

        assert!(super::super::present_thread::needs_compute_blit(&src, &dst));

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let cb = d.dev.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&alloc.a);
        let enc = cb.computeCommandEncoder().unwrap();
        let keep = super::super::present_thread::blit(&enc, &src, &dst);
        enc.endEncoding();
        cb.endCommandBuffer();

        q.submit(&[&cb]);
        if !keep.is_empty() {
            q.defer_release(Box::new(keep));
        }
        q.wait_idle();

        let mut out = [0u8; 8 * 8 * 4];
        unsafe {
            dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(out.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
                32,
                MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 8, height: 8, depth: 1 } },
                0,
            );
        }
        for y in 0..8usize {
            for x in 0..8usize {
                let off = (y * 8 + x) * 4;
                let (b, g, r, a) = (out[off], out[off + 1], out[off + 2], out[off + 3]);
                if (2..6).contains(&y) {
                    assert_eq!(r, 0xFF, "center ({x},{y}) R");
                    assert!((g as i32 - 0x80).abs() <= 1, "center ({x},{y}) G={g:#x}");
                    assert!((b as i32 - 0x40).abs() <= 1, "center ({x},{y}) B={b:#x}");
                    assert_eq!(a, 0xFF, "center ({x},{y}) A");
                } else {
                    assert_eq!((r, g, b, a), (0, 0, 0, 0xFF), "letterbox ({x},{y}) must be opaque black");
                }
            }
        }

        d.remove_resident(ProtocolObject::from_ref(&*src));
        d.remove_resident(ProtocolObject::from_ref(&*dst));
    }

    #[test]
    fn dxgi_color_space_mapping_and_cametallayer_application() {
        assert_eq!(default_color_space_for_format(24), 0); // R10G10B10A2_UNORM -> sRGB
        assert_eq!(default_color_space_for_format(28), 0); // R8G8B8A8_UNORM -> sRGB
        assert_eq!(default_color_space_for_format(10), 1); // R16G16B16A16_FLOAT -> scRGB linear

        assert!(color_space_supported(0));
        assert!(color_space_supported(1));
        assert!(color_space_supported(10));
        assert!(color_space_supported(12));
        assert!(color_space_supported(17));
        assert!(!color_space_supported(999));

        assert!(!dxgi_color_space_spec(0).unwrap().edr);
        assert!(dxgi_color_space_spec(1).unwrap().edr);
        assert!(dxgi_color_space_spec(12).unwrap().edr);

        // Apply real CoreGraphics color spaces onto a live CAMetalLayer and verify
        // colorspace becomes non-nil and wantsExtendedDynamicRangeContent toggles cleanly.
        let layer = CAMetalLayer::new();
        let sdr = unsafe { apply_layer_colorspace(&layer, 0) }.unwrap();
        assert_eq!(sdr.name, "kCGColorSpaceSRGB");
        let cs_ptr: *const CgColorSpace = unsafe { objc2::msg_send![&*layer, colorspace] };
        assert!(!cs_ptr.is_null(), "CAMetalLayer.colorspace must be non-nil for SDR sRGB");
        let edr: bool = unsafe { objc2::msg_send![&*layer, wantsExtendedDynamicRangeContent] };
        assert!(!edr);

        let hdr = unsafe { apply_layer_colorspace(&layer, 12) }.unwrap();
        assert_eq!(hdr.name, "kCGColorSpaceITUR_2100_PQ");
        let cs_ptr2: *const CgColorSpace = unsafe { objc2::msg_send![&*layer, colorspace] };
        assert!(!cs_ptr2.is_null());
        let edr2: bool = unsafe { objc2::msg_send![&*layer, wantsExtendedDynamicRangeContent] };
        assert!(edr2, "HDR10 PQ must enable wantsExtendedDynamicRangeContent");

        let scrgb = unsafe { apply_layer_colorspace(&layer, 1) }.unwrap();
        assert_eq!(scrgb.name, "kCGColorSpaceExtendedLinearSRGB");
        let edr3: bool = unsafe { objc2::msg_send![&*layer, wantsExtendedDynamicRangeContent] };
        assert!(edr3, "linear scRGB must enable wantsExtendedDynamicRangeContent");

        assert!(unsafe { apply_layer_colorspace(&layer, 999) }.is_err());
    }

    #[test]
    fn present_blit_preserves_srgb_bytes_on_srgb_to_unorm_gpu() {
        let Some(d) = super::super::device() else { return };
        let q = Arc::new(Queue::new(ListType::Direct, "present srgb->unorm test").unwrap());

        let src_td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA8Unorm_sRGB,
                4,
                4,
                false,
            )
        };
        src_td.setStorageMode(MTLStorageMode::Shared);
        src_td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::PixelFormatView);
        let src = d.dev.newTextureWithDescriptor(&src_td).unwrap();

        let dst_td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                4,
                4,
                false,
            )
        };
        dst_td.setStorageMode(MTLStorageMode::Shared);
        dst_td.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        let dst = d.dev.newTextureWithDescriptor(&dst_td).unwrap();

        // Mid-grey sRGB byte 0x80 (~0.502 encoded; ~0.216 if erroneously linearized!).
        let px: [u8; 4] = [0x80, 0x40, 0xC0, 0xFF];
        let src_bytes: Vec<u8> = (0..16).flat_map(|_| px).collect();
        unsafe {
            src.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 4, height: 4, depth: 1 } },
                0,
                std::ptr::NonNull::new(src_bytes.as_ptr() as *mut std::ffi::c_void).unwrap(),
                16,
            );
        }

        d.add_resident(ProtocolObject::from_ref(&*src));
        d.add_resident(ProtocolObject::from_ref(&*dst));
        d.commit_residency();

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let cb = d.dev.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&alloc.a);
        let enc = cb.computeCommandEncoder().unwrap();
        let keep = super::super::present_thread::blit(&enc, &src, &dst);
        enc.endEncoding();
        cb.endCommandBuffer();
        q.submit(&[&cb]);
        if !keep.is_empty() {
            q.defer_release(Box::new(keep));
        }
        q.wait_idle();

        let mut out = [0u8; 16 * 4];
        unsafe {
            dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(out.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
                16,
                MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 4, height: 4, depth: 1 } },
                0,
            );
        }
        // BGRA byte order must preserve raw sRGB-encoded values [B=0xC0, G=0x40, R=0x80, A=0xFF]
        // without double-gamma darkening (which would crush 0x80 down to ~0x37).
        for p in out.chunks_exact(4) {
            assert_eq!(p, &[0xC0, 0x40, 0x80, 0xFF]);
        }

        d.remove_resident(ProtocolObject::from_ref(&*src));
        d.remove_resident(ProtocolObject::from_ref(&*dst));
    }

    #[test]
    fn port_vsync_precedence_canonical_beats_alias() {
        let _lock = super::super::env_test_lock();
        let prev_p = std::env::var_os("PORT_VSYNC");
        let prev_a = std::env::var_os("AW2_VSYNC");
        struct Restore(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("PORT_VSYNC", v),
                    None => std::env::remove_var("PORT_VSYNC"),
                }
                match &self.1 {
                    Some(v) => std::env::set_var("AW2_VSYNC", v),
                    None => std::env::remove_var("AW2_VSYNC"),
                }
            }
        }
        let _restore = Restore(prev_p, prev_a);

        std::env::remove_var("PORT_VSYNC");
        std::env::remove_var("AW2_VSYNC");
        assert!(!vsync_disabled_from_env(), "VSync must default to enabled");

        // Legacy alias still disables VSync.
        std::env::set_var("AW2_VSYNC", "0");
        assert!(vsync_disabled_from_env());

        // Canonical overrides alias in both directions.
        std::env::set_var("PORT_VSYNC", "1");
        assert!(!vsync_disabled_from_env(), "PORT_VSYNC=1 must beat AW2_VSYNC=0");

        std::env::set_var("AW2_VSYNC", "1");
        std::env::set_var("PORT_VSYNC", "off");
        assert!(vsync_disabled_from_env(), "PORT_VSYNC=off must beat AW2_VSYNC=1");

        // Empty canonical falls back to alias.
        std::env::set_var("PORT_VSYNC", "");
        std::env::set_var("AW2_VSYNC", "false");
        assert!(vsync_disabled_from_env());
    }

    #[test]
    fn present_min_duration_computes_promotion_60hz_and_clamps_sync_interval() {
        assert_eq!(present_min_duration(0, 120), None);
        assert_eq!(present_min_duration(1, 120), None);
        let d2_120 = present_min_duration(2, 120).expect("sync_interval=2 must set min duration");
        assert!((d2_120 - (1.0 / 60.0)).abs() < 1e-9, "2/120 Hz must equal 1/60 s, got {d2_120}");
        let d3_120 = present_min_duration(3, 120).unwrap();
        assert!((d3_120 - (3.0 / 120.0)).abs() < 1e-9);
        let d4_120 = present_min_duration(4, 120).unwrap();
        assert!((d4_120 - (1.0 / 30.0)).abs() < 1e-9);
        assert_eq!(present_min_duration(8, 120), Some(4.0 / 120.0));
        let d2_60 = present_min_duration(2, 60).unwrap();
        assert!((d2_60 - (1.0 / 30.0)).abs() < 1e-9);
    }

    #[test]
    fn present_aux_resource_updates_display_sync_and_aux_counter_on_gpu() {
        if super::super::device().is_none() {
            return;
        }
        let q0 = Arc::new(Queue::new(ListType::Direct, "aux present test q").unwrap());
        let layer = CAMetalLayer::new();
        layer.setDrawableSize(objc2_core_foundation::CGSize::new(8.0, 8.0));
        let layer_ptr = Retained::as_ptr(&layer) as *mut std::ffi::c_void;
        let mut sc = unsafe { Swapchain::new(layer_ptr, q0, 8, 8, 28, 2, &|f| f()).unwrap() };
        let aux = Arc::clone(&sc.buffers[0]);
        let before = sc.current_buffer_index();

        // Paced aux present enables displaySyncEnabled on macOS without advancing `current`.
        sc.present_aux_resource(&aux, Some(0.014)).unwrap();
        assert_eq!(sc.current_buffer_index(), before);
        assert_eq!(sc.aux_since_present, 1);
        #[cfg(target_os = "macos")]
        assert!(layer.displaySyncEnabled());

        // Real paced present advances `current` and resets `aux_since_present`.
        sc.present_detailed_paced(0, Some(0.014)).unwrap();
        assert_eq!(sc.current_buffer_index(), (before + 1) % 2);
        assert_eq!(sc.aux_since_present, 0);

        // Unpaced FIFO sentinel (`1e-6`) releases `displaySyncEnabled` when `sync_interval == 0`.
        sc.present_aux_resource(&aux, None).unwrap();
        sc.present_detailed_paced(0, Some(1e-6)).unwrap();
        assert_eq!(sc.aux_since_present, 0);
        #[cfg(target_os = "macos")]
        assert!(!layer.displaySyncEnabled());

        let sched = super::super::capture::CaptureSchedule {
            base: "out/f".into(),
            ranges: vec![10..=10],
        };
        assert_eq!(sched.path_for_suffix(10, "gen2"), "out/f_10_gen2.png");
    }

    #[test]
    fn render_present_pass_swizzles_rgba8_srgb_and_scales_into_framebuffer_only_layer_on_gpu() {
        let Some(d) = super::super::device() else { return };
        let q0 = Arc::new(Queue::new(ListType::Direct, "render present test q0").unwrap());
        let layer = CAMetalLayer::new();
        let layer_ptr = Retained::as_ptr(&layer) as *mut std::ffi::c_void;
        let mut sc = unsafe { Swapchain::new(layer_ptr, q0.clone(), 8, 8, 28, 2, &|f| f()).unwrap() };
        assert!(layer.framebufferOnly(), "Swapchain::new must enable CAMetalLayer.framebufferOnly");

        // Present sync_interval=2 on 120 Hz ProMotion (exercises presentAfterMinimumDuration + render pass)
        sc.set_refresh_hz(120);
        assert_eq!(sc.refresh_hz(), 120);
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        let rtv0 = TargetView::rtv(&sc.buffers[0], None).unwrap();
        cl.begin(&alloc).unwrap();
        unsafe { cl.clear_rtv(&rtv0, [1.0, 0.25, 0.06, 1.0], &[]).unwrap() };
        cl.close().unwrap();
        q0.submit(&[&cl.cb]);
        let _ = sc.present(2).unwrap();
        assert!(layer.framebufferOnly(), "CAMetalLayer.framebufferOnly must stay true on present_sync");

        // Verify PORT_PRESENT_CAPTURE / request_next captures pre-swizzle RGBA8 back buffer
        // asynchronously on present_async without blocking Present, and satisfies explicit wait().
        let cap_path = std::env::temp_dir().join(format!("d3d12_present_cap_{}.png", std::process::id()));
        let _ = std::fs::remove_file(&cap_path);
        let cap_handle = super::super::capture::request_next(cap_path.to_string_lossy().into_owned());
        let rtv1 = TargetView::rtv(&sc.buffers[sc.current], None).unwrap();
        alloc.reset();
        cl.begin(&alloc).unwrap();
        unsafe { cl.clear_rtv(&rtv1, [1.0, 0.0, 0.0, 1.0], &[]).unwrap() };
        cl.close().unwrap();
        q0.submit(&[&cl.cb]);
        let pres = sc.present_detailed(0).unwrap();
        assert!(pres.captured, "capture frame must report captured=true");
        sc.pthread.as_ref().unwrap().drain();
        let cap_status = cap_handle.wait_timeout(std::time::Duration::from_secs(5));
        assert!(
            matches!(cap_status, Some(super::super::capture::CaptureStatus::Completed { .. })),
            "present capture must complete cleanly: {cap_status:?}"
        );
        assert!(cap_path.is_file(), "present capture PNG must be written");
        let (cw, ch, cpx) = super::super::capture::decode_rgb8_png(&std::fs::read(&cap_path).unwrap()).unwrap();
        assert_eq!((cw, ch), (8, 8));
        assert_eq!(&cpx[..3], &[255, 0, 0]);
        let _ = std::fs::remove_file(&cap_path);
        assert!(layer.framebufferOnly(), "CAMetalLayer.framebufferOnly must stay true on present_async");

        // Verify render_present_pass pixel accuracy for RGBA8 -> BGRA8, sRGB -> sRGB (all 256 values),
        // sRGB -> UNORM (no double-gamma), and 4x2 RGB10A2 -> 8x8 BGRA8 centered letterbox scaling.
        let run_render_present = |src_fmt: MTLPixelFormat,
                                  sw: usize,
                                  sh: usize,
                                  src_bytes: &[u8],
                                  dst_fmt: MTLPixelFormat,
                                  dw: usize,
                                  dh: usize|
         -> Vec<u8> {
            let std = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(src_fmt, sw, sh, false)
            };
            std.setStorageMode(MTLStorageMode::Shared);
            std.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::PixelFormatView);
            let src_tex = d.dev.newTextureWithDescriptor(&std).unwrap();
            unsafe {
                src_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                    MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: sw, height: sh, depth: 1 } },
                    0,
                    std::ptr::NonNull::new(src_bytes.as_ptr() as *mut std::ffi::c_void).unwrap(),
                    sw * 4,
                );
            }
            let dtd = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(dst_fmt, dw, dh, false)
            };
            dtd.setStorageMode(MTLStorageMode::Shared);
            dtd.setUsage(MTLTextureUsage::RenderTarget);
            let dst_tex = d.dev.newTextureWithDescriptor(&dtd).unwrap();

            d.add_resident(ProtocolObject::from_ref(&*src_tex));
            d.add_resident(ProtocolObject::from_ref(&*dst_tex));
            d.commit_residency();

            let cb = d.dev.newCommandBuffer().unwrap();
            let a = CommandAllocator::new(ListType::Direct).unwrap();
            cb.beginCommandBufferWithAllocator(&a.a);
            let keep = super::super::present_thread::render_present_pass(
                &cb,
                &src_tex,
                None,
                &dst_tex,
                MTLStages::All,
                None,
            )
            .unwrap();
            cb.endCommandBuffer();
            q0.submit(&[&cb]);
            if !keep.is_empty() {
                q0.defer_release(Box::new(keep));
            }
            q0.wait_idle();

            let mut out = vec![0u8; dw * dh * 4];
            unsafe {
                dst_tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    std::ptr::NonNull::new(out.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
                    dw * 4,
                    MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: dw, height: dh, depth: 1 } },
                    0,
                );
            }
            d.remove_resident(ProtocolObject::from_ref(&*src_tex));
            d.remove_resident(ProtocolObject::from_ref(&*dst_tex));
            out
        };

        // 1. RGBA8Unorm -> BGRA8Unorm exact channel swizzle.
        let rgba: Vec<u8> = [0xFFu8, 0x40, 0x10, 0xFF].iter().copied().cycle().take(4 * 4 * 4).collect();
        let bgra = run_render_present(MTLPixelFormat::RGBA8Unorm, 4, 4, &rgba, MTLPixelFormat::BGRA8Unorm, 4, 4);
        for px in bgra.chunks_exact(4) {
            assert_eq!(px, &[0x10, 0x40, 0xFF, 0xFF]);
        }

        // 2. RGBA8Unorm_sRGB -> BGRA8Unorm_sRGB bit-accurate roundtrip across all 256 byte values (0..=255).
        let mut srgb_in = Vec::with_capacity(256 * 4);
        for v in 0u8..=255 {
            srgb_in.extend_from_slice(&[v, 255 - v, v.wrapping_mul(3), 0xFF]);
        }
        let srgb_out = run_render_present(
            MTLPixelFormat::RGBA8Unorm_sRGB,
            16,
            16,
            &srgb_in,
            MTLPixelFormat::BGRA8Unorm_sRGB,
            16,
            16,
        );
        for i in 0..256 {
            let r = srgb_in[i * 4];
            let g = srgb_in[i * 4 + 1];
            let b = srgb_in[i * 4 + 2];
            assert_eq!(
                &srgb_out[i * 4..i * 4 + 4],
                &[b, g, r, 0xFF],
                "sRGB->sRGB render present mismatch at pixel {i}"
            );
        }

        // 3. RGBA8Unorm_sRGB -> BGRA8Unorm preserves raw sRGB bytes without double-gamma darkening.
        let srgb_raw: Vec<u8> = [0x80u8, 0x40, 0xC0, 0xFF].iter().copied().cycle().take(4 * 4 * 4).collect();
        let unorm_out = run_render_present(
            MTLPixelFormat::RGBA8Unorm_sRGB,
            4,
            4,
            &srgb_raw,
            MTLPixelFormat::BGRA8Unorm,
            4,
            4,
        );
        for px in unorm_out.chunks_exact(4) {
            assert_eq!(px, &[0xC0, 0x40, 0x80, 0xFF]);
        }

        // 4. 4x2 RGB10A2Unorm -> 8x8 BGRA8Unorm aspect-preserving centered scale + black letterbox bars.
        let packed: u32 = 1023u32 | (512u32 << 10) | (256u32 << 20) | (3u32 << 30);
        let rgb10: Vec<u8> = (0..8).flat_map(|_| packed.to_le_bytes()).collect();
        let scaled = run_render_present(
            MTLPixelFormat::RGB10A2Unorm,
            4,
            2,
            &rgb10,
            MTLPixelFormat::BGRA8Unorm,
            8,
            8,
        );
        for y in 0..8usize {
            for x in 0..8usize {
                let off = (y * 8 + x) * 4;
                let (b, g, r, a) = (scaled[off], scaled[off + 1], scaled[off + 2], scaled[off + 3]);
                if (2..6).contains(&y) {
                    assert_eq!(r, 0xFF, "scaled center ({x},{y}) R");
                    assert!((g as i32 - 0x80).abs() <= 1, "scaled center ({x},{y}) G={g:#x}");
                    assert!((b as i32 - 0x40).abs() <= 1, "scaled center ({x},{y}) B={b:#x}");
                    assert_eq!(a, 0xFF, "scaled center ({x},{y}) A");
                } else {
                    assert_eq!((r, g, b, a), (0, 0, 0, 0xFF), "scaled letterbox ({x},{y}) must be opaque black");
                }
            }
        }

        // 5. 16:9 (16x9) -> ultrawide (28x9) aspect-preserving centered scale + black pillarbox bars.
        //    Exact viewport is x=6..22 (width 16), y=0..9 (height 9); bars x<6 and x>=22 must be black.
        let green_16x9: Vec<u8> = [0x00u8, 0xFF, 0x00, 0xFF]
            .iter()
            .copied()
            .cycle()
            .take(16 * 9 * 4)
            .collect();
        let pillar = run_render_present(
            MTLPixelFormat::RGBA8Unorm,
            16,
            9,
            &green_16x9,
            MTLPixelFormat::BGRA8Unorm,
            28,
            9,
        );
        for y in 0..9usize {
            for x in 0..28usize {
                let off = (y * 28 + x) * 4;
                let (b, g, r, a) = (pillar[off], pillar[off + 1], pillar[off + 2], pillar[off + 3]);
                if (6..22).contains(&x) {
                    assert_eq!((r, g, b, a), (0, 0xFF, 0, 0xFF), "pillarbox active ({x},{y}) must be green");
                } else {
                    assert_eq!((r, g, b, a), (0, 0, 0, 0xFF), "pillarbox bar ({x},{y}) must be opaque black");
                }
            }
        }
    }

    #[test]
    fn present_rgba_to_layer_validates_inputs_and_presents_on_gpu() {
        let px = [0xFFu8, 0x20, 0x10, 0xFF].repeat(16);
        assert!(unsafe {
            present_rgba_to_layer(std::ptr::null_mut(), 4, 4, &px, true, &|f| f())
        }
        .is_err());
        let layer = CAMetalLayer::new();
        let layer_ptr = Retained::as_ptr(&layer) as *mut std::ffi::c_void;
        assert!(unsafe { present_rgba_to_layer(layer_ptr, 0, 4, &px, true, &|f| f()) }.is_err());
        assert!(unsafe { present_rgba_to_layer(layer_ptr, 4, 4, &px[..12], true, &|f| f()) }.is_err());
        if super::super::device().is_none() {
            return;
        }
        // Main-thread unavailability must fail honestly rather than presenting to an unconfigured layer.
        assert!(unsafe { present_rgba_to_layer(layer_ptr, 4, 4, &px, true, &|_f| {}) }.is_err());
        // Full Metal 4 RGBA8 -> BGRA8 CAMetalLayer present.
        unsafe { present_rgba_to_layer(layer_ptr, 4, 4, &px, true, &|f| f()) }
            .expect("present_rgba_to_layer should present onto CAMetalLayer");
        // Second present with resized dimensions reconfigures layer and upload texture cleanly.
        let px_big = [0x10u8, 0x80, 0xFF, 0xFF].repeat(64);
        unsafe { present_rgba_to_layer(layer_ptr, 8, 8, &px_big, false, &|f| f()) }
            .expect("present_rgba_to_layer resize should succeed");
    }

    #[test]
    fn offscreen_vsync_pacer_avoids_sleep_overshoot_and_phase_drift() {
        use std::time::{Duration, Instant};

        // Exact nanosecond period calculation & clamping (interval 1..=4, refresh_hz >= 1).
        assert_eq!(offscreen_vsync_period(1, 60), Duration::from_nanos(16_666_666));
        assert_eq!(offscreen_vsync_period(2, 120), Duration::from_nanos(16_666_666));
        assert_eq!(offscreen_vsync_period(2, 60), Duration::from_nanos(33_333_333));
        assert_eq!(offscreen_vsync_period(8, 60), offscreen_vsync_period(4, 60));
        assert_eq!(offscreen_vsync_period(0, 60), offscreen_vsync_period(1, 60));
        assert_eq!(offscreen_vsync_period(1, 0), Duration::from_secs(1));

        // Phase anchor preserves deadline within period/4 and re-anchors on stalls.
        let period = Duration::from_millis(16);
        let deadline = Instant::now();
        assert_eq!(offscreen_vsync_anchor(deadline, deadline, period), deadline);
        assert_eq!(
            offscreen_vsync_anchor(deadline, deadline + Duration::from_millis(4), period),
            deadline
        );
        let stalled = deadline + Duration::from_millis(4) + Duration::from_nanos(1);
        assert_eq!(offscreen_vsync_anchor(deadline, stalled, period), stalled);

        // First frame (no prior anchor) and sync_interval == 0 return immediately.
        let t0 = Instant::now();
        let first = pace_offscreen_present(None, 1, 60);
        assert!(first >= t0);
        assert!(t0.elapsed() < Duration::from_millis(10));

        let t1 = Instant::now();
        let nosync = pace_offscreen_present(Some(t1), 0, 60);
        assert!(nosync >= t1);
        assert!(t1.elapsed() < Duration::from_millis(10));

        // Late frame (already past deadline) returns without sleeping and re-anchors to now
        // so the following frame does not rush in a catch-up burst.
        let past = Instant::now() - Duration::from_millis(40);
        let t_late = Instant::now();
        let reanchored = pace_offscreen_present(Some(past), 1, 60);
        assert!(t_late.elapsed() < Duration::from_millis(10));
        assert!(reanchored >= t_late, "late frame must re-anchor rather than keeping stale deadline");

        // Multi-frame paced cadence (6 frames at 60 Hz = ~100 ms):
        // never wakes early, and preserves exact phase when wakes land within period/4.
        let refresh_hz = 60u32;
        let frame_period = offscreen_vsync_period(1, refresh_hz);
        let start = Instant::now();
        let mut anchor = start;
        let mut phase_locked_frames = 0u32;
        for _ in 0..6 {
            let expected_deadline = anchor + frame_period;
            let next_anchor = pace_offscreen_present(Some(anchor), 1, refresh_hz);
            let woke = Instant::now();
            assert!(woke >= expected_deadline, "offscreen pacer woke before deadline");
            assert!(next_anchor >= expected_deadline);
            if woke.saturating_duration_since(expected_deadline) <= frame_period / 4 {
                assert_eq!(
                    next_anchor, expected_deadline,
                    "on-time wake must preserve exact phase anchor"
                );
                phase_locked_frames += 1;
            }
            anchor = next_anchor;
        }
        assert!(
            start.elapsed() >= frame_period * 6,
            "6 paced 60 Hz frames must span at least 100 ms"
        );
        assert!(
            phase_locked_frames >= 4,
            "expected at least 4/6 phase-locked frames, got {phase_locked_frames}"
        );
    }

    #[test]
    fn async_capture_headless_and_drawable_flows_match_pixels_without_blocking_present_on_gpu() {
        use super::super::capture::{
            decode_rgb8_png, write_png, CaptureLimits, CaptureManager, CaptureStatus,
        };
        use std::sync::{mpsc, Condvar};
        use std::time::{Duration, Instant};

        if super::super::device().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("d3d12_async_cap_gpu_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (entered_tx, entered_rx) = mpsc::channel::<String>();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_w = Arc::clone(&gate);
        let writer = Arc::new(move |path: &str, w: u32, h: u32, rgb: &[u8]| {
            let _ = entered_tx.send(path.to_string());
            let (lock, cv) = &*gate_w;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            write_png(path, w, h, rgb)
        });

        // 1. Headless swapchain: 2 backbuffers, 16x16 RGBA8 -> 1024 B/frame.
        //    max_in_flight_jobs=2: frames 1 & 2 accepted while writer is blocked,
        //    frame 3 dropped without stalling Present, and dropping Swapchain early
        //    does not lose accepted captures.
        let mgr = CaptureManager::with_options(
            CaptureLimits {
                max_pending_requests: 8,
                max_in_flight_jobs: 2,
                max_in_flight_bytes: 2 * 16 * 16 * 4,
            },
            Duration::from_secs(5),
            writer.clone(),
        );
        let q0 = Arc::new(Queue::new(ListType::Direct, "async cap headless q0").unwrap());
        let mut sc = unsafe {
            Swapchain::new(std::ptr::null_mut(), q0.clone(), 16, 16, 28, 2, &|f| f()).unwrap()
        };
        sc.set_capture_manager(mgr.clone());

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        let clear_present = |sc: &mut Swapchain,
                             alloc: &CommandAllocator,
                             cl: &mut CommandList,
                             rgba: [f32; 4],
                             sync: u32|
         -> (PresentResult, Duration) {
            let rtv = TargetView::rtv(&sc.buffers[sc.current], None).unwrap();
            q0.wait_idle();
            alloc.reset();
            cl.begin(alloc).unwrap();
            unsafe { cl.clear_rtv(&rtv, rgba, &[]).unwrap() };
            cl.close().unwrap();
            q0.submit(&[&cl.cb]);
            let t0 = Instant::now();
            let pr = sc.present_detailed(sync).unwrap();
            (pr, t0.elapsed())
        };

        // Non-capture frame reports captured=false.
        let (pr0, _) = clear_present(&mut sc, &alloc, &mut cl, [0.0, 0.0, 0.0, 1.0], 0);
        assert!(!pr0.captured);

        // Queue 3 repeated requests up front (FIFO across frames 2, 3, 4).
        let p_red = dir.join("headless_red.png").to_string_lossy().into_owned();
        let p_green = dir.join("headless_green.png").to_string_lossy().into_owned();
        let p_drop = dir.join("headless_drop.png").to_string_lossy().into_owned();
        let h_red = mgr.request_next(p_red.clone());
        let h_green = mgr.request_next(p_green.clone());
        let h_drop = mgr.request_next(p_drop.clone());

        // Frame 2 (Red): accepted without blocking on slow writer.
        let (pr_red, dt_red) = clear_present(&mut sc, &alloc, &mut cl, [1.0, 0.0, 0.0, 1.0], 0);
        assert!(pr_red.captured);
        assert!(dt_red < Duration::from_millis(100), "headless capture Present stalled: {dt_red:?}");
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(), p_red);

        // Frame 3 (Green): accepted (2/2 in-flight slots) without blocking on slow writer.
        let (pr_green, dt_green) = clear_present(&mut sc, &alloc, &mut cl, [0.0, 1.0, 0.0, 1.0], 0);
        assert!(pr_green.captured);
        assert!(dt_green < Duration::from_millis(100), "2nd headless capture Present stalled: {dt_green:?}");

        // Frame 4 (Blue): queue full (2/2) -> dropped cleanly without blocking Present.
        let (pr_drop, dt_drop) = clear_present(&mut sc, &alloc, &mut cl, [0.0, 0.0, 1.0, 1.0], 0);
        assert!(!pr_drop.captured, "dropped capture must not mark frame captured");
        assert!(dt_drop < Duration::from_millis(100), "full-queue Present stalled: {dt_drop:?}");
        assert!(matches!(
            h_drop.wait_timeout(Duration::from_millis(200)),
            Some(CaptureStatus::Dropped { .. })
        ));

        // Drop swapchain BEFORE releasing writer: retained resources must keep captures valid.
        drop(sc);
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        assert!(matches!(
            h_red.wait_timeout(Duration::from_secs(5)),
            Some(CaptureStatus::Completed { frame: 2, width: 16, height: 16, .. })
        ));
        assert!(matches!(
            h_green.wait_timeout(Duration::from_secs(5)),
            Some(CaptureStatus::Completed { frame: 3, width: 16, height: 16, .. })
        ));
        assert!(mgr.shutdown_and_drain(Duration::from_secs(5)));

        let (rw, rh, rpx) = decode_rgb8_png(&std::fs::read(&p_red).unwrap()).unwrap();
        assert_eq!((rw, rh), (16, 16));
        assert!(rpx.chunks_exact(3).all(|p| p == [255, 0, 0]), "headless red pixels mismatch");
        let (gw, gh, gpx) = decode_rgb8_png(&std::fs::read(&p_green).unwrap()).unwrap();
        assert_eq!((gw, gh), (16, 16));
        assert!(gpx.chunks_exact(3).all(|p| p == [0, 255, 0]), "headless green pixels mismatch");
        assert!(!std::path::Path::new(&p_drop).exists(), "dropped capture must not create a file");

        // 2. Drawable-backed swapchain: present_sync (sync=1), present_async on q0,
        //    present_async on sq (opt_present_off_main=true), and present_async when all
        //    PresentThread staging slots are occupied (must capture without pq.wait_idle).
        let (d_tx, d_rx) = mpsc::channel::<String>();
        let d_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let d_gate_w = Arc::clone(&d_gate);
        let d_writer = Arc::new(move |path: &str, w: u32, h: u32, rgb: &[u8]| {
            let _ = d_tx.send(path.to_string());
            let (lock, cv) = &*d_gate_w;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            write_png(path, w, h, rgb)
        });
        let mgr_d = CaptureManager::with_options(
            CaptureLimits::default(),
            Duration::from_secs(5),
            d_writer,
        );
        let q_draw = Arc::new(Queue::new(ListType::Direct, "async cap drawable q0").unwrap());
        let layer = CAMetalLayer::new();
        let layer_ptr = Retained::as_ptr(&layer) as *mut std::ffi::c_void;
        let mut sc_d = unsafe {
            Swapchain::new(layer_ptr, q_draw.clone(), 8, 8, 28, 3, &|f| f()).unwrap()
        };
        sc_d.set_capture_manager(mgr_d.clone());
        let alloc_d = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl_d = CommandList::new(ListType::Direct).unwrap();

        let mut render_color = |sc: &Swapchain, rgba: [f32; 4]| {
            let rtv = TargetView::rtv(&sc.buffers[sc.current], None).unwrap();
            q_draw.wait_idle();
            alloc_d.reset();
            cl_d.begin(&alloc_d).unwrap();
            unsafe { cl_d.clear_rtv(&rtv, rgba, &[]).unwrap() };
            cl_d.close().unwrap();
            q_draw.submit(&[&cl_d.cb]);
        };

        // Warm up the `port_present_render` PSO once so subsequent present timings exclude cold shader compile.
        render_color(&sc_d, [0.0, 0.0, 0.0, 1.0]);
        assert!(!sc_d.present_detailed(1).unwrap().captured);

        // 2a. Drawable-backed VSync (`present_sync` on `pq`): Blue.
        let p_vsync = dir.join("draw_vsync_blue.png").to_string_lossy().into_owned();
        let h_vsync = mgr_d.request_next(p_vsync.clone());
        render_color(&sc_d, [0.0, 0.0, 1.0, 1.0]);
        let t_vs = Instant::now();
        let pr_vs = sc_d.present_detailed(1).unwrap();
        assert!(pr_vs.captured);
        assert!(t_vs.elapsed() < Duration::from_millis(100), "drawable present_sync stalled on slow writer: {:?}", t_vs.elapsed());
        assert_eq!(d_rx.recv_timeout(Duration::from_secs(5)).unwrap(), p_vsync);

        // 2b. Drawable-backed sync=0 (`present_async` on `q0`): Yellow.
        sc_d.opt_present_off_main = false;
        let p_aq0 = dir.join("draw_async_q0_yellow.png").to_string_lossy().into_owned();
        let h_aq0 = mgr_d.request_next(p_aq0.clone());
        render_color(&sc_d, [1.0, 1.0, 0.0, 1.0]);
        let pr_aq0 = sc_d.present_detailed(0).unwrap();
        assert!(pr_aq0.captured);

        // 2c. Drawable-backed sync=0 (`present_async` on `sq`, opt_present_off_main=true): Cyan.
        sc_d.opt_present_off_main = true;
        let p_asq = dir.join("draw_async_sq_cyan.png").to_string_lossy().into_owned();
        let h_asq = mgr_d.request_next(p_asq.clone());
        render_color(&sc_d, [0.0, 1.0, 1.0, 1.0]);
        let pr_asq = sc_d.present_detailed(0).unwrap();
        assert!(pr_asq.captured);

        // 2d. Drawable-backed sync=0 with ALL staging slots claimed (present_drop path): Magenta.
        sc_d.pthread.as_ref().unwrap().drain();
        for s in 0..super::super::present_thread::SLOTS {
            sc_d.pthread.as_ref().unwrap().claim(s);
        }
        let p_drop_slot = dir.join("draw_async_noslot_magenta.png").to_string_lossy().into_owned();
        let h_drop_slot = mgr_d.request_next(p_drop_slot.clone());
        render_color(&sc_d, [1.0, 0.0, 1.0, 1.0]);
        let t_ns = Instant::now();
        let pr_ns = sc_d.present_detailed(0).unwrap();
        assert!(pr_ns.captured, "capture must still succeed when display staging slots are busy");
        assert!(t_ns.elapsed() < Duration::from_millis(100), "capture with busy staging slots must not wait_idle");

        // Release the drawable writer and verify all 4 PNGs have exact per-frame pixels.
        {
            let (lock, cv) = &*d_gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        for (h, path, expect_rgb) in [
            (h_vsync, &p_vsync, [0u8, 0, 255]),
            (h_aq0, &p_aq0, [255, 255, 0]),
            (h_asq, &p_asq, [0, 255, 255]),
            (h_drop_slot, &p_drop_slot, [255, 0, 255]),
        ] {
            let st = h.wait_timeout(Duration::from_secs(5));
            assert!(matches!(st, Some(CaptureStatus::Completed { .. })), "{path}: {st:?}");
            let (w, ht, px) = decode_rgb8_png(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!((w, ht), (8, 8));
            assert!(
                px.chunks_exact(3).all(|p| p == expect_rgb),
                "{path} pixels {:?} != {expect_rgb:?}",
                &px[..3]
            );
        }
        assert!(mgr_d.shutdown_and_drain(Duration::from_secs(5)));
        drop(sc_d);

        // 3. GPU timeline readback timeout + recovery on real Metal buffers.
        let mgr_to = CaptureManager::with_options(
            CaptureLimits::default(),
            Duration::from_millis(25),
            Arc::new(write_png),
        );
        let q_to = Arc::new(Queue::new(ListType::Direct, "async cap timeout q").unwrap());
        let d = super::super::device().unwrap();
        let buf = d
            .dev
            .newBufferWithLength_options(64, MTLResourceOptions::StorageModeShared)
            .unwrap();
        d.add_resident(ProtocolObject::from_ref(&*buf));
        let h_to = mgr_to.request_next(dir.join("timeout.png").to_string_lossy().into_owned());
        let req_to = mgr_to.take_pending_request().unwrap();
        let res_to = mgr_to.try_reserve(req_to, 99, 4, 4, 64).unwrap();
        // Signal value u64::MAX is never signaled on `q_to` -> worker must time out cleanly,
        // defer buffer release, report Failed, and keep budget at 0.
        res_to.submit_metal(
            q_to.clone(),
            u64::MAX,
            super::super::capture::ResidentBufGuard::new(buf),
            None,
            16,
            MTLPixelFormat::RGBA8Unorm,
        );
        match h_to.wait_timeout(Duration::from_secs(5)) {
            Some(CaptureStatus::Failed { frame: Some(99), reason }) => {
                assert!(reason.contains("timed out"), "unexpected timeout reason: {reason}");
            }
            other => panic!("expected Failed on GPU timeline timeout, got {other:?}"),
        }
        let st_to = mgr_to.stats();
        assert_eq!(st_to.in_flight_jobs, 0);
        assert_eq!(st_to.in_flight_bytes, 0);
        assert_eq!(st_to.failed, 1);
        assert!(mgr_to.shutdown_and_drain(Duration::from_secs(2)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
