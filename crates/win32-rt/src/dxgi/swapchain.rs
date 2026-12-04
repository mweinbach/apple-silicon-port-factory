//! IDXGISwapChain4 on a window's CAMetalLayer (flip model).

use super::Factory;
use crate::d3d12::com::*;
use crate::types::*;
use std::ffi::c_void;

pub const IID_IDXGIDeviceSubObject: Guid = guid("3d3e0379-f9de-4d58-bb6c-18d62992f1a6");
pub const IID_IDXGISwapChain: Guid = guid("310d36a0-d2e7-4c0a-aa04-6a9d23b8886a");
pub const IID_IDXGISwapChain1: Guid = guid("790a45f7-0d42-4876-983a-0a55cfe6f4aa");
pub const IID_IDXGISwapChain2: Guid = guid("a8be2ac4-199f-4946-b331-79599fb98de7");
pub const IID_IDXGISwapChain3: Guid = guid("94d99bdb-f1f8-4ab0-b236-7da0170edab1");
pub const IID_IDXGISwapChain4: Guid = guid("3d585d5a-bd4a-489e-b1f4-3dbcb6452ffb");

pub fn register_names() {
    for (g, n) in [
        (IID_IDXGIDeviceSubObject, "IDXGIDeviceSubObject"),
        (IID_IDXGISwapChain, "IDXGISwapChain"),
        (IID_IDXGISwapChain1, "IDXGISwapChain1"),
        (IID_IDXGISwapChain2, "IDXGISwapChain2"),
        (IID_IDXGISwapChain3, "IDXGISwapChain3"),
        (IID_IDXGISwapChain4, "IDXGISwapChain4"),
    ] {
        name_iid(g, n);
    }
}

/// `DXGI_SWAP_CHAIN_DESC1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SwapChainDesc1 {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub stereo: BOOL,
    pub sample_count: u32,
    pub sample_quality: u32,
    pub buffer_usage: u32,
    pub buffer_count: u32,
    pub scaling: u32,
    pub swap_effect: u32,
    pub alpha_mode: u32,
    pub flags: u32,
}
const _: () = assert!(std::mem::size_of::<SwapChainDesc1>() == 48);

/// `DXGI_SWAP_CHAIN_FULLSCREEN_DESC`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FullscreenDesc {
    pub refresh_num: u32,
    pub refresh_den: u32,
    pub scanline_ordering: u32,
    pub scaling: u32,
    pub windowed: BOOL,
}

/// `DXGI_SWAP_CHAIN_DESC` (legacy).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SwapChainDesc {
    pub width: u32,
    pub height: u32,
    pub refresh_num: u32,
    pub refresh_den: u32,
    pub format: u32,
    pub scanline_ordering: u32,
    pub scaling: u32,
    pub sample_count: u32,
    pub sample_quality: u32,
    pub buffer_usage: u32,
    pub buffer_count: u32,
    pub output_window: usize,
    pub windowed: BOOL,
    pub swap_effect: u32,
    pub flags: u32,
}
const _: () = assert!(std::mem::size_of::<SwapChainDesc>() == 72);

pub const DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH: u32 = 0x2;

/// Shared fullscreen and `ResizeTarget` bookkeeping embedded in both D3D12
/// and D3D11 swapchains so both APIs honor the exact same DXGI contract.
#[derive(Clone, Debug, Default)]
pub(crate) struct FullscreenModeState {
    /// Mode size supplied via `ResizeTarget` (applied on fullscreen entry when
    /// `DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH` is enabled).
    pub(crate) target_mode_size: Option<(u32, u32)>,
    /// True while fullscreen is presenting a non-native logical mode (so exiting
    /// fullscreen broadcasts `WM_DISPLAYCHANGE` back to the native desktop size).
    pub(crate) non_native_mode: bool,
    /// Saved Win32 `(window_rect, client_rect)` captured before entering DXGI
    /// exclusive fullscreen.
    pub(crate) saved_win_rects: Option<(crate::user32::RECT, crate::user32::RECT)>,
    /// Last logical fullscreen rect applied by `enter_fullscreen_window` or
    /// fullscreen `ResizeTarget`, used to detect when a game already repositioned
    /// or re-styled its window before calling `SetFullscreenState(FALSE)`.
    pub(crate) fs_logical_rect: Option<crate::user32::RECT>,
}

