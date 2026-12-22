//! IDXGISwapChain4 on a window's CAMetalLayer, created by
//! `IDXGIFactory::CreateSwapChain*` with a D3D12 command queue as "device".
//!
//! Back buffers are our `ID3D12Resource` objects over private textures;
//! `Present` blits the current one into a drawable on the queue (see
//! `d3d12_metal::metal::swapchain`).

use super::com::*;
use super::tr::{self, tr};
use super::failed;
use super::resource::{Resource, PR};
use crate::dxgi::adapter::ModeDesc;
use crate::dxgi::swapchain::{
    FullscreenDesc, FullscreenModeState, SwapChainDesc, SwapChainDesc1,
    DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH,
};
use crate::dxgi::{Factory, IID_IDXGIObject};
use crate::types::*;
use d3d12_metal::metal::swapchain::Swapchain as MtlSwapchain;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use crate::handles::Semaphore;
use std::sync::{Arc, Mutex, OnceLock};

const DXGI_STATUS_OCCLUDED: HRESULT = 0x087A_0001;
const DXGI_PRESENT_TEST: u32 = 0x1;
const FLAG_FRAME_LATENCY_WAITABLE_OBJECT: u32 = 0x40;
const FLAG_ALLOW_TEARING: u32 = 0x800;
const IMMUTABLE_RESIZE_FLAGS: u32 = FLAG_FRAME_LATENCY_WAITABLE_OBJECT | FLAG_ALLOW_TEARING;

const FG_RING: usize = 3;
const FG_MAX_OUT: usize = 3;

struct FgSlot {
    alloc: *mut c_void,
    list: *mut c_void,
    outputs: [*mut c_void; FG_MAX_OUT],
    token: (u64, u64),
}

impl Default for FgSlot {
    fn default() -> Self {
        Self {
            alloc: std::ptr::null_mut(),
            list: std::ptr::null_mut(),
            outputs: [std::ptr::null_mut(); FG_MAX_OUT],
            token: (0, 0),
        }
    }
}

#[derive(Default)]
struct FgSwapchainState {
    slots: [FgSlot; FG_RING],
    next: usize,
    width: u32,
    height: u32,
    format: u32,
    last_present_done_ns: u64,
    ema_render_s: f64,
    total_generated: u64,
}

impl FgSwapchainState {
    unsafe fn clear_outputs(&mut self) {
        for s in &mut self.slots {
            for o in &mut s.outputs {
                if !o.is_null() {
                    super::cmdlist::release_resource_iface(*o);
                    *o = std::ptr::null_mut();
                }
            }
            s.token = (0, 0);
        }
        self.width = 0;
        self.height = 0;
        self.format = 0;
    }

    unsafe fn destroy(&mut self) {
        self.clear_outputs();
        for s in &mut self.slots {
            super::cmdlist::release_com(s.list);
            super::cmdlist::release_com(s.alloc);
            s.list = std::ptr::null_mut();
            s.alloc = std::ptr::null_mut();
        }
    }
}

struct State {
    sc: MtlSwapchain,
    /// Our back-buffer `ID3D12Resource`s (one reference held here).
    buffers: Vec<PR>,
    desc: SwapChainDesc1,
    fs: FullscreenDesc,
    /// Optional `IDXGIOutput*` target supplied to `SetFullscreenState(TRUE, target)` (1 ref held).
    fs_target: usize,
    /// Shared fullscreen / `ResizeTarget` window-coordination state.
    fs_mode: FullscreenModeState,
    color_space: u32,
    max_latency: u32,
    present_refresh: u32,
    bg_color: [f32; 4],
    rotation: u32,
    source_size: (u32, u32),
    matrix: [f32; 6],
    occluded_logged: bool,
    /// Released once per completed present; starts at the maximum frame latency.
    latency: Arc<Semaphore>,
    /// Permits still to be swallowed by upcoming frame completions after
    /// `SetMaximumFrameLatency` lowered the limit below in-flight frames.
    pending_latency_drain: Arc<AtomicU32>,
    /// On iOS, sample headroom every frame while below pressure thresholds instead
    /// of every 16 frames.
    last_low_headroom: bool,
    /// Lazily allocated present-time DLSS-G frame-generation ring (empty when off).
    fg: FgSwapchainState,
}
unsafe impl Send for State {}

pub struct SwapChain {
    id: u64,
    factory: usize,
    queue: usize,
    hwnd: usize,
    presents: AtomicU32,
    st: Mutex<State>,
}

static CLASS: OnceLock<Class> = OnceLock::new();
static LIVE_SWAPCHAINS: AtomicUsize = AtomicUsize::new(0);


impl ComClass for SwapChain {
    fn class() -> &'static Class {
        use crate::dxgi::swapchain::*;
        class_once(&CLASS, || {
            type S = SwapChain;
            let mut s = dxgi_object_slots::<S>();
            s.extend([
                slot!("GetParent" => get_parent),
                // IDXGIDeviceSubObject
                slot!("GetDevice" => get_device_sc),
                // IDXGISwapChain
                slot!("Present" => present),
                slot!("GetBuffer" => get_buffer),
                slot!("SetFullscreenState" => set_fullscreen_state),
                slot!("GetFullscreenState" => get_fullscreen_state),
                slot!("GetDesc" => get_desc),
                slot!("ResizeBuffers" => resize_buffers),
                slot!("ResizeTarget" => resize_target),
                slot!("GetContainingOutput" => get_containing_output),
                slot!("GetFrameStatistics" => get_frame_statistics),
                slot!("GetLastPresentCount" => get_last_present_count),
                // IDXGISwapChain1
                slot!("GetDesc1" => get_desc1),
                slot!("GetFullscreenDesc" => get_fullscreen_desc),
                slot!("GetHwnd" => get_hwnd),
                slot!("GetCoreWindow"),
                slot!("Present1" => present1),
                slot!("IsTemporaryMonoSupported" => is_temporary_mono_supported),
                slot!("GetRestrictToOutput" => get_containing_output),
                slot!("SetBackgroundColor" => set_background_color),
                slot!("GetBackgroundColor" => get_background_color),
                slot!("SetRotation" => set_rotation),
                slot!("GetRotation" => get_rotation),
                // IDXGISwapChain2
                slot!("SetSourceSize" => set_source_size),
                slot!("GetSourceSize" => get_source_size),
                slot!("SetMaximumFrameLatency" => set_maximum_frame_latency),
                slot!("GetMaximumFrameLatency" => get_maximum_frame_latency),
                slot!("GetFrameLatencyWaitableObject" => get_frame_latency_waitable_object),
                slot!("SetMatrixTransform" => set_matrix_transform),
                slot!("GetMatrixTransform" => get_matrix_transform),
                // IDXGISwapChain3
                slot!("GetCurrentBackBufferIndex" => get_current_back_buffer_index),
                slot!("CheckColorSpaceSupport" => check_color_space_support),
                slot!("SetColorSpace1" => set_color_space1),
                slot!("ResizeBuffers1" => resize_buffers1),
                // IDXGISwapChain4
                slot!("SetHDRMetaData" => set_hdr_metadata),
            ]);
            debug_assert_eq!(s.len(), 41);
            Class {
                name: "IDXGISwapChain4",
                vtbl: build_vtable("IDXGISwapChain4", &s),
                iids: &[IID_IDXGIObject, IID_IDXGIDeviceSubObject, IID_IDXGISwapChain, IID_IDXGISwapChain1, IID_IDXGISwapChain2, IID_IDXGISwapChain3, IID_IDXGISwapChain4],
            }
        })
    }

    fn final_release(&self) {
        LIVE_SWAPCHAINS.fetch_sub(1, Ordering::AcqRel);
        crate::slstub::on_swapchain_destroyed(self.id);
        crate::dxgi::unregister_swapchain_alt_enter(self.hwnd, self.id);
        crate::macos::clear_window_swapchain_size(self.hwnd);
        super::cs::flush();
        let (was_fs, fs_target, saved_rects, fs_logical_rect, was_non_native) = {
            let mut st = self.st.lock().unwrap();
            st.sc.queue.wait_idle();
            unsafe { st.fg.destroy() };
            for b in std::mem::take(&mut st.buffers) {
                unsafe { Obj::release(b) };
            }
            (
                st.fs.windowed == FALSE,
                std::mem::replace(&mut st.fs_target, 0),
                st.fs_mode.saved_win_rects.take(),
                st.fs_mode.fs_logical_rect.take(),
                std::mem::replace(&mut st.fs_mode.non_native_mode, false),
            )
        };
        if fs_target != 0 {
            unsafe { com_release(fs_target as *mut c_void) };
        }
        if was_fs && self.hwnd != 0 {
            unsafe {
                crate::dxgi::swapchain::exit_fullscreen_window(
                    self.hwnd,
                    saved_rects,
                    fs_logical_rect,
                    was_non_native,
                );
            }
        }
        unsafe {
            com_release(self.queue as *mut c_void);
            com_release(self.factory as *mut c_void);
        }
    }
}

type PS = *mut Obj<SwapChain>;

fn main_sync(f: Box<dyn FnOnce() + Send + '_>) {
    if crate::macos::run_sync(f).is_none() {
        log::warn!(target: "d3d", "swapchain: no main thread (headless); layer not configured");
    }
}

fn refresh_hz_for_hwnd(hwnd: usize) -> u32 {
    let ms = crate::macos::display::monitors();
    if hwnd != 0 {
        let r = crate::user32::monitor::monitor_rect_for_window(hwnd);
        if let Some(m) = ms.iter().find(|m| m.rect == r) {
            return m.refresh_hz.max(1);
        }
    }
    ms.iter()
        .find(|m| m.primary)
        .or_else(|| ms.first())
        .map(|m| m.refresh_hz.max(1))
        .unwrap_or(60)
}

unsafe fn wrap_buffers(sc: &MtlSwapchain) -> Vec<PR> {
    // RENDER_TARGET state; heap flags NONE.
    sc.buffers.iter().map(|b| Resource::wrap(b.clone(), 0, 0x4)).collect()
}

fn perf_log_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("PORT_PERF_LOG")
            .or_else(|| std::env::var_os("PORT_IOS_PERF_LOG"))
            .map(|v| v != "0")
            .unwrap_or(cfg!(target_os = "ios"))
    })
}

const FRAME_CSV_HEADER: &str = "frame,elapsed_ms,dt_ms,present_ms,sync,gpu_busy_ms,captured\n";

struct FrameCsvLogger<W: std::io::Write = std::fs::File> {
    writer: W,
    prev_ns: Option<u64>,
    prev_gpu_busy_ns: Option<u64>,
    line_buf: String,
}

impl<W: std::io::Write> FrameCsvLogger<W> {
    fn new(mut writer: W, initial_gpu_busy_ns: Option<u64>) -> std::io::Result<Self> {
        writer.write_all(FRAME_CSV_HEADER.as_bytes())?;
        Ok(Self {
            writer,
            prev_ns: None,
            prev_gpu_busy_ns: initial_gpu_busy_ns,
            line_buf: String::with_capacity(96),
        })
    }