/// Compute the logical Win32 fullscreen rect `(rect, is_non_native)` for a
/// target monitor given `DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH` and an
/// optional requested mode `(w, h)`.
///
/// The physical macOS `NSWindow` always covers `mon.rect` (never mutating the
/// macOS display mode); when `allow_mode_switch` is set and `(w, h)` differs
/// from `mon.rect`, Win32 logical geometry reports `(w, h)` and Metal present
/// scaling centers the backbuffer with exact aspect ratio preservation.
pub(crate) fn compute_fullscreen_logical_rect(
    mon: &crate::macos::display::Monitor,
    allow_mode_switch: bool,
    desired: Option<(u32, u32)>,
) -> (crate::user32::RECT, bool) {
    let mon_w = mon.rect.width().max(1) as u32;
    let mon_h = mon.rect.height().max(1) as u32;
    let (fs_w, fs_h) = if allow_mode_switch {
        desired
            .filter(|&(w, h)| w > 0 && h > 0)
            .unwrap_or((mon_w, mon_h))
    } else {
        (mon_w, mon_h)
    };
    let non_native = (fs_w, fs_h) != (mon_w, mon_h);
    let rect = crate::user32::RECT::new(
        mon.rect.left,
        mon.rect.top,
        mon.rect.left + fs_w as i32,
        mon.rect.top + fs_h as i32,
    );
    (rect, non_native)
}

/// Transition `hwnd` into DXGI exclusive fullscreen on `mon` without holding
/// any swapchain mutex (FIFO async AppKit + synchronous Win32 geometry update +
/// ordered `WM_DISPLAYCHANGE` / `WM_WINDOWPOSCHANGED` / `WM_SIZE` delivery).
///
/// Returns `(saved_pre_fullscreen_rects, logical_fullscreen_rect, is_non_native)`.
pub(crate) unsafe fn enter_fullscreen_window(
    hwnd: usize,
    mon: &crate::macos::display::Monitor,
    allow_mode_switch: bool,
    desired: Option<(u32, u32)>,
) -> (Option<(crate::user32::RECT, crate::user32::RECT)>, crate::user32::RECT, bool) {
    let (logical_rect, non_native) = compute_fullscreen_logical_rect(mon, allow_mode_switch, desired);
    if hwnd == 0 || crate::macos::single_surface_mode() {
        return (None, logical_rect, false);
    }
    let prev_rects = crate::user32::window::get(hwnd).map(|w| {
        let d = w.data();
        (d.rect, d.client)
    });
    crate::macos::window_set_dxgi_fullscreen(hwnd, true, Some(mon.rect));
    let disp_chg = non_native.then_some((32u32, logical_rect.width(), logical_rect.height()));
    crate::user32::window::apply_dxgi_geometry(hwnd, logical_rect, logical_rect, disp_chg);
    (prev_rects, logical_rect, non_native)
}

/// Transition `hwnd` out of DXGI exclusive fullscreen, restoring the pre-fullscreen
/// macOS frame and Win32 rects (unless the game already moved, resized, or
/// re-styled the window before calling `SetFullscreenState(FALSE)`) and
/// delivering ordered Win32 notifications.
pub(crate) unsafe fn exit_fullscreen_window(
    hwnd: usize,
    saved_rects: Option<(crate::user32::RECT, crate::user32::RECT)>,
    fs_logical_rect: Option<crate::user32::RECT>,
    was_non_native: bool,
) {
    if hwnd == 0 || crate::macos::single_surface_mode() {
        return;
    }
    crate::macos::window_set_dxgi_fullscreen(hwnd, false, None);
    let disp_chg = was_non_native.then(|| {
        let mon = super::adapter::monitor_for_hwnd(hwnd);
        (32u32, mon.rect.width().max(1), mon.rect.height().max(1))
    });
    let current_rects = crate::user32::window::get(hwnd).map(|w| {
        let d = w.data();
        (d.rect, d.client)
    });
    let game_already_updated_window = match (current_rects, fs_logical_rect) {
        (Some((cur_rect, cur_client)), Some(fs_r)) => cur_rect != fs_r || cur_client != fs_r,
        _ => false,
    };
    let target_rects = if game_already_updated_window {
        current_rects
    } else {
        saved_rects.or(current_rects)
    };
    if let Some((rect, client)) = target_rects {
        crate::user32::window::apply_dxgi_geometry(hwnd, rect, client, disp_chg);
    }
}