    fn record_frame(
        &mut self,
        frame: u32,
        now_ns: u64,
        present_ns: u64,
        sync: u32,
        gpu_busy_total_ns: Option<u64>,
        captured: bool,
    ) {
        use std::fmt::Write as _;
        let dt_ns = self
            .prev_ns
            .map_or(0, |prev| now_ns.saturating_sub(prev));
        self.prev_ns = Some(now_ns);
        let gpu_busy_delta_ns = gpu_busy_total_ns.map(|total| {
            let prev = self.prev_gpu_busy_ns.replace(total).unwrap_or(0);
            total.saturating_sub(prev)
        });
        self.line_buf.clear();
        let elapsed_ms = now_ns as f64 / 1e6;
        let dt_ms = dt_ns as f64 / 1e6;
        let present_ms = present_ns as f64 / 1e6;
        let cap_flag = u8::from(captured);
        match gpu_busy_delta_ns {
            Some(gpu_ns) => {
                let gpu_ms = gpu_ns as f64 / 1e6;
                let _ = writeln!(
                    self.line_buf,
                    "{frame},{elapsed_ms:.3},{dt_ms:.3},{present_ms:.3},{sync},{gpu_ms:.3},{cap_flag}"
                );
            }
            None => {
                let _ = writeln!(
                    self.line_buf,
                    "{frame},{elapsed_ms:.3},{dt_ms:.3},{present_ms:.3},{sync},,{cap_flag}"
                );
            }
        }
        let _ = self.writer.write_all(self.line_buf.as_bytes());
    }
}

impl FrameCsvLogger<std::fs::File> {
    fn create(path: &std::path::Path, initial_gpu_busy_ns: Option<u64>) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let file = std::fs::File::create(path)?;
        Self::new(file, initial_gpu_busy_ns)
    }
}

fn frame_csv_path_from_env() -> Option<std::path::PathBuf> {
    let raw = port_manifest::knobs::get_str("PORT_FRAME_CSV");
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(trimmed))
    }
}

/// Process-wide per-frame CSV logger (`PORT_FRAME_CSV=<path>`). Off by default;
/// when unset this resolves once to `None` so steady-state `Present` pays only
/// a single relaxed load and predicted branch.
fn frame_csv_logger() -> Option<&'static Mutex<FrameCsvLogger>> {
    static LOGGER: OnceLock<Option<Mutex<FrameCsvLogger>>> = OnceLock::new();
    LOGGER
        .get_or_init(|| {
            let path = frame_csv_path_from_env()?;
            let initial_gpu_busy = d3d12_metal::metal::queue::perf_meter_total_busy_ns();
            match FrameCsvLogger::create(&path, initial_gpu_busy) {
                Ok(logger) => {
                    log::info!(target: "d3d", "PORT_FRAME_CSV: logging per-frame timing to {}", path.display());
                    Some(Mutex::new(logger))
                }
                Err(e) => {
                    log::warn!(target: "d3d", "PORT_FRAME_CSV: failed to create {}: {e}", path.display());
                    None
                }
            }
        })
        .as_ref()
}

pub unsafe fn create(factory: *mut Obj<Factory>, queue: *mut c_void, hwnd: usize, desc: SwapChainDesc1, fs: Option<FullscreenDesc>, out: *mut *mut c_void) -> HRESULT {
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let Some(q) = super::queue::from_ptr(queue) else {
        return failed!(DXGI_ERROR_INVALID_CALL, "CreateSwapChain: 'device' {queue:?} is not one of our D3D12 command queues");
    };
    if q.health.removed() {
        return DXGI_ERROR_DEVICE_REMOVED;
    }
    if q.q.kind != d3d12_metal::metal::queue::ListType::Direct {
        return failed!(
            DXGI_ERROR_INVALID_CALL,
            "CreateSwapChain: D3D12 requires a DIRECT command queue (got {:?})",
            q.q.kind
        );
    }
    if !matches!(desc.swap_effect, 3 | 4) {
        return failed!(DXGI_ERROR_INVALID_CALL, "CreateSwapChain: swap effect {} (D3D12 needs FLIP_SEQUENTIAL/FLIP_DISCARD)", desc.swap_effect);
    }
    let headless = std::env::var("PORT_HEADLESS")
        .or_else(|_| std::env::var("AW2_HEADLESS"))
        .is_ok_and(|v| !v.trim().is_empty() && v.trim() != "0");
    let layer = match crate::macos::metal_layer_for_hwnd(hwnd) {
        Some(l) => l,
        // Headless: offscreen swapchain (Present renders, captures, paces;
        // nothing is displayed). The game cannot run without a swapchain.
        None if headless => std::ptr::null_mut(),
        None => return failed!(DXGI_ERROR_INVALID_CALL, "CreateSwapChain: hwnd {hwnd:#x} has no CAMetalLayer (not a top-level window)"),
    };
    let (mut w, mut h) = (desc.width, desc.height);
    if w == 0 || h == 0 {
        let (cw, ch) = crate::macos::hwnd_client_size_px(hwnd).unwrap_or((0, 0));
        w = if w == 0 { cw.max(8) } else { w };
        h = if h == 0 { ch.max(8) } else { h };
    }
    let count = desc.buffer_count.clamp(2, 16);
    let mut sc = match MtlSwapchain::new(layer, q.q.clone(), w, h, desc.format, count, &main_sync) {
        Ok(s) => s,
        Err(e) => return failed!(DXGI_ERROR_INVALID_CALL, "CreateSwapChain({desc:?}): {e}"),
    };
    sc.set_refresh_hz(refresh_hz_for_hwnd(hwnd));
    let buffers = wrap_buffers(&sc);
    let mut d = desc;
    d.width = w;
    d.height = h;
    d.buffer_count = count;
    let fs = fs.unwrap_or(FullscreenDesc { windowed: TRUE, ..Default::default() });
    let mut fs_mode = FullscreenModeState {
        // Leave `target_mode_size` unset until the app explicitly calls `ResizeTarget`,
        // so entering fullscreen after a windowed `ResizeBuffers` uses the current
        // backbuffer dimensions instead of the creation-time dimensions.
        target_mode_size: None,
        non_native_mode: false,
        saved_win_rects: None,
        fs_logical_rect: None,
    };
    if fs.windowed == FALSE && hwnd != 0 && !crate::macos::single_surface_mode() {
        let mon = crate::dxgi::adapter::monitor_for_hwnd(hwnd);
        let allow_switch = (d.flags & DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH) != 0;
        let (saved, logical_rect, non_native) =
            crate::dxgi::swapchain::enter_fullscreen_window(hwnd, &mon, allow_switch, Some((w, h)));
        fs_mode.saved_win_rects = saved;
        fs_mode.fs_logical_rect = Some(logical_rect);
        fs_mode.non_native_mode = non_native;
    }
    let waitable = desc.flags & FLAG_FRAME_LATENCY_WAITABLE_OBJECT != 0;
    // DXGI's default maximum latency is 1 for waitable swap chains, 3 otherwise
    // (capped to 2 on iOS to keep full CPU/GPU overlap without 3-frame memory bloat).
    let max_latency = if waitable {
        1
    } else if cfg!(target_os = "ios") {
        2
    } else {
        3
    };
    if frame_csv_path_from_env().is_some() {
        d3d12_metal::metal::queue::enable_perf_meter();
        let _ = frame_csv_logger();
    } else if perf_log_enabled() {
        d3d12_metal::metal::queue::enable_perf_meter();
    }
    let latency = Arc::new(Semaphore::new(max_latency as i32, 16, None));
    let pending_latency_drain = Arc::new(AtomicU32::new(0));
    com_add_ref(factory as *mut c_void);
    com_add_ref(queue);
    let initial_cs = sc.color_space;
    let id = crate::dxgi::next_swapchain_id();
    crate::wait_trace::register_obj_meta(
        latency.obj_id(),
        crate::wait_trace::ObjMeta::SwapchainLatency(id),
    );
    LIVE_SWAPCHAINS.fetch_add(1, Ordering::AcqRel);
    let o = Obj::new(SwapChain {
        id,
        factory: factory as usize,
        queue: queue as usize,
        hwnd,
        presents: AtomicU32::new(0),
        st: Mutex::new(State {
            sc,
            buffers,
            desc: d,
            fs,
            fs_target: 0,
            fs_mode,
            color_space: initial_cs,
            max_latency,
            present_refresh: 0,
            bg_color: [0.0, 0.0, 0.0, 1.0],
            rotation: 1,
            source_size: (w, h),
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            occluded_logged: false,
            latency,
            pending_latency_drain,
            last_low_headroom: false,
            fg: FgSwapchainState::default(),
        }),
    });
    crate::macos::set_window_swapchain_size(hwnd, w, h);
    crate::dxgi::register_swapchain_alt_enter(
        hwnd,
        id,
        o as usize,
        alt_enter_try_add_ref,
        alt_enter_toggle,
        alt_enter_release,
    );
    std::ptr::write_unaligned(out, o as *mut c_void);
    tr!(Call::CreateSwapChain { queue: queue as u64, swapchain: o as u64, desc: tr::raw(&d) });
    log::info!(target: "d3d", "CreateSwapChain(hwnd {hwnd:#x}, {w}x{h}, {}, {count} buffers, flags {:#x}) -> {o:?}", d3d12_metal::format::name(desc.format), desc.flags);
    S_OK
}

unsafe extern "win64" fn get_parent(this: PS, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    query_out_obj(Obj::get(this).factory as *mut Obj<Factory>, riid, out)
}

unsafe extern "win64" fn get_device_sc(this: PS, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    query_out_obj(Obj::get(this).queue as *mut Obj<super::queue::CommandQueue>, riid, out)
}

unsafe fn do_present(this: PS, sync: u32, flags: u32) -> HRESULT {
    let t0 = crate::hitch::span_begin();
    let hr = do_present_traced(this, sync, flags);
    crate::hitch::span_end(t0, crate::hitch::SPAN_PRESENT);
    hr
}

unsafe fn do_present_traced(this: PS, sync: u32, flags: u32) -> HRESULT {
    // The frame's command lists must be encoded and submitted first.
    super::cs::flush();
    tr::sync_uploads();
    tr!(Call::Present { swapchain: this as u64, sync_interval: sync, flags });
    let queue = Obj::get(Obj::get(this).queue as super::queue::PQ);
    let hr = if queue.health.removed() {
        DXGI_ERROR_DEVICE_REMOVED
    } else {
        present_inner(this, sync, flags)
    };
    tr!(Call::FrameEnd { frame: Obj::get(this).presents.load(Ordering::Relaxed) as u64 });
    // A blocking Present can itself span a fault on the queue timeline.
    if queue.health.removed() {
        DXGI_ERROR_DEVICE_REMOVED
    } else {
        hr
    }
}

/// Evaluate Streamline `kFeatureDLSS_G` right before submitting the real back
/// buffer, presenting `1..=3` generated frames ahead of the real frame without
/// advancing `st.sc.current`. Returns the `presentAfterMinimumDuration` to pass
/// when presenting the real frame (or `None` when DLSS-G is off / pacing disabled).
unsafe fn run_present_dlssg(
    st: &mut State,
    swapchain_id: u64,
    queue: *mut c_void,
    sync: u32,
) -> Option<f64> {
    if !crate::slstub::has_active_dlssg() {
        return None;
    }
    let idx = st.sc.current_buffer_index();
    let curr_bb = (*st.buffers.get(idx)?) as *mut c_void;
    let (w, h, fmt) = (st.desc.width, st.desc.height, st.desc.format);
    let sole_swapchain = LIVE_SWAPCHAINS.load(Ordering::Acquire) <= 1;
    let job = crate::slstub::take_present_dlssg_job(curr_bb, w, h, fmt, swapchain_id, sole_swapchain)?;

    let now_ns = crate::hitch::now_ns();
    // Measure interval outside the prior `Present`'s blocking `nextDrawable()`
    // wait so display-queue pacing cannot feed back into itself and snap down
    // to a lower refresh divisor after a single hitch.
    if st.fg.last_present_done_ns != 0 && now_ns > st.fg.last_present_done_ns {
        let dt = ((now_ns - st.fg.last_present_done_ns) as f64 / 1e9).clamp(1.0 / 240.0, 0.1);
        st.fg.ema_render_s = if st.fg.ema_render_s == 0.0 {
            dt
        } else {
            st.fg.ema_render_s * 0.8 + dt * 0.2
        };
    }

    let want = (job.num_frames_to_generate as usize).clamp(1, FG_MAX_OUT);
    if st.fg.width != w || st.fg.height != h || st.fg.format != fmt {
        st.sc.queue.wait_idle();
        st.fg.clear_outputs();
        st.fg.width = w;
        st.fg.height = h;
        st.fg.format = fmt;
    }
    let si = st.fg.next;
    st.fg.next = (si + 1) % FG_RING;
    let prev_tok = st.fg.slots[si].token;
    if prev_tok != (0, 0) {
        st.sc.wait_aux_present(prev_tok);
        st.fg.slots[si].token = (0, 0);
    }
    if st.fg.slots[si].alloc.is_null() {
        let Some((a, l)) = super::cmdlist::create_internal_direct_pair() else {
            return None;
        };
        st.fg.slots[si].alloc = a;
        st.fg.slots[si].list = l;
    }
    for k in 0..want {
        if st.fg.slots[si].outputs[k].is_null() {
            let Some(tex) = super::cmdlist::create_fg_output_resource(w, h, fmt) else {
                return None;
            };
            st.fg.slots[si].outputs[k] = tex;
        }
    }
    let alloc = st.fg.slots[si].alloc;
    let list = st.fg.slots[si].list;
    let outs = st.fg.slots[si].outputs;
    if super::queue::reset_allocator(alloc) != S_OK || super::cmdlist::reset_list(list, alloc) != S_OK {
        return None;
    }

    let mut mfx_encoded: Option<Arc<AtomicBool>> = None;
    let mut dll_failed = false;
    let produced = if job.use_real_dll {
        match crate::dlssg_host::evaluate_streamline_fg(list, &job.dll_inputs, &outs[..want]) {
            Ok(n) => n,
            Err(e) => {
                dll_failed = true;
                static LOGGED_ERR: AtomicBool = AtomicBool::new(false);
                if !LOGGED_ERR.swap(true, Ordering::Relaxed) {
                    log::warn!(target: "d3d", "{e} (skipping real DLSS-G frame)");
                }
                0
            }
        }
    } else if let Some(mut desc) = job.mfx_desc {
        desc.output = outs[0];
        let flag = Arc::new(AtomicBool::new(false));
        if super::cmdlist::frame_interpolate_tracked(list, desc, Arc::clone(&flag)) {
            mfx_encoded = Some(flag);
            1
        } else {
            0
        }
    } else {
        0
    };
    let close_hr = super::cmdlist::close_list(list);
    // Flush the command-stream worker so MetalFX's actual encode result is
    // visible before submitting/presenting `outs[0]` (avoiding presenting an
    // unwritten or stale auxiliary texture when MetalFX returns `Ok(false)`).
    super::cs::flush();
    let cubin_failed = super::cmdlist::take_cubin_failed(list);
    let produced = if close_hr != S_OK || cubin_failed {
        0
    } else if let Some(flag) = mfx_encoded {
        usize::from(flag.load(Ordering::Acquire))
    } else {
        produced
    };
    let submitted =
        close_hr == S_OK && !cubin_failed && (produced > 0 || (job.use_real_dll && !dll_failed));
    if submitted {
        super::queue::submit_one_list(queue, list);
        super::cs::flush();
    }

    if produced == 0 {
        st.fg.slots[si].token = if submitted { (st.sc.queue.flush_timeline(), 0) } else { (0, 0) };
        crate::slstub::record_dlssg_presented(job.vp_id, 1);
        return None;
    }
    if job.log_first {
        log::info!(
            target: "d3d",
            "dlssg present hook active: vp={} backend={} {w}x{h} fmt={fmt} produced={produced} ({}x)",
            job.vp_id,
            if job.use_real_dll { "nvngx_dlssg.dll" } else { "metalfx" },
            produced + 1,
        );
    }

    let min_dur = if crate::dlssg_host::pacing_enabled() {
        let hz_period = 1.0 / (st.sc.refresh_hz().max(1) as f64);
        let base = if sync > 0 {
            d3d12_metal::metal::swapchain::present_min_duration(sync, st.sc.refresh_hz())
                .unwrap_or(hz_period * (sync.min(4) as f64))
        } else {
            st.fg.ema_render_s.max(hz_period)
        };
        Some(((base / (produced as f64 + 1.0)) * 0.9).max(hz_period * 0.85))
    } else {
        None
    };

    let mut last_tok = (0u64, 0u64);
    let mut presented = 0usize;
    for &out_ptr in &outs[..produced] {
        if let Some(arc) = super::cmdlist::resource_arc(out_ptr) {
            match st.sc.present_aux_resource(&arc, min_dur) {
                Ok(tok) => {
                    last_tok.0 = last_tok.0.max(tok.0);
                    last_tok.1 = last_tok.1.max(tok.1);
                    presented += 1;
                }
                Err(e) => {
                    static LOGGED_AUX_ERR: AtomicBool = AtomicBool::new(false);
                    if !LOGGED_AUX_ERR.swap(true, Ordering::Relaxed) {
                        log::warn!(target: "d3d", "dlssg present_aux_resource: {e}");
                    } else {
                        log::debug!(target: "d3d", "dlssg present_aux_resource: {e}");
                    }
                    break;
                }
            }
        }
    }
    // Always keep a main-queue completion token when `list` was submitted so a
    // failed (or headless) auxiliary present never lets `reset_allocator` reuse
    // this ring slot while the frame-generation dispatch is still in flight.
    if submitted && last_tok.0 == 0 {
        last_tok.0 = st.sc.queue.flush_timeline();
    }
    st.fg.slots[si].token = last_tok;
    st.fg.total_generated += presented as u64;
    crate::slstub::record_dlssg_presented(job.vp_id, (presented as u32) + 1);
    if presented == 0 {
        return None;
    }
    // Return `Some(1e-6)` even when pacing is disabled so the real frame stays
    // on the synchronous FIFO present path right behind the generated frames.
    Some(min_dur.unwrap_or(1e-6))
}

unsafe fn present_inner(this: PS, sync: u32, flags: u32) -> HRESULT {
    if sync > 4 {
        return DXGI_ERROR_INVALID_CALL;
    }
    let s = Obj::get(this);
    if flags & DXGI_PRESENT_TEST != 0 {
        return S_OK;
    }
    let mut st = s.st.lock().unwrap();
    let fg_paced_min_dur = run_present_dlssg(&mut st, s.id, s.queue as *mut c_void, sync);
    let present_scope = crate::hitch::Scope::enter(crate::hitch::ActKind::Present, sync as u64);
    let res = if fg_paced_min_dur.is_some() {
        st.sc.present_detailed_paced(sync, fg_paced_min_dur)
    } else {
        st.sc.present_detailed(sync)
    };
    let present_ns = present_scope.elapsed_ns();
    drop(present_scope);
    if fg_paced_min_dur.is_some() {
        st.fg.last_present_done_ns = crate::hitch::now_ns();
    } else {
        st.fg.last_present_done_ns = 0;
        st.fg.ema_render_s = 0.0;
    }
    match res {
        Ok(pr) => {
            let v = pr.timeline_value;
            let captured = pr.captured;
            st.occluded_logged = false;
            st.present_refresh = crate::dxgi::adapter::record_present();
            let sc_id = s.id;
            if crate::wait_trace::enabled() {
                crate::wait_trace::record_queue_op(
                    crate::wait_trace::QueueSubKind::PresentSubmit,
                    0,
                    sc_id,
                    v,
                );
            }
            if st.desc.flags & FLAG_FRAME_LATENCY_WAITABLE_OBJECT != 0 {
                let sem = st.latency.clone();
                let drain = st.pending_latency_drain.clone();
                st.sc.queue.timeline.on_completion(v, Box::new(move || {
                    let mut cur = drain.load(Ordering::Acquire);
                    let swallowed = loop {
                        if cur == 0 {
                            break false;
                        }
                        match drain.compare_exchange_weak(
                            cur,
                            cur - 1,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        ) {
                            Ok(_) => break true,
                            Err(next) => cur = next,
                        }
                    };
                    if !swallowed {
                        sem.release_with_context(
                            1,
                            crate::wait_trace::SignalContext::swapchain_latency(sc_id, v),
                        );
                    }
                }));
            }
            let n = s.presents.fetch_add(1, Ordering::AcqRel) + 1;
            d3d12_metal::metal::gpucapture::on_present(n.into());
            d3d12_metal::metal::gpunan::on_present(n.into(), &st.sc.queue);
            if n <= 10 || n % 60 == 0 {
                if st.fg.total_generated > 0 {
                    log::info!(
                        target: "d3d",
                        "Present #{n} (sync {sync}, flags {flags:#x}, fg_gen={})",
                        st.fg.total_generated
                    );
                } else {
                    log::info!(target: "d3d", "Present #{n} (sync {sync}, flags {flags:#x})");
                }
            }
            if n % 120 == 0 && d3d12_metal::metal::framegen::enabled() {
                let fg = d3d12_metal::metal::framegen::stats();
                log::info!(
                    target: "d3d",
                    "framegen[frame#{n}]: backend={} mult={}x rendered={} generated={} displayed={} skip(first={},reset={},noguide={},size={},slot={})",
                    fg.backend,
                    fg.target_multiplier,
                    fg.rendered_presents,
                    fg.generated_frames,
                    fg.rendered_presents.saturating_add(fg.generated_frames),
                    fg.skipped_first,
                    fg.skipped_reset,
                    fg.skipped_no_guide,
                    fg.skipped_size_mismatch,
                    fg.skipped_no_slot,
                );
            }
            if n == 10 || n == 60 || (cfg!(target_os = "ios") && n % 300 == 0) {
                super::mtl::log_memory_snapshot_full(&format!("frame#{n}"));
            }
            if cfg!(target_os = "ios") {
                d3d12_metal::metal::queue::collect_all();
                if n % 30 == 0 {
                    d3d12_metal::metal::pipeline::flush_pso_cache_if_burst(8);
                }
            }
            // Periodic zero-overhead CPU vs GPU perf summary every 120 frames (default ON on
            // iOS, opt-in on macOS via `PORT_PERF_LOG=1`).
            if perf_log_enabled() {
                static LAST_PERF_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                static LAST_PERF_FRAME: AtomicU32 = AtomicU32::new(0);
                if n == 10 {
                    LAST_PERF_NS.store(crate::hitch::now_ns(), Ordering::Relaxed);
                    LAST_PERF_FRAME.store(n, Ordering::Relaxed);
                    let _ = d3d12_metal::metal::queue::take_perf_meter_sample();
                    let _ = d3d12_metal::metal::cmdlist::take_ios_icb_pass_splits();
                    let _ = d3d12_metal::metal::indirect_icb::take_new_icb_count();
                    let _ = super::cs::take_perf_stats();
                    let _ = crate::audio::backend::take_underrun_frames();
                } else if n > 10 && n % 120 == 0 {
                    let now = crate::hitch::now_ns();
                    let prev_ns = LAST_PERF_NS.swap(now, Ordering::Relaxed);
                    let prev_f = LAST_PERF_FRAME.swap(n, Ordering::Relaxed);
                    let df = n.saturating_sub(prev_f);
                    let (gpu_ns, submits, cbs) = d3d12_metal::metal::queue::take_perf_meter_sample();
                    let icb_splits = d3d12_metal::metal::cmdlist::take_ios_icb_pass_splits();
                    let icb_new = d3d12_metal::metal::indirect_icb::take_new_icb_count();
                    let (cs_enc_ns, cs_flush_ns) = super::cs::take_perf_stats();
                    let aud_under = crate::audio::backend::take_underrun_frames();
                    if prev_ns != 0 && df > 0 && now > prev_ns {
                        let dt_s = (now - prev_ns) as f64 / 1e9;
                        let fps = df as f64 / dt_s;
                        let wall_ms = (dt_s * 1000.0) / df as f64;
                        let gpu_ms = (gpu_ns as f64 / 1e6) / df as f64;
                        let cs_enc_ms = (cs_enc_ns as f64 / 1e6) / df as f64;
                        let cs_flush_ms = (cs_flush_ns as f64 / 1e6) / df as f64;
                        let fp_mb = super::mtl::process_phys_footprint() as f64 / 1048576.0;
                        let avail_mb = super::mtl::available_headroom_bytes().unwrap_or(0) as f64 / 1048576.0;
                        let thermal = d3d12_metal::metal::device::thermal_state();
                        log::info!(
                            target: "d3d",
                            "perf[frame#{n}]: fps={fps:.1} wall={wall_ms:.1}ms gpu_busy={gpu_ms:.1}ms cs_enc={cs_enc_ms:.1}ms cs_flush={cs_flush_ms:.1}ms submits={:.1}/f cbs={:.1}/f icb_splits={:.1}/f icb_new={icb_new} aud_under={aud_under} phys={fp_mb:.0}MiB avail={avail_mb:.0}MiB thermal={thermal}",
                            submits as f64 / df as f64,
                            cbs as f64 / df as f64,
                            icb_splits as f64 / df as f64,
                        );
                    }
                }
            }
            if cfg!(target_os = "ios") && (n % 16 == 0 || st.last_low_headroom) {
                if let Some(avail) = super::mtl::available_headroom_bytes() {
                    let fp = super::mtl::process_phys_footprint();
                    // Log each new 256 MiB high-water mark above 4.5 GiB so tight transitions
                    // are always visible even between periodic 300-frame snapshots.
                    let bucket = (fp >> 28) as u32;
                    static HWM_BUCKET: AtomicU32 = AtomicU32::new(17); // 17 * 256 MiB = 4352 MiB
                    if bucket > HWM_BUCKET.load(Ordering::Relaxed) {
                        HWM_BUCKET.store(bucket, Ordering::Relaxed);
                        super::mtl::log_memory_snapshot_full(&format!("ios-hwm#{n}"));
                    }
                    // Emergency Jetsam-imminent GPU drain (`PORT_IOS_PRESSURE_SYNC_MB`, default
                    // 512 MiB; `PORT_IOS_PRESSURE_SYNC=0` disables). Kept strictly below normal
                    // gameplay headroom so CPU and GPU stay fully pipelined at 2x higher FPS.
                    static PRESSURE_SYNC_BYTES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
                    let sync_threshold = *PRESSURE_SYNC_BYTES.get_or_init(|| {
                        if std::env::var_os("PORT_IOS_PRESSURE_SYNC").is_some_and(|v| v == "0") {
                            0
                        } else {
                            std::env::var("PORT_IOS_PRESSURE_SYNC_MB")
                                .ok()
                                .and_then(|v| v.trim().parse::<u64>().ok())
                                .unwrap_or(512)
                                << 20
                        }
                    });
                    let jetsam_headroom = super::mtl::ios_jetsam_headroom_bytes();
                    st.last_low_headroom = avail < sync_threshold.max(jetsam_headroom);
                    if sync_threshold > 0 && avail < sync_threshold {
                        let _wait_scope = crate::hitch::Scope::enter(crate::hitch::ActKind::FenceWait, 0);
                        st.sc.queue.wait_idle();
                        d3d12_metal::metal::queue::collect_all();
                    }
                    if avail < jetsam_headroom {
                        static LAST_PRESSURE_FRAME: AtomicU32 = AtomicU32::new(0);
                        let prev = LAST_PRESSURE_FRAME.load(Ordering::Relaxed);
                        let min_gap = if avail < (768 << 20) { 30 } else { 120 };
                        if prev == 0 || n.saturating_sub(prev) >= min_gap {
                            LAST_PRESSURE_FRAME.store(n, Ordering::Relaxed);
                            super::mtl::log_memory_snapshot_full(&format!("ios-pressure#{n}"));
                            d3d12_metal::metal::pipeline::trim_caches();
                            crate::dxgi::adapter::notify_video_memory_budget_change();
                        }
                    }
                }
            }
            if n == 120 || n == 240 || n % 600 == 0 {
                if d3d12_metal::metal::pipeline::pso_cache_stats_if_initialized().is_some() {
                    if let Ok(cache) = d3d12_metal::metal::pipeline::pso_cache() {
                        cache.flush_incremental_async();
                    }
                }
            }
            if n % 600 == 0 && d3d12_metal::metal::encstats::enabled() {
                d3d12_metal::metal::encstats::dump(600);
            }
            if d3d12_metal::metal::passtiming::enabled()
                || d3d12_metal::metal::pipeline::lifecycle::enabled()
            {
                d3d12_metal::metal::passtiming::frame_mark();
                if n % 600 == 0
                    && d3d12_metal::metal::passtiming::env_enabled()
                    && !d3d12_metal::metal::passtiming::programmatic_enabled()
                {
                    d3d12_metal::metal::passtiming::dump(600);
                }
            }
            drop(st);
            if let Some(csv) = frame_csv_logger() {
                let now_ns = crate::hitch::now_ns();
                let gpu_busy_total_ns = d3d12_metal::metal::queue::perf_meter_total_busy_ns();
                if let Ok(mut guard) = csv.lock() {
                    guard.record_frame(n, now_ns, present_ns, sync, gpu_busy_total_ns, captured);
                }
            }
            crate::present::on_present_with_sync_and_capture(
                crate::present::PresentApi::D3d12,
                s.hwnd,
                present_ns,
                sync,
                captured,
            );
            S_OK
        }
        Err(e) => {
            if !st.occluded_logged {
                log::warn!(target: "d3d", "Present: {e} -> DXGI_STATUS_OCCLUDED");
                st.occluded_logged = true;
            }
            DXGI_STATUS_OCCLUDED
        }
    }
}