/// Apply `IDXGISwapChain::ResizeTarget` to `hwnd` outside any swapchain mutex.
///
/// - When windowed: resizes the HWND client area to `(tw, th)` (updating
///   `NSWindow` and `CAMetalLayer.drawableSize` and sending `WM_WINDOWPOSCHANGED`
///   -> `WM_SIZE`).
/// - When fullscreen: updates the logical fullscreen mode to `(tw, th)` (when
///   `ALLOW_MODE_SWITCH` is enabled) and delivers `WM_DISPLAYCHANGE` ->
///   `WM_WINDOWPOSCHANGED` -> `WM_SIZE` without altering the physical macOS
///   display mode. Returns `Some((logical_rect, is_non_native))` in fullscreen.
pub(crate) unsafe fn apply_resize_target_window(
    hwnd: usize,
    is_fs: bool,
    fs_target: *mut c_void,
    allow_mode_switch: bool,
    tw: u32,
    th: u32,
) -> Option<(crate::user32::RECT, bool)> {
    if hwnd == 0 || tw == 0 || th == 0 || crate::macos::single_surface_mode() {
        return None;
    }
    if !is_fs {
        let _ = crate::user32::window::resize_window_client(hwnd, tw as i32, th as i32);
        return None;
    }
    let mon = if !fs_target.is_null() {
        super::adapter::output_monitor(fs_target)
    } else {
        None
    }
    .unwrap_or_else(|| super::adapter::monitor_for_hwnd(hwnd));
    let (logical_rect, non_native) =
        compute_fullscreen_logical_rect(&mon, allow_mode_switch, Some((tw, th)));
    crate::user32::window::apply_dxgi_geometry(
        hwnd,
        logical_rect,
        logical_rect,
        Some((32u32, logical_rect.width(), logical_rect.height())),
    );
    Some((logical_rect, non_native))
}

pub(super) unsafe extern "win64" fn factory_create_swap_chain(
    this: *mut Obj<Factory>,
    device: *mut c_void,
    desc: *const SwapChainDesc,
    out: *mut *mut c_void,
) -> HRESULT {
    if desc.is_null() || out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let d = std::ptr::read_unaligned(desc);
    if let Some(hr) = crate::misc::d3d10core::create_swapchain_if_d3d10(this.cast(), device, d, out) {
        return hr;
    }
    let d1 = SwapChainDesc1 {
        width: d.width,
        height: d.height,
        format: d.format,
        stereo: FALSE,
        sample_count: d.sample_count,
        sample_quality: d.sample_quality,
        buffer_usage: d.buffer_usage,
        buffer_count: d.buffer_count,
        scaling: 0,
        swap_effect: d.swap_effect,
        alpha_mode: 0,
        flags: d.flags,
    };
    let fs = FullscreenDesc { refresh_num: d.refresh_num, refresh_den: d.refresh_den, scanline_ordering: d.scanline_ordering, scaling: d.scaling, windowed: d.windowed };
    factory_create_swap_chain_for_hwnd(this, device, d.output_window as HWND, &d1, &fs, std::ptr::null_mut(), out)
}

pub(super) unsafe extern "win64" fn factory_create_swap_chain_for_hwnd(
    this: *mut Obj<Factory>,
    device: *mut c_void,
    hwnd: HWND,
    desc: *const SwapChainDesc1,
    fs: *const FullscreenDesc,
    _restrict: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if desc.is_null() || out.is_null() || device.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let d = std::ptr::read_unaligned(desc);
    let fs = if fs.is_null() { None } else { Some(std::ptr::read_unaligned(fs)) };
    log::info!(target: "d3d", "CreateSwapChainForHwnd(hwnd {:#x}, {:?}, fullscreen {:?})", hwnd as usize, d, fs);
    if let Some(core) = crate::d3d11::device::device_core_from_ptr(device) {
        return crate::d3d11::swapchain::create_for_d3d11(core, this as *mut c_void, hwnd as usize, d, fs, out);
    }
    crate::d3d12::swapchain::create(this, device, hwnd as usize, d, fs, out)
}