pub use crate::present::{register_present_hook, PresentHook};

unsafe extern "win64" fn present(this: PS, sync: u32, flags: u32) -> HRESULT {
    crate::shadow::guard_host("dxgi Present");
    do_present(this, sync, flags)
}

unsafe extern "win64" fn present1(this: PS, sync: u32, flags: u32, _params: *const c_void) -> HRESULT {
    crate::shadow::guard_host("dxgi Present1");
    do_present(this, sync, flags)
}

unsafe extern "win64" fn get_buffer(this: PS, i: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let st = Obj::get(this).st.lock().unwrap();
    let Some(b) = st.buffers.get(i as usize) else {
        return failed!(DXGI_ERROR_INVALID_CALL, "IDXGISwapChain::GetBuffer({i}): only {} buffers", st.buffers.len());
    };
    let hr = query_out_obj(*b, riid, out);
    tr!(Call::GetSwapChainBuffer { swapchain: this as u64, index: i, resource: tr::created(hr, out).unwrap_or(0) });
    hr
}

unsafe fn alt_enter_try_add_ref(sc_ptr: usize) -> bool {
    crate::dxgi::try_inc_refcount(&(*(sc_ptr as PS)).refs)
}

unsafe fn alt_enter_toggle(sc_ptr: usize) -> HRESULT {
    let this = sc_ptr as PS;
    let is_fs = Obj::get(this).st.lock().unwrap().fs.windowed == FALSE;
    set_fullscreen_state(this, if is_fs { FALSE } else { TRUE }, std::ptr::null_mut())
}

unsafe fn alt_enter_release(sc_ptr: usize) {
    Obj::release(sc_ptr as PS);
}

unsafe extern "win64" fn set_fullscreen_state(this: PS, fullscreen: BOOL, target: *mut c_void) -> HRESULT {
    let want_fs = fullscreen != 0;
    // Microsoft Learn: `pTarget` MUST be NULL when `Fullscreen` is FALSE.
    if !want_fs && !target.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let s = Obj::get(this);
    let target_mon = if want_fs {
        if !target.is_null() {
            let Some(m) = crate::dxgi::adapter::output_monitor(target) else {
                return DXGI_ERROR_INVALID_CALL;
            };
            Some(m)
        } else {
            Some(crate::dxgi::adapter::monitor_for_hwnd(s.hwnd))
        }
    } else {
        None
    };

    let (
        prev_fs,
        old_target,
        allow_switch,
        desired_mode,
        prev_fs_rect,
        prev_non_native,
        saved_rects_to_restore,
        fs_logical_rect,
        was_non_native,
    ) = {
        let mut st = s.st.lock().unwrap();
        let prev_fs = st.fs.windowed == FALSE;
        st.fs.windowed = if want_fs { FALSE } else { TRUE };
        let old_target = if want_fs {
            if !target.is_null() {
                com_add_ref(target);
            }
            std::mem::replace(&mut st.fs_target, target as usize)
        } else {
            std::mem::replace(&mut st.fs_target, 0)
        };
        let allow_switch = (st.desc.flags & DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH) != 0;
        let desired = st
            .fs_mode
            .target_mode_size
            .or_else(|| (st.desc.width > 0 && st.desc.height > 0).then_some((st.desc.width, st.desc.height)));
        let prev_fs_rect = st.fs_mode.fs_logical_rect;
        let prev_non_native = st.fs_mode.non_native_mode;
        let restore = if !want_fs { st.fs_mode.saved_win_rects.take() } else { None };
        let fs_rect = if !want_fs { st.fs_mode.fs_logical_rect.take() } else { None };
        let was_non_native = if !want_fs {
            std::mem::replace(&mut st.fs_mode.non_native_mode, false)
        } else {
            false
        };
        if let Some(ref mon) = target_mon {
            st.sc.set_refresh_hz(mon.refresh_hz.max(1));
        }
        (
            prev_fs,
            old_target,
            allow_switch,
            desired,
            prev_fs_rect,
            prev_non_native,
            restore,
            fs_rect,
            was_non_native,
        )
    };
    if old_target != 0 {
        com_release(old_target as *mut c_void);
    }

    if crate::macos::single_surface_mode() {
        if prev_fs != want_fs {
            log::info!(
                target: "d3d",
                "IDXGISwapChain::SetFullscreenState({}) -> S_OK (locked single-surface mode)",
                if want_fs { "TRUE" } else { "FALSE" }
            );
        }
        return S_OK;
    }

    if want_fs {
        if let Some(mon) = target_mon {
            let (expected_rect, expected_non_native) =
                crate::dxgi::swapchain::compute_fullscreen_logical_rect(&mon, allow_switch, desired_mode);
            let unchanged = prev_fs
                && prev_fs_rect == Some(expected_rect)
                && prev_non_native == expected_non_native;
            if !unchanged {
                let (prev_rects, logical_rect, non_native) =
                    crate::dxgi::swapchain::enter_fullscreen_window(s.hwnd, &mon, allow_switch, desired_mode);
                let mut st = s.st.lock().unwrap();
                if st.fs_mode.saved_win_rects.is_none() {
                    st.fs_mode.saved_win_rects = prev_rects;
                }
                st.fs_mode.fs_logical_rect = Some(logical_rect);
                st.fs_mode.non_native_mode = non_native;
            }
        }
    } else if prev_fs {
        crate::dxgi::swapchain::exit_fullscreen_window(
            s.hwnd,
            saved_rects_to_restore,
            fs_logical_rect,
            was_non_native,
        );
        s.st.lock().unwrap().sc.set_refresh_hz(refresh_hz_for_hwnd(s.hwnd));
    }

    if prev_fs != want_fs {
        log::info!(
            target: "d3d",
            "IDXGISwapChain::SetFullscreenState({}) -> S_OK (hwnd {:#x})",
            if want_fs { "TRUE" } else { "FALSE" },
            s.hwnd
        );
    }
    S_OK
}

unsafe extern "win64" fn get_fullscreen_state(this: PS, fullscreen: *mut BOOL, target: *mut *mut c_void) -> HRESULT {
    let s = Obj::get(this);
    let (is_fs, saved_target) = {
        let st = s.st.lock().unwrap();
        (st.fs.windowed == FALSE, st.fs_target)
    };
    if !fullscreen.is_null() {
        std::ptr::write_unaligned(fullscreen, if is_fs { TRUE } else { FALSE });
    }
    if !target.is_null() {
        std::ptr::write_unaligned(target, std::ptr::null_mut());
        if is_fs {
            if saved_target != 0 {
                com_add_ref(saved_target as *mut c_void);
                std::ptr::write_unaligned(target, saved_target as *mut c_void);
            } else {
                let _ = get_containing_output(this, target);
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn get_desc(this: PS, out: *mut SwapChainDesc) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = Obj::get(this);
    let st = s.st.lock().unwrap();
    let d = st.desc;
    std::ptr::write_unaligned(
        out,
        SwapChainDesc {
            width: d.width,
            height: d.height,
            refresh_num: st.fs.refresh_num,
            refresh_den: st.fs.refresh_den,
            format: d.format,
            scanline_ordering: st.fs.scanline_ordering,
            scaling: st.fs.scaling,
            sample_count: d.sample_count,
            sample_quality: d.sample_quality,
            buffer_usage: d.buffer_usage,
            buffer_count: d.buffer_count,
            output_window: s.hwnd,
            windowed: st.fs.windowed,
            swap_effect: d.swap_effect,
            flags: d.flags,
        },
    );
    S_OK
}

unsafe fn do_resize(this: PS, count: u32, w: u32, h: u32, fmt: u32, flags: u32) -> HRESULT {
    super::cs::flush();
    let s = Obj::get(this);
    let mut st = s.st.lock().unwrap();
    if (flags ^ st.desc.flags) & IMMUTABLE_RESIZE_FLAGS != 0 {
        return failed!(
            E_INVALIDARG,
            "ResizeBuffers: cannot change immutable swapchain flags (old {:#x}, new {flags:#x})",
            st.desc.flags
        );
    }
    for (i, b) in st.buffers.iter().enumerate() {
        let refs = (**b).refs.load(Ordering::Acquire);
        if refs > 1 {
            return failed!(DXGI_ERROR_INVALID_CALL, "ResizeBuffers: back buffer {i} still has {} outstanding references", refs - 1);
        }
    }
    let (mut w, mut h) = (w, h);
    if w == 0 || h == 0 {
        let (cw, ch) = crate::macos::hwnd_client_size_px(s.hwnd).unwrap_or((st.desc.width, st.desc.height));
        if w == 0 {
            w = cw.max(8);
        }
        if h == 0 {
            h = ch.max(8);
        }
    }
    let count = if count == 0 { st.desc.buffer_count } else { count.clamp(2, 16) };
    let fmt = if fmt == 0 { st.desc.format } else { fmt };
    if let Err(e) = st.sc.resize(w, h, fmt, count, &main_sync) {
        return failed!(DXGI_ERROR_INVALID_CALL, "ResizeBuffers({count}, {w}x{h}, {}): {e}", d3d12_metal::format::name(fmt));
    }
    st.fg.clear_outputs();
    st.sc.set_refresh_hz(refresh_hz_for_hwnd(s.hwnd));
    for b in std::mem::take(&mut st.buffers) {
        Obj::release(b);
    }
    st.buffers = wrap_buffers(&st.sc);
    st.desc.width = w;
    st.desc.height = h;
    st.desc.format = fmt;
    st.desc.buffer_count = count;
    st.desc.flags = flags;
    st.source_size = (w, h);
    st.fs_mode.target_mode_size = None;
    crate::macos::set_window_swapchain_size(s.hwnd, w, h);
    log::info!(target: "d3d", "ResizeBuffers -> {w}x{h} {} x{count}", d3d12_metal::format::name(fmt));
    S_OK
}

unsafe extern "win64" fn resize_buffers(this: PS, count: u32, w: u32, h: u32, fmt: u32, flags: u32) -> HRESULT {
    tr!(Call::ResizeBuffers { swapchain: this as u64, count, width: w, height: h, format: fmt, flags });
    do_resize(this, count, w, h, fmt, flags)
}

unsafe extern "win64" fn resize_buffers1(this: PS, count: u32, w: u32, h: u32, fmt: u32, flags: u32, _masks: *const u32, _queues: *const *mut c_void) -> HRESULT {
    tr!(Call::ResizeBuffers { swapchain: this as u64, count, width: w, height: h, format: fmt, flags });
    do_resize(this, count, w, h, fmt, flags)
}

unsafe extern "win64" fn resize_target(this: PS, target: *const c_void) -> HRESULT {
    if target.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let mode = std::ptr::read_unaligned(target as *const ModeDesc);
    let s = Obj::get(this);
    let (is_fs, fs_target, allow_switch, tw, th) = {
        let mut st = s.st.lock().unwrap();
        if mode.refresh_num > 0 && mode.refresh_den > 0 {
            st.fs.refresh_num = mode.refresh_num;
            st.fs.refresh_den = mode.refresh_den;
        }
        if mode.scanline_ordering != 0 {
            st.fs.scanline_ordering = mode.scanline_ordering;
        }
        if mode.scaling != 0 {
            st.fs.scaling = mode.scaling;
        }
        let tw = if mode.width > 0 { mode.width } else { st.desc.width };
        let th = if mode.height > 0 { mode.height } else { st.desc.height };
        if tw > 0 && th > 0 {
            st.fs_mode.target_mode_size = Some((tw, th));
        }
        let fs_target = st.fs_target;
        if fs_target != 0 {
            com_add_ref(fs_target as *mut c_void);
        }
        (
            st.fs.windowed == FALSE,
            fs_target,
            (st.desc.flags & DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH) != 0,
            tw,
            th,
        )
    };
    log::info!(
        target: "d3d",
        "IDXGISwapChain::ResizeTarget(hwnd {:#x}, {tw}x{th}, {}/{} Hz, fs={is_fs})",
        s.hwnd,
        mode.refresh_num,
        mode.refresh_den,
    );
    let fs_update = crate::dxgi::swapchain::apply_resize_target_window(
        s.hwnd,
        is_fs,
        fs_target as *mut c_void,
        allow_switch,
        tw,
        th,
    );
    if fs_target != 0 {
        com_release(fs_target as *mut c_void);
    }
    if let Some((logical_rect, nn)) = fs_update {
        let mut st = s.st.lock().unwrap();
        st.fs_mode.fs_logical_rect = Some(logical_rect);
        st.fs_mode.non_native_mode = nn;
    }
    S_OK
}

unsafe extern "win64" fn get_containing_output(this: PS, out: *mut *mut c_void) -> HRESULT {
    let s = Obj::get(this);
    crate::dxgi::adapter::output_for_hwnd(s.factory as *mut Obj<Factory>, s.hwnd, out)
}

unsafe extern "win64" fn get_frame_statistics(this: PS, out: *mut crate::dxgi::adapter::FrameStatistics) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let s = Obj::get(this);
    let pr = s.st.lock().unwrap().present_refresh;
    let pc = s.presents.load(Ordering::Acquire);
    std::ptr::write_unaligned(out, crate::dxgi::adapter::frame_statistics(pc, pr));
    S_OK
}

unsafe extern "win64" fn get_last_present_count(this: PS, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, Obj::get(this).presents.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn get_desc1(this: PS, out: *mut SwapChainDesc1) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, Obj::get(this).st.lock().unwrap().desc);
    S_OK
}

unsafe extern "win64" fn get_fullscreen_desc(this: PS, out: *mut FullscreenDesc) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, Obj::get(this).st.lock().unwrap().fs);
    S_OK
}

unsafe extern "win64" fn get_hwnd(this: PS, out: *mut HWND) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, Obj::get(this).hwnd as HWND);
    S_OK
}

unsafe extern "win64" fn is_temporary_mono_supported(_this: PS) -> BOOL {
    FALSE
}

unsafe extern "win64" fn set_background_color(this: PS, color: *const [f32; 4]) -> HRESULT {
    if color.is_null() {
        return E_INVALIDARG;
    }
    Obj::get(this).st.lock().unwrap().bg_color = std::ptr::read_unaligned(color);
    S_OK
}

unsafe extern "win64" fn get_background_color(this: PS, out: *mut [f32; 4]) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, Obj::get(this).st.lock().unwrap().bg_color);
    S_OK
}

unsafe extern "win64" fn set_rotation(this: PS, rot: u32) -> HRESULT {
    if !(1..=4).contains(&rot) {
        return DXGI_ERROR_INVALID_CALL;
    }
    Obj::get(this).st.lock().unwrap().rotation = rot;
    S_OK
}

unsafe extern "win64" fn get_rotation(this: PS, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, Obj::get(this).st.lock().unwrap().rotation);
    S_OK
}

unsafe extern "win64" fn set_source_size(this: PS, w: u32, h: u32) -> HRESULT {
    let mut st = Obj::get(this).st.lock().unwrap();
    if w == 0 || h == 0 || w > st.desc.width || h > st.desc.height {
        return E_INVALIDARG;
    }
    st.source_size = (w, h);
    S_OK
}

unsafe extern "win64" fn get_source_size(this: PS, w: *mut u32, h: *mut u32) -> HRESULT {
    if w.is_null() || h.is_null() {
        return E_INVALIDARG;
    }
    let (sw, sh) = Obj::get(this).st.lock().unwrap().source_size;
    std::ptr::write_unaligned(w, sw);
    std::ptr::write_unaligned(h, sh);
    S_OK
}

unsafe extern "win64" fn set_matrix_transform(this: PS, m: *const [f32; 6]) -> HRESULT {
    if m.is_null() {
        return E_INVALIDARG;
    }
    Obj::get(this).st.lock().unwrap().matrix = std::ptr::read_unaligned(m);
    S_OK
}

unsafe extern "win64" fn get_matrix_transform(this: PS, out: *mut [f32; 6]) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, Obj::get(this).st.lock().unwrap().matrix);
    S_OK
}

unsafe extern "win64" fn set_maximum_frame_latency(this: PS, n: u32) -> HRESULT {
    let mut st = Obj::get(this).st.lock().unwrap();
    if st.desc.flags & FLAG_FRAME_LATENCY_WAITABLE_OBJECT == 0 {
        return DXGI_ERROR_INVALID_CALL;
    }
    if n == 0 || n > 16 {
        return failed!(DXGI_ERROR_INVALID_CALL, "SetMaximumFrameLatency({n})");
    }
    let prev = st.max_latency;
    if n > prev {
        let delta = n - prev;
        let mut cur = st.pending_latency_drain.load(Ordering::Acquire);
        let cancel = loop {
            if cur == 0 {
                break 0;
            }
            let c = cur.min(delta);
            match st.pending_latency_drain.compare_exchange_weak(
                cur,
                cur - c,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break c,
                Err(next) => cur = next,
            }
        };
        let release = delta - cancel;
        if release > 0 {
            st.latency.release(release as i32);
        }
    } else if n < prev {
        let mut rem = prev - n;
        while rem > 0 && st.latency.try_take() {
            rem -= 1;
        }
        if rem > 0 {
            st.pending_latency_drain.fetch_add(rem, Ordering::AcqRel);
            // Re-check for any permit released between `try_take` and `fetch_add`.
            while rem > 0 {
                let mut cur = st.pending_latency_drain.load(Ordering::Acquire);
                let took_drain = loop {
                    if cur == 0 {
                        break false;
                    }
                    match st.pending_latency_drain.compare_exchange_weak(
                        cur,
                        cur - 1,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(_) => break true,
                        Err(next) => cur = next,
                    }
                };
                if !took_drain {
                    break;
                }
                if st.latency.try_take() {
                    rem -= 1;
                } else {
                    st.pending_latency_drain.fetch_add(1, Ordering::AcqRel);
                    break;
                }
            }
        }
    }
    log::debug!(target: "d3d", "SetMaximumFrameLatency({n})");
    st.max_latency = n;
    S_OK
}

/// A new handle to the latency semaphore (the caller closes it), or `NULL`
/// if the swap chain was not created with `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`.
unsafe extern "win64" fn get_frame_latency_waitable_object(this: PS) -> HANDLE {
    let st = Obj::get(this).st.lock().unwrap();
    if st.desc.flags & FLAG_FRAME_LATENCY_WAITABLE_OBJECT == 0 {
        return std::ptr::null_mut();
    }
    crate::handles::insert(st.latency.clone())
}

unsafe extern "win64" fn get_maximum_frame_latency(this: PS, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let st = Obj::get(this).st.lock().unwrap();
    if st.desc.flags & FLAG_FRAME_LATENCY_WAITABLE_OBJECT == 0 {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, st.max_latency);
    S_OK
}

unsafe extern "win64" fn get_current_back_buffer_index(this: PS) -> u32 {
    Obj::get(this).st.lock().unwrap().sc.current as u32
}

/// Report DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT (1) for standard
/// SDR and HDR RGB color spaces backed by CoreGraphics / `CAMetalLayer`.
unsafe extern "win64" fn check_color_space_support(_this: PS, cs: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let supported = if d3d12_metal::metal::swapchain::color_space_supported(cs) { 1 } else { 0 };
    std::ptr::write_unaligned(out, supported);
    log::debug!(target: "d3d", "CheckColorSpaceSupport({cs}) -> {supported}");
    S_OK
}

unsafe extern "win64" fn set_color_space1(this: PS, cs: u32) -> HRESULT {
    let mut st = Obj::get(this).st.lock().unwrap();
    if let Err(e) = st.sc.set_color_space(cs, &main_sync) {
        return failed!(E_INVALIDARG, "SetColorSpace1({cs}): {e}");
    }
    st.color_space = cs;
    S_OK
}

unsafe extern "win64" fn set_hdr_metadata(_this: PS, ty: u32, size: u32, _data: *const c_void) -> HRESULT {
    log::debug!(target: "d3d", "SetHDRMetaData(type {ty}, {size} bytes)");
    S_OK
}

/// Pure-integer leaf `IDXGISwapChain` COM methods (`<= 8` integer args, no XMM args,
/// never re-enter guest code) eligible for `DF_PLAIN`.
///
/// `Present`/`Present1`/`ResizeBuffers*`/`SetFullscreenState`/`GetFullscreenState`/
/// `SetColorSpace1` are intentionally excluded because they may invoke guest hooks,
/// AppKit sync hops, or COM `AddRef`/`Release` on guest `IDXGIOutput*` targets.
pub(crate) fn plain_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        vec![
            get_parent as *const () as usize,
            get_device_sc as *const () as usize,
            get_buffer as *const () as usize,
            get_desc as *const () as usize,
            get_desc1 as *const () as usize,
            get_fullscreen_desc as *const () as usize,
            get_hwnd as *const () as usize,
            get_last_present_count as *const () as usize,
            get_frame_statistics as *const () as usize,
            is_temporary_mono_supported as *const () as usize,
            get_rotation as *const () as usize,
            set_rotation as *const () as usize,
            get_source_size as *const () as usize,
            set_source_size as *const () as usize,
            get_maximum_frame_latency as *const () as usize,
            set_maximum_frame_latency as *const () as usize,
            get_frame_latency_waitable_object as *const () as usize,
            get_current_back_buffer_index as *const () as usize,
            check_color_space_support as *const () as usize,
            set_hdr_metadata as *const () as usize,
        ]
        .into_boxed_slice()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_surface_mode_allows_fullscreen_and_windowed_transitions() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let prev_headless = std::env::var_os("PORT_HEADLESS");
        std::env::set_var("PORT_HEADLESS", "1");
        crate::macos::with_single_surface_mode(true, || unsafe {
            let mut factory: *mut c_void = std::ptr::null_mut();
            let mut device: *mut c_void = std::ptr::null_mut();
            let mut queue: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut factory), S_OK);
            assert_eq!(
                crate::d3d12::D3D12CreateDevice(std::ptr::null_mut(), 0xb000, &crate::d3d12::vtables::IID_ID3D12Device, &mut device),
                S_OK
            );
            let qd = d3d12_metal::types::CommandQueueDesc { Type: 0, Priority: 0, Flags: 0, NodeMask: 0 };
            let create_q: unsafe extern "win64" fn(*mut c_void, *const d3d12_metal::types::CommandQueueDesc, *const Guid, *mut *mut c_void) -> HRESULT =
                std::mem::transmute((*(device as *const *const usize)).add(8).read());
            assert_eq!(create_q(device, &qd, &crate::d3d12::vtables::IID_ID3D12CommandQueue, &mut queue), S_OK);

            let desc = SwapChainDesc1 {
                width: 1600,
                height: 736,
                format: 28,
                sample_count: 1,
                buffer_usage: 0x20,
                buffer_count: 2,
                swap_effect: 4,
                ..Default::default()
            };
            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(create(factory as *mut Obj<Factory>, queue, 0, desc, None, &mut sc), S_OK);
            let sc_obj = sc as PS;

            // Default windowed -> GetFullscreenState FALSE
            let mut is_fs: BOOL = TRUE;
            let mut target: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_fullscreen_state(sc_obj, &mut is_fs, &mut target), S_OK);
            assert_eq!(is_fs, FALSE);
            assert!(target.is_null());

            // Transition to Fullscreen succeeds (S_OK, no 0x887a0022!) and GetFullscreenState matches
            assert_eq!(set_fullscreen_state(sc_obj, TRUE, std::ptr::null_mut()), S_OK);
            assert_eq!(get_fullscreen_state(sc_obj, &mut is_fs, &mut target), S_OK);
            assert_eq!(is_fs, TRUE);
            assert!(!target.is_null());
            com_release(target);

            let mut legacy = SwapChainDesc::default();
            assert_eq!(get_desc(sc_obj, &mut legacy), S_OK);
            assert_eq!(legacy.windowed, FALSE);
            assert_eq!((legacy.width, legacy.height), (1600, 736));

            // Transition back to Windowed / Borderless succeeds cleanly
            assert_eq!(set_fullscreen_state(sc_obj, FALSE, std::ptr::null_mut()), S_OK);
            assert_eq!(get_fullscreen_state(sc_obj, &mut is_fs, &mut target), S_OK);
            assert_eq!(is_fs, FALSE);
            assert!(target.is_null());
            assert_eq!(get_desc(sc_obj, &mut legacy), S_OK);
            assert_eq!(legacy.windowed, TRUE);

            com_release(sc);
            com_release(queue);
            com_release(device);
            com_release(factory);
        });
        match prev_headless {
            Some(v) => std::env::set_var("PORT_HEADLESS", v),
            None => std::env::remove_var("PORT_HEADLESS"),
        }
    }

    #[test]
    fn desktop_mode_allows_fullscreen_and_windowed_transitions() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let prev_headless = std::env::var_os("PORT_HEADLESS");
        std::env::set_var("PORT_HEADLESS", "1");
        crate::macos::with_single_surface_mode(false, || unsafe {
            let mut factory: *mut c_void = std::ptr::null_mut();
            let mut device: *mut c_void = std::ptr::null_mut();
            let mut queue: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut factory), S_OK);
            assert_eq!(
                crate::d3d12::D3D12CreateDevice(std::ptr::null_mut(), 0xb000, &crate::d3d12::vtables::IID_ID3D12Device, &mut device),
                S_OK
            );
            let qd = d3d12_metal::types::CommandQueueDesc { Type: 0, Priority: 0, Flags: 0, NodeMask: 0 };
            let create_q: unsafe extern "win64" fn(*mut c_void, *const d3d12_metal::types::CommandQueueDesc, *const Guid, *mut *mut c_void) -> HRESULT =
                std::mem::transmute((*(device as *const *const usize)).add(8).read());
            assert_eq!(create_q(device, &qd, &crate::d3d12::vtables::IID_ID3D12CommandQueue, &mut queue), S_OK);

            let desc = SwapChainDesc1 {
                width: 1280,
                height: 720,
                format: 28,
                sample_count: 1,
                buffer_usage: 0x20,
                buffer_count: 2,
                swap_effect: 4,
                ..Default::default()
            };
            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(create(factory as *mut Obj<Factory>, queue, 0, desc, None, &mut sc), S_OK);
            let sc_obj = sc as PS;

            let mut is_fs: BOOL = TRUE;
            let mut target: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_fullscreen_state(sc_obj, &mut is_fs, &mut target), S_OK);
            assert_eq!(is_fs, FALSE);
            assert!(target.is_null());

            // Desktop mode SetFullscreenState(TRUE) now returns S_OK and exposes containing IDXGIOutput.
            assert_eq!(set_fullscreen_state(sc_obj, TRUE, std::ptr::null_mut()), S_OK);
            assert_eq!(get_fullscreen_state(sc_obj, &mut is_fs, &mut target), S_OK);
            assert_eq!(is_fs, TRUE);
            assert!(!target.is_null());
            com_release(target);

            let mut legacy = SwapChainDesc::default();
            assert_eq!(get_desc(sc_obj, &mut legacy), S_OK);
            assert_eq!(legacy.windowed, FALSE);
            assert_eq!((legacy.width, legacy.height), (1280, 720));

            // Transition back to windowed restores state cleanly.
            assert_eq!(set_fullscreen_state(sc_obj, FALSE, std::ptr::null_mut()), S_OK);
            assert_eq!(get_fullscreen_state(sc_obj, &mut is_fs, &mut target), S_OK);
            assert_eq!(is_fs, FALSE);
            assert!(target.is_null());
            assert_eq!(get_desc(sc_obj, &mut legacy), S_OK);
            assert_eq!(legacy.windowed, TRUE);

            com_release(sc);
            com_release(queue);
            com_release(device);
            com_release(factory);
        });
        match prev_headless {
            Some(v) => std::env::set_var("PORT_HEADLESS", v),
            None => std::env::remove_var("PORT_HEADLESS"),
        }
    }

    #[test]
    fn frame_csv_logger_formats_header_rows_and_gpu_busy_deltas() {
        let mut logger = FrameCsvLogger::new(Vec::new(), Some(500_000)).expect("header write");
        // Frame 1: dt_ms == 0.000, gpu_busy delta == 2.500 ms (3_000_000 - 500_000), captured == false.
        logger.record_frame(1, 10_000_000, 234_000, 1, Some(3_000_000), false);
        // Frame 2: dt_ms == 16.500 ms, present_ms == 0.075 ms, sync == 0, gpu_busy delta == 9.750 ms, captured == true.
        logger.record_frame(2, 26_500_000, 75_000, 0, Some(12_750_000), true);
        // Frame 3: GPU busy unavailable -> empty column (no fabricated zero), captured == false.
        logger.record_frame(3, 39_000_000, 50_000, 0, None, false);

        let csv = String::from_utf8(logger.writer).expect("valid utf8");
        assert_eq!(
            csv,
            concat!(
                "frame,elapsed_ms,dt_ms,present_ms,sync,gpu_busy_ms,captured\n",
                "1,10.000,0.000,0.234,1,2.500,0\n",
                "2,26.500,16.500,0.075,0,9.750,1\n",
                "3,39.000,12.500,0.050,0,,0\n",
            )
        );
    }

    #[test]
    fn frame_csv_logger_create_writes_file_and_reads_env() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("PORT_FRAME_CSV");
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("PORT_FRAME_CSV", v),
                    None => std::env::remove_var("PORT_FRAME_CSV"),
                }
            }
        }
        let _restore = Restore(prev);

        std::env::remove_var("PORT_FRAME_CSV");
        assert_eq!(frame_csv_path_from_env(), None, "PORT_FRAME_CSV must default off");

        let dir = std::env::temp_dir().join(format!(
            "port-frame-csv-test-{}",
            std::process::id()
        ));
        let path = dir.join("nested").join("frames.csv");
        let _ = std::fs::remove_dir_all(&dir);

        std::env::set_var("PORT_FRAME_CSV", &path);
        assert_eq!(frame_csv_path_from_env().as_deref(), Some(path.as_path()));

        let mut logger = FrameCsvLogger::create(&path, None).expect("create csv file");
        logger.record_frame(1, 1_500_000, 120_000, 1, None, false);
        logger.record_frame(2, 18_167_000, 90_000, 1, Some(4_250_000), true);
        drop(logger);

        let body = std::fs::read_to_string(&path).expect("read csv file");
        assert_eq!(
            body,
            concat!(
                "frame,elapsed_ms,dt_ms,present_ms,sync,gpu_busy_ms,captured\n",
                "1,1.500,0.000,0.120,1,,0\n",
                "2,18.167,16.667,0.090,1,4.250,1\n",
            )
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_maximum_frame_latency_drains_available_and_in_flight_permits() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let prev_headless = std::env::var_os("PORT_HEADLESS");
        std::env::set_var("PORT_HEADLESS", "1");
        unsafe {
            let mut factory: *mut c_void = std::ptr::null_mut();
            let mut device: *mut c_void = std::ptr::null_mut();
            let mut queue: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut factory), S_OK);
            assert_eq!(
                crate::d3d12::D3D12CreateDevice(std::ptr::null_mut(), 0xb000, &crate::d3d12::vtables::IID_ID3D12Device, &mut device),
                S_OK
            );
            let qd = d3d12_metal::types::CommandQueueDesc { Type: 0, Priority: 0, Flags: 0, NodeMask: 0 };
            let create_q: unsafe extern "win64" fn(*mut c_void, *const d3d12_metal::types::CommandQueueDesc, *const Guid, *mut *mut c_void) -> HRESULT =
                std::mem::transmute((*(device as *const *const usize)).add(8).read());
            assert_eq!(create_q(device, &qd, &crate::d3d12::vtables::IID_ID3D12CommandQueue, &mut queue), S_OK);

            let desc = SwapChainDesc1 {
                width: 64,
                height: 64,
                format: 28,
                sample_count: 1,
                buffer_usage: 0x20,
                buffer_count: 3,
                swap_effect: 4,
                flags: FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                ..Default::default()
            };
            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(create(factory as *mut Obj<Factory>, queue, 0, desc, None, &mut sc), S_OK);
            let sc_obj = sc as PS;
            let waitable = get_frame_latency_waitable_object(sc_obj);
            assert!(!waitable.is_null());

            // 1. Default waitable latency is 1 -> raise to 3 -> lower to 1 while all permits available.
            assert_eq!(set_maximum_frame_latency(sc_obj, 3), S_OK);
            assert_eq!(set_maximum_frame_latency(sc_obj, 1), S_OK);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(waitable, 0), 0);
            assert_eq!(
                crate::kernel32::threads::WaitForSingleObject(waitable, 0),
                0x102,
                "lowering max_latency from 3->1 must drain 2 excess available permits"
            );

            // Restore the 1 permit we consumed by presenting once and waiting for GPU completion.
            assert_eq!(do_present(sc_obj, 0, 0), S_OK);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(waitable, 5000), 0);

            // 2. Raise to 3, consume all 3 permits (1 already held + 2 newly released), lower to 1
            //    BEFORE presenting the 3 frames so the 2 excess permits must be swallowed on completion.
            assert_eq!(set_maximum_frame_latency(sc_obj, 3), S_OK);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(waitable, 0), 0);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(waitable, 0), 0);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(waitable, 0), 0x102);

            assert_eq!(set_maximum_frame_latency(sc_obj, 1), S_OK);
            for _ in 0..3 {
                assert_eq!(do_present(sc_obj, 0, 0), S_OK);
            }
            {
                let st = Obj::get(sc_obj).st.lock().unwrap();
                st.sc.queue.wait_idle();
            }
            // Wait for the single surviving permit, then confirm no extra permits leaked through.
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(waitable, 5000), 0);
            // Give libdispatch a brief moment in case any spurious release was queued.
            std::thread::sleep(std::time::Duration::from_millis(10));
            assert_eq!(
                crate::kernel32::threads::WaitForSingleObject(waitable, 0),
                0x102,
                "lowering max_latency with in-flight frames must swallow excess completion releases"
            );

            crate::handles::close(waitable);
            com_release(sc);
            com_release(queue);
            com_release(device);
            com_release(factory);
        }
        match prev_headless {
            Some(v) => std::env::set_var("PORT_HEADLESS", v),
            None => std::env::remove_var("PORT_HEADLESS"),
        }
    }

    #[test]
    fn d3d12_swapchain_queue_type_latency_flags_present_and_resize_conformance() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let prev_headless = std::env::var_os("PORT_HEADLESS");
        std::env::set_var("PORT_HEADLESS", "1");
        unsafe {
            let mut factory: *mut c_void = std::ptr::null_mut();
            let mut device: *mut c_void = std::ptr::null_mut();
            let mut direct_q: *mut c_void = std::ptr::null_mut();
            let mut compute_q: *mut c_void = std::ptr::null_mut();
            let mut copy_q: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut factory), S_OK);
            assert_eq!(
                crate::d3d12::D3D12CreateDevice(std::ptr::null_mut(), 0xb000, &crate::d3d12::vtables::IID_ID3D12Device, &mut device),
                S_OK
            );
            let create_q: unsafe extern "win64" fn(*mut c_void, *const d3d12_metal::types::CommandQueueDesc, *const Guid, *mut *mut c_void) -> HRESULT =
                std::mem::transmute((*(device as *const *const usize)).add(8).read());
            let qd_direct = d3d12_metal::types::CommandQueueDesc { Type: 0, Priority: 0, Flags: 0, NodeMask: 0 };
            let qd_compute = d3d12_metal::types::CommandQueueDesc { Type: 2, Priority: 0, Flags: 0, NodeMask: 0 };
            let qd_copy = d3d12_metal::types::CommandQueueDesc { Type: 3, Priority: 0, Flags: 0, NodeMask: 0 };
            assert_eq!(create_q(device, &qd_direct, &crate::d3d12::vtables::IID_ID3D12CommandQueue, &mut direct_q), S_OK);
            assert_eq!(create_q(device, &qd_compute, &crate::d3d12::vtables::IID_ID3D12CommandQueue, &mut compute_q), S_OK);
            assert_eq!(create_q(device, &qd_copy, &crate::d3d12::vtables::IID_ID3D12CommandQueue, &mut copy_q), S_OK);

            let base_desc = SwapChainDesc1 {
                width: 64,
                height: 64,
                format: 28,
                sample_count: 1,
                buffer_usage: 0x20,
                buffer_count: 2,
                swap_effect: 4,
                flags: 0,
                ..Default::default()
            };
            // Compute and copy queues must be rejected with DXGI_ERROR_INVALID_CALL.
            let mut bad_sc: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(create(factory as *mut Obj<Factory>, compute_q, 0, base_desc, None, &mut bad_sc), DXGI_ERROR_INVALID_CALL);
            assert!(bad_sc.is_null());
            bad_sc = 0x1usize as *mut c_void;
            assert_eq!(create(factory as *mut Obj<Factory>, copy_q, 0, base_desc, None, &mut bad_sc), DXGI_ERROR_INVALID_CALL);
            assert!(bad_sc.is_null());

            // Non-waitable swapchain: waitable handle is NULL, latency getters/setters fail with DXGI_ERROR_INVALID_CALL.
            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(create(factory as *mut Obj<Factory>, direct_q, 0, base_desc, None, &mut sc), S_OK);
            let sc_obj = sc as PS;
            assert!(get_frame_latency_waitable_object(sc_obj).is_null());
            assert_eq!(set_maximum_frame_latency(sc_obj, 2), DXGI_ERROR_INVALID_CALL);
            let mut max_lat = 0xDEADu32;
            assert_eq!(get_maximum_frame_latency(sc_obj, &mut max_lat), DXGI_ERROR_INVALID_CALL);
            assert_eq!(max_lat, 0xDEAD);

            // Present rejects SyncInterval > 4 (even with DXGI_PRESENT_TEST).
            assert_eq!(do_present(sc_obj, 5, DXGI_PRESENT_TEST), DXGI_ERROR_INVALID_CALL);
            assert_eq!(do_present(sc_obj, 4, DXGI_PRESENT_TEST), S_OK);

            // SetFullscreenState(FALSE, non-null target) returns DXGI_ERROR_INVALID_CALL.
            let mut out_mon: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::dxgi::adapter::primary_output(factory as *mut Obj<Factory>, &mut out_mon), S_OK);
            assert_eq!(set_fullscreen_state(sc_obj, FALSE, out_mon), DXGI_ERROR_INVALID_CALL);

            // ResizeBuffers rejects toggling immutable flags (WAITABLE / ALLOW_TEARING) with E_INVALIDARG.
            assert_eq!(do_resize(sc_obj, 2, 64, 64, 28, FLAG_FRAME_LATENCY_WAITABLE_OBJECT), E_INVALIDARG);
            assert_eq!(do_resize(sc_obj, 2, 64, 64, 28, FLAG_ALLOW_TEARING), E_INVALIDARG);
            assert_eq!(do_resize(sc_obj, 2, 64, 64, 28, 0), S_OK);

            com_release(out_mon);
            com_release(sc);
            com_release(copy_q);
            com_release(compute_q);
            com_release(direct_q);
            com_release(device);
            com_release(factory);
        }
        match prev_headless {
            Some(v) => std::env::set_var("PORT_HEADLESS", v),
            None => std::env::remove_var("PORT_HEADLESS"),
        }
    }

    #[test]
    fn resize_target_fullscreen_message_ordering_and_alt_enter_mwa() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let prev_headless = std::env::var_os("PORT_HEADLESS");
        std::env::set_var("PORT_HEADLESS", "1");

        static MSG_LOG: Mutex<Vec<(u32, usize, isize)>> = Mutex::new(Vec::new());
        unsafe extern "win64" fn sc_wndproc(
            h: HWND,
            msg: u32,
            wp: crate::user32::WPARAM,
            lp: crate::user32::LPARAM,
        ) -> crate::user32::LRESULT {
            if matches!(
                msg,
                crate::user32::wm::DISPLAYCHANGE
                    | crate::user32::wm::WINDOWPOSCHANGING
                    | crate::user32::wm::WINDOWPOSCHANGED
                    | crate::user32::wm::MOVE
                    | crate::user32::wm::SIZE
            ) {
                MSG_LOG.lock().unwrap().push((msg, wp, lp));
            }
            crate::user32::defproc::DefWindowProcW(h, msg, wp, lp)
        }

        let d = crate::macos::display::build_displays(
            &[crate::macos::display::ScreenDesc {
                id: 985,
                frame_pt: (0.0, 0.0, 3440.0, 1440.0),
                visible_pt: (0.0, 0.0, 3440.0, 1400.0),
                backing_scale: 1.0,
                refresh_hz: 175,
                name: "Ultrawide".into(),
            }],
            28.0,
            true,
        );

        crate::macos::display::with_test_displays(d, || {
            crate::macos::with_single_surface_mode(false, || {
                std::thread::spawn(|| unsafe {
                    use crate::user32::{class, defproc, window, wm, ws, RECT};
                    MSG_LOG.lock().unwrap().clear();
                    let cls = crate::strings::to_wide_z("DxgiResizeTargetOrderCls");
                    let wc = class::WNDCLASSEX {
                        cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
                        style: 0,
                        wndproc: crate::user32::register_typed_host_wndproc(sc_wndproc),
                        cls_extra: 0,
                        wnd_extra: 0,
                        instance: 0,
                        icon: 0,
                        cursor: 0,
                        background: 0,
                        menu_name: 0,
                        class_name: cls.as_ptr() as usize,
                        icon_sm: 0,
                    };
                    let _ = class::RegisterClassExW(&wc);
                    let hwnd = window::CreateWindowExW(
                        0,
                        cls.as_ptr(),
                        std::ptr::null(),
                        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::VISIBLE,
                        100,
                        100,
                        1280,
                        720 + 28,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    assert!(!hwnd.is_null());

                    let mut factory: *mut c_void = std::ptr::null_mut();
                    let mut device: *mut c_void = std::ptr::null_mut();
                    let mut queue: *mut c_void = std::ptr::null_mut();
                    assert_eq!(crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut factory), S_OK);
                    assert_eq!(
                        crate::d3d12::D3D12CreateDevice(std::ptr::null_mut(), 0xb000, &crate::d3d12::vtables::IID_ID3D12Device, &mut device),
                        S_OK
                    );
                    let qd = d3d12_metal::types::CommandQueueDesc { Type: 0, Priority: 0, Flags: 0, NodeMask: 0 };
                    let create_q: unsafe extern "win64" fn(*mut c_void, *const d3d12_metal::types::CommandQueueDesc, *const Guid, *mut *mut c_void) -> HRESULT =
                        std::mem::transmute((*(device as *const *const usize)).add(8).read());
                    assert_eq!(create_q(device, &qd, &crate::d3d12::vtables::IID_ID3D12CommandQueue, &mut queue), S_OK);

                    // Width/Height 0 inherits synchronous HWND client size (1280x720).
                    let desc = SwapChainDesc1 {
                        width: 0,
                        height: 0,
                        format: 28,
                        sample_count: 1,
                        buffer_usage: 0x20,
                        buffer_count: 2,
                        swap_effect: 4,
                        flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH,
                        ..Default::default()
                    };
                    let mut sc: *mut c_void = std::ptr::null_mut();
                    assert_eq!(create(factory as *mut Obj<Factory>, queue, hwnd as usize, desc, None, &mut sc), S_OK);
                    let sc_obj = sc as PS;
                    let mut got = SwapChainDesc1::default();
                    assert_eq!(get_desc1(sc_obj, &mut got), S_OK);
                    assert_eq!((got.width, got.height), (1280, 720));

                    // 1. SetFullscreenState(FALSE, non_null) must fail with DXGI_ERROR_INVALID_CALL.
                    let mut out_ptr: *mut c_void = std::ptr::null_mut();
                    assert_eq!(get_containing_output(sc_obj, &mut out_ptr), S_OK);
                    assert_eq!(set_fullscreen_state(sc_obj, FALSE, out_ptr), DXGI_ERROR_INVALID_CALL);

                    // 1b. Without ResizeTarget, resizing the windowed backbuffers via ResizeBuffers
                    //     must be respected when entering fullscreen with ALLOW_MODE_SWITCH (not
                    //     reverted to creation-time 1280x720).
                    assert_eq!(resize_buffers(sc_obj, 0, 2560, 1440, 0, DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH), S_OK);
                    assert_eq!(set_fullscreen_state(sc_obj, TRUE, out_ptr), S_OK);
                    let mut cr = RECT::default();
                    window::GetClientRect(hwnd, &mut cr);
                    assert_eq!((cr.width(), cr.height()), (2560, 1440));
                    assert_eq!(set_fullscreen_state(sc_obj, FALSE, std::ptr::null_mut()), S_OK);
                    assert_eq!(resize_buffers(sc_obj, 0, 1280, 720, 0, DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH), S_OK);

                    // 2. Windowed ResizeTarget(2560x1080) resizes HWND client & delivers WINDOWPOSCHANGED -> SIZE,
                    //    and ResizeBuffers(0, 0) adopts 2560x1080 automatically.
                    MSG_LOG.lock().unwrap().clear();
                    let uw_mode = ModeDesc { width: 2560, height: 1080, refresh_num: 175, refresh_den: 1, format: 28, ..Default::default() };
                    assert_eq!(resize_target(sc_obj, &uw_mode as *const ModeDesc as *const c_void), S_OK);
                    window::GetClientRect(hwnd, &mut cr);
                    assert_eq!((cr.width(), cr.height()), (2560, 1080));
                    {
                        let msgs: Vec<u32> = MSG_LOG.lock().unwrap().iter().map(|m| m.0).collect();
                        let p_chg = msgs.iter().position(|&m| m == wm::WINDOWPOSCHANGED).expect("WM_WINDOWPOSCHANGED");
                        let p_sz = msgs.iter().position(|&m| m == wm::SIZE).expect("WM_SIZE");
                        assert!(p_chg < p_sz, "WM_WINDOWPOSCHANGED must precede WM_SIZE: {msgs:?}");
                    }
                    assert_eq!(resize_buffers(sc_obj, 0, 0, 0, 0, DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH), S_OK);
                    assert_eq!(get_desc1(sc_obj, &mut got), S_OK);
                    assert_eq!((got.width, got.height), (2560, 1080));

                    // 3. Entering fullscreen with ALLOW_MODE_SWITCH at non-native 2560x1080 on 3440x1440 monitor
                    //    delivers WM_DISPLAYCHANGE(32, 2560, 1080) -> WM_WINDOWPOSCHANGING -> WM_WINDOWPOSCHANGED -> WM_SIZE.
                    MSG_LOG.lock().unwrap().clear();
                    assert_eq!(set_fullscreen_state(sc_obj, TRUE, out_ptr), S_OK);
                    {
                        let log = MSG_LOG.lock().unwrap().clone();
                        let msgs: Vec<u32> = log.iter().map(|m| m.0).collect();
                        let p_dc = msgs.iter().position(|&m| m == wm::DISPLAYCHANGE).expect("WM_DISPLAYCHANGE");
                        let p_wpc = msgs.iter().position(|&m| m == wm::WINDOWPOSCHANGED).expect("WM_WINDOWPOSCHANGED");
                        let p_sz = msgs.iter().position(|&m| m == wm::SIZE).expect("WM_SIZE");
                        assert!(p_dc < p_wpc && p_wpc < p_sz, "bad fullscreen order: {msgs:?}");
                        assert_eq!(log[p_dc].1, 32);
                        assert_eq!((log[p_dc].2 as u32 & 0xFFFF, (log[p_dc].2 as u32) >> 16), (2560, 1080));
                    }

                    // 3b. Reapplying SetFullscreenState(TRUE) with unchanged output & mode is a no-op
                    //     (no duplicate WM_DISPLAYCHANGE / WM_WINDOWPOSCHANGED / WM_SIZE notifications).
                    MSG_LOG.lock().unwrap().clear();
                    assert_eq!(set_fullscreen_state(sc_obj, TRUE, out_ptr), S_OK);
                    assert_eq!(set_fullscreen_state(sc_obj, TRUE, std::ptr::null_mut()), S_OK);
                    assert!(
                        MSG_LOG.lock().unwrap().is_empty(),
                        "unchanged SetFullscreenState(TRUE) must not emit geometry notifications: {:?}",
                        *MSG_LOG.lock().unwrap()
                    );

                    // 4. Fullscreen ResizeTarget(3440x1440) switches logical mode to native 3440x1440 cleanly.
                    MSG_LOG.lock().unwrap().clear();
                    let native_mode = ModeDesc { width: 3440, height: 1440, refresh_num: 0, refresh_den: 0, format: 28, ..Default::default() };
                    assert_eq!(resize_target(sc_obj, &native_mode as *const ModeDesc as *const c_void), S_OK);
                    window::GetClientRect(hwnd, &mut cr);
                    assert_eq!((cr.width(), cr.height()), (3440, 1440));
                    assert_eq!(resize_buffers(sc_obj, 0, 0, 0, 0, DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH), S_OK);
                    assert_eq!(get_desc1(sc_obj, &mut got), S_OK);
                    assert_eq!((got.width, got.height), (3440, 1440));

                    // 5. Leaving fullscreen restores saved windowed client size (2560x1080).
                    assert_eq!(set_fullscreen_state(sc_obj, FALSE, std::ptr::null_mut()), S_OK);
                    window::GetClientRect(hwnd, &mut cr);
                    assert_eq!((cr.width(), cr.height()), (2560, 1080));

                    // 6. Alt+Enter toggles fullscreen unless DXGI_MWA_NO_ALT_ENTER is set on the HWND.
                    let alt_lparam: crate::user32::LPARAM = 1isize << 29;
                    defproc::DefWindowProcW(hwnd, wm::SYSKEYDOWN, 0x0D, alt_lparam);
                    let mut is_fs: BOOL = FALSE;
                    assert_eq!(get_fullscreen_state(sc_obj, &mut is_fs, std::ptr::null_mut()), S_OK);
                    assert_eq!(is_fs, TRUE);

                    // Suppress Alt+Enter with DXGI_MWA_NO_ALT_ENTER -> stays fullscreen.
                    let mwa: unsafe extern "win64" fn(*mut c_void, HWND, u32) -> HRESULT =
                        std::mem::transmute((*(factory as *const *const usize)).add(8).read());
                    assert_eq!(mwa(factory, hwnd, crate::dxgi::DXGI_MWA_NO_ALT_ENTER), S_OK);
                    defproc::DefWindowProcW(hwnd, wm::SYSKEYDOWN, 0x0D, alt_lparam);
                    assert_eq!(get_fullscreen_state(sc_obj, &mut is_fs, std::ptr::null_mut()), S_OK);
                    assert_eq!(is_fs, TRUE);

                    // Clear association -> Alt+Enter returns to windowed.
                    assert_eq!(mwa(factory, std::ptr::null_mut(), 0), S_OK);
                    defproc::DefWindowProcW(hwnd, wm::SYSKEYDOWN, 0x0D, alt_lparam);
                    assert_eq!(get_fullscreen_state(sc_obj, &mut is_fs, std::ptr::null_mut()), S_OK);
                    assert_eq!(is_fs, FALSE);

                    // 7. If a game explicitly positions/resizes its windowed frame BEFORE
                    //    calling SetFullscreenState(FALSE), exiting fullscreen preserves
                    //    that geometry instead of clobbering it back to saved_win_rects.
                    assert_eq!(set_fullscreen_state(sc_obj, TRUE, std::ptr::null_mut()), S_OK);
                    window::SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        120,
                        80,
                        1600,
                        900 + window::nc_insets(ws::CAPTION | ws::THICKFRAME, 0).1,
                        window::SWP_NOZORDER | window::SWP_NOACTIVATE | window::SWP_FRAMECHANGED,
                    );
                    assert_eq!(set_fullscreen_state(sc_obj, FALSE, std::ptr::null_mut()), S_OK);
                    let mut wr = RECT::default();
                    window::GetWindowRect(hwnd, &mut wr);
                    window::GetClientRect(hwnd, &mut cr);
                    assert_eq!((wr.left, wr.top), (120, 80));
                    assert_eq!((cr.width(), cr.height()), (1600, 900));

                    com_release(out_ptr);
                    com_release(sc);
                    com_release(queue);
                    com_release(device);
                    com_release(factory);
                    window::DestroyWindow(hwnd);
                    class::UnregisterClassW(cls.as_ptr(), std::ptr::null_mut());
                })
                .join()
                .unwrap();
            });
        });

        match prev_headless {
            Some(v) => std::env::set_var("PORT_HEADLESS", v),
            None => std::env::remove_var("PORT_HEADLESS"),
        }
    }
}
