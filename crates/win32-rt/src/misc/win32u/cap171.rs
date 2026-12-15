//! Guest-local desktop and visual capture syscalls (`win32u::cap171`).
//!
//! # Implemented exports (2 `win32u.dll` syscalls)
//! - `NtDesktopCaptureBits(display_id: *const u64, x: i32, y: i32, width: u32, height: u32, format: u32, event_handle: HANDLE, section_handle: HANDLE) -> NTSTATUS`
//! - `NtVisualCaptureBits(channel: u32, visual: u32, x: i32, y: i32, width: u32, height: u32, format: u32, event_handle: HANDLE, section_handle: HANDLE) -> NTSTATUS`
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! - Retail x64 `win32u.dll` syscall stubs:
//!   - Win11 `10.0.26100.863`: `NtDesktopCaptureBits` ord 62 RVA `0x3ad0` syscall `0x1143`;
//!     `NtVisualCaptureBits` ord 1509 RVA `0xca50` syscall `0x15bf`.
//!   - Win10 `10.0.17763`: `NtDesktopCaptureBits` ord 58 RVA `0x19d0` syscall `0x104e`;
//!     `NtVisualCaptureBits` ord 440 RVA `0x46f0` syscall `0x11b7`.
//! - Retail x64 `win32kbase.sys`:
//!   - Win10 `10.0.19041.264` (matches guest `teb::OS_BUILD = 19045`), Win11 `10.0.22000.194`,
//!     and Win11 `10.0.26100.863` (PDB `6D76500C9E5AA59812CC93815DB95EA21`, ImageBase `0x1c0000000`):
//!     - `NtDesktopCaptureBits` (`26100` `0x239b70..0x239d80`, `19041` `0x1dfa90`, `22000` `0x22a4e0`):
//!       8 arguments `(const LUID *display_id, INT x, INT y, UINT width, UINT height,
//!       DXGI_FORMAT format, HANDLE hEvent, HANDLE hSection) -> NTSTATUS`.
//!       Rejects NULL `hEvent`/`hSection` with `STATUS_INVALID_PARAMETER` (`0xC000000D`).
//!       When `display_id == NULL`, synthesizes `LUID { LowPart: 0, HighPart: -2 }`
//!       (`0xFFFF_FFFE_0000_0000`); when non-null, probes and reads 8 bytes under SEH
//!       (fault -> `STATUS_INVALID_PARAMETER`). Validates `hEvent` (`ExEventObjectType`,
//!       access `0x0010_0002 = SYNCHRONIZE | EVENT_MODIFY_STATE`) and `hSection`
//!       (`MmSectionObjectType`, access `0x6 = SECTION_MAP_WRITE | SECTION_MAP_READ`),
//!       acquires default `CConnection` (absent -> `STATUS_ACCESS_DENIED`), and calls
//!       `CConnection::DesktopCaptureBits` (`26100` `0x23a1ac..0x23a37c`).
//!       (Pre-19041 builds `17763`/`18362` passed `LUID` by value; `teb::OS_BUILD = 19045`
//!       targets the 1904x+ pointer ABI.)
//!     - `CConnection::DesktopCaptureBits` (`26100` `0x23a1ac`): opens caller process token
//!       (`TOKEN_QUERY = 0x8`), queries `TokenIsAppContainer` (`29 = 0x1d`); desktop processes
//!       (`0`) are permitted without admin/DWM privileges, while AppContainer processes require
//!       `ID_CAP_SCREENCAPTURE` via `RtlCapabilityCheck` (else `STATUS_ACCESS_DENIED`).
//!       Calls `CSystemChannel::DesktopCaptureBits` (`0x23afe8`), emitting command `0xfc` and
//!       committing immediately.
//!     - `NtVisualCaptureBits` (`26100` `0x239d90..0x239f25`, `19041` `0x1dfcc0`, `22000` `0x22a700`,
//!       `17763` `0x16e1a0`, `18362` `0x1a3fb0`):
//!       9 arguments `(ULONG channel, ULONG visual, INT x, INT y, UINT width, UINT height,
//!       DXGI_FORMAT format, HANDLE hEvent, HANDLE hSection) -> NTSTATUS`.
//!       Rejects NULL `hEvent`/`hSection` with `STATUS_INVALID_PARAMETER`, resolves and locks
//!       `channel` via `CApplicationChannel::ReferenceHandleAndLock` (`0x5e840`, zero/missing ->
//!       `STATUS_ACCESS_DENIED`), validates `hEvent` (`0x0010_0002`) and `hSection` (`0x6`), and
//!       calls `CApplicationChannel::VisualCaptureBits` (`0x23ad04..0x23aed6`), which validates
//!       that `visual` is a live `TYPE_VISUAL` (`0xb5`) resource on `channel` (else
//!       `STATUS_INVALID_PARAMETER`), replaces any previous pending capture on `channel` without
//!       signaling the replaced event, and defers capture execution until
//!       `CApplicationChannel::BuildBatch` (`0x63719..0x637cb`, cmd `0x2d` on commit).
//!       `CApplicationChannel::CompleteDisconnection` (`0x8b07f..0x8b2b9`) signals any pending
//!       capture event (`KeSetEvent`) on channel teardown.
//! - Retail x64 `dcomp.dll` `10.0.17763.592` (`0x9e0ec..0x9e34a`) and `dwmcore.dll` `10.0.19041.423`
//!   (PDB `DCD8142D6624A6B5D018D342C99201551`):
//!   - `CaptureBitsResponse::CalcSectionBitmapSize` (`0x2b298`), `GetPixelFormatSize` (`0x63260`),
//!     `MapSectionBitmap` (`0x2b340`), `Partition_DesktopCaptureBits` (`0x2d170` + `0xf7980`),
//!     `Channel_VisualCaptureBits` (`0x161190`), `VisualCaptureBitsResponse::OnPresentComplete`
//!     (`0x2bc90` + `0xf70d0`), and `SendResponse` (`0xd6ff0`):
//!     - Exact row stride: `stride = ((((width * bpp) + 7) >> 3) + 3) & !3` (4-byte aligned),
//!       `total = stride * height`.
//!     - `MapSectionBitmap` maps `hSection` for `FILE_MAP_WRITE` (`0x2`), zeroes `total` bytes,
//!       renders pixels into the mapped bitmap, unmaps, and signals `hEvent` via `SetEvent`
//!       (including when LUID lookup, format/size calculation, or mapping fails asynchronously).
//!
//! # Documented limits
//! - Strictly process-local guest compositor capture; never reads host macOS windows, screen
//!   buffers, or cross-process surfaces, and never invokes guest `WndProc` callbacks.
//! - `NtDesktopCaptureBits` composites live visible, non-iconic, non-native, non-cloaked guest
//!   top-level windows (`user32::window::top_level_windows` in back-to-front Z-order) over
//!   `COLOR_DESKTOP` within `virtual_screen()`, bounded to `<= 16384` per axis, `<= 16M` pixels,
//!   and `<= 64 MiB` per capture. When `win32u::dconn::software_cursor_enabled()` is active, it
//!   also composites the live guest software cursor (`cap171::cursor`) before the desktop color
//!   transform.
//! - `NtVisualCaptureBits` operates on live `batch132` visual resources (`TYPE_VISUAL = 0xb5`)
//!   queued until `NtDCompositionCommitChannel`. Because `batch132` visuals currently carry
//!   hierarchy only (no attached content surfaces), committing writes a transparent zero-cleared
//!   bitmap of exact `dwmcore` stride and signals `hEvent`, matching `dwmcore` capture of an
//!   empty visual subtree.

mod cursor;

use super::{batch132, composition};
use crate::handles;
use crate::kernel32::{file, memory};
use crate::misc::{dwmapi, gdi32 as gdi};
use crate::ntdll::{
    NtClose, NtOpenProcessToken, NtQueryInformationToken, STATUS_ACCESS_DENIED,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::teb;
use crate::types::{BOOL, FALSE, HANDLE, HWND, NTSTATUS, S_OK};
use crate::user32::{misc, monitor, window, RECT};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;

/// Default desktop tree LUID synthesized by `win32kbase!NtDesktopCaptureBits` when
/// `display_id == NULL` (`LUID { LowPart: 0, HighPart: -2 }`).
const DEFAULT_DESKTOP_LUID: u64 = 0xFFFF_FFFE_0000_0000;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_IS_APP_CONTAINER: u32 = 29;
const DWMWA_CLOAKED: u32 = 14;
const COLOR_DESKTOP: i32 = 1;
const SRCCOPY: u32 = 0x00CC_0020;

const MAX_CAPTURE_DIM: u32 = 16_384;
const MAX_CAPTURE_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;
const MAX_COMPOSED_WINDOWS: usize = 4096;

// Verified DXGI_FORMAT values from dcomp.dll (0x9e177..0x9e1fa) and dwmcore.dll (0x63260).
const DXGI_FORMAT_R32G32B32A32_FLOAT: u32 = 2;
const DXGI_FORMAT_R16G16B16A16_FLOAT: u32 = 10;
const DXGI_FORMAT_R16G16B16A16_UNORM: u32 = 11;
const DXGI_FORMAT_R10G10B10A2_UNORM: u32 = 24;
const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
const DXGI_FORMAT_R8G8_UNORM: u32 = 49;
const DXGI_FORMAT_R8_UNORM: u32 = 61;
const DXGI_FORMAT_A8_UNORM: u32 = 65;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const DXGI_FORMAT_B8G8R8X8_UNORM: u32 = 88;
const DXGI_FORMAT_B8G8R8A8_UNORM_SRGB: u32 = 91;

pub(super) struct PendingVisualCapture {
    width: u32,
    height: u32,
    format: u32,
    event: Arc<handles::Event>,
    section: file::SharedOutput,
}

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

/// Bits-per-pixel for supported capture output `DXGI_FORMAT`s
/// (`dcomp.dll` `0x9e177..0x9e1fa`, `dwmcore.dll!GetPixelFormatSize` `0x63260`).
fn supported_format_bpp(format: u32) -> Option<u8> {
    match format {
        DXGI_FORMAT_R32G32B32A32_FLOAT => Some(128),
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_UNORM => Some(64),
        DXGI_FORMAT_R10G10B10A2_UNORM
        | DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_B8G8R8X8_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => Some(32),
        DXGI_FORMAT_R8G8_UNORM => Some(16),
        DXGI_FORMAT_R8_UNORM | DXGI_FORMAT_A8_UNORM => Some(8),
        _ => None,
    }
}

/// Computes `(stride_bytes, total_bytes)` using `dwmcore!CalcSectionBitmapSize`
/// (`0x2b298`) with bounded dimensions and total allocation caps.
fn calc_bitmap_layout(width: u32, height: u32, format: u32) -> Option<(usize, usize)> {
    if width == 0 || height == 0 || width > MAX_CAPTURE_DIM || height > MAX_CAPTURE_DIM {
        return None;
    }
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    if pixels > MAX_CAPTURE_PIXELS {
        return None;
    }
    let bpp = supported_format_bpp(format)?;
    if width > 0x7FFF_FFF8u32 / u32::from(bpp) {
        return None;
    }
    let row_bits = width.checked_mul(u32::from(bpp))?;
    let row_bytes = (row_bits.checked_add(7)?) >> 3;
    let stride = (row_bytes.checked_add(3)?) & !3;
    let total = u64::from(stride).checked_mul(u64::from(height))?;
    if total > u64::from(u32::MAX) || total > MAX_CAPTURE_BYTES as u64 {
        return None;
    }
    Some((stride as usize, total as usize))
}

fn is_pseudo_handle(h: HANDLE) -> bool {
    h.is_null() || h == handles::CURRENT_PROCESS || h == handles::CURRENT_THREAD
}

fn resolve_event_handle(h: HANDLE) -> Result<Arc<handles::Event>, NTSTATUS> {
    if is_pseudo_handle(h) {
        return Err(STATUS_INVALID_HANDLE);
    }
    if let Some(ev) = handles::get_as::<handles::Event>(h) {
        const REQUIRED: u32 = 0x0010_0002;
        if handles::event_grant(h).ok_or(STATUS_INVALID_HANDLE)? & REQUIRED != REQUIRED {
            return Err(STATUS_ACCESS_DENIED);
        }
        Ok(ev)
    } else if handles::get(h).is_some() {
        Err(STATUS_OBJECT_TYPE_MISMATCH)
    } else {
        Err(STATUS_INVALID_HANDLE)
    }
}

fn validate_section_handle(h: HANDLE) -> Result<file::SharedOutput, NTSTATUS> {
    if is_pseudo_handle(h) {
        return Err(STATUS_INVALID_HANDLE);
    }
    file::SharedOutput::acquire(h)
}

pub(super) unsafe fn check_desktop_capture_rights() -> Result<(), NTSTATUS> {
    let mut enabled: BOOL = FALSE;
    if dwmapi::DwmIsCompositionEnabled(&mut enabled) != S_OK || enabled == FALSE {
        return Err(STATUS_ACCESS_DENIED);
    }

    let mut token: HANDLE = null_mut();
    let open_st = NtOpenProcessToken(handles::CURRENT_PROCESS, TOKEN_QUERY, &mut token);
    if open_st < 0 {
        return Err(open_st);
    }
    let mut is_app_container: u32 = 0;
    let mut ret_len: u32 = 0;
    let query_st = NtQueryInformationToken(
        token,
        TOKEN_IS_APP_CONTAINER,
        (&mut is_app_container as *mut u32).cast::<u8>(),
        std::mem::size_of::<u32>() as u32,
        &mut ret_len,
    );
    let _ = NtClose(token);
    if query_st < 0 {
        return Err(query_st);
    }
    // Retail CConnection::DesktopCaptureBits (0x23a242..0x23a2a9):
    // Non-AppContainer desktop processes are permitted; AppContainer tokens
    // require ID_CAP_SCREENCAPTURE (not granted in this runtime).
    if is_app_container != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(())
}

fn desktop_luid_matches(luid: u64) -> bool {
    if luid == DEFAULT_DESKTOP_LUID {
        return true;
    }
    let adapter = monitor::ccd_adapter_luid();
    adapter != 0 && luid == adapter
}

fn intersect_rect_i64(a: (i64, i64, i64, i64), b: (i64, i64, i64, i64)) -> Option<(i64, i64, i64, i64)> {
    let l = a.0.max(b.0);
    let t = a.1.max(b.1);
    let r = a.2.min(b.2);
    let bot = a.3.min(b.3);
    (l < r && t < bot).then_some((l, t, r, bot))
}

fn rect_to_i64(r: RECT) -> (i64, i64, i64, i64) {
    (
        i64::from(r.left),
        i64::from(r.top),
        i64::from(r.right),
        i64::from(r.bottom),
    )
}

/// Converts a normalized 8-bit color channel (`0..=255` -> `[0.0, 1.0]`) into
/// IEEE 754 binary16 with round-to-nearest-even.
#[inline]
fn u8_norm_to_f16(v: u8) -> u16 {
    if v == 0 {
        return 0x0000;
    }
    if v == 255 {
        return 0x3C00;
    }
    let bits = (f32::from(v) / 255.0f32).to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127;
    let mant = bits & 0x007F_FFFF;
    let rounded = mant + 0x0000_0FFF + ((mant >> 13) & 1);
    let carry = (rounded >> 23) as i32;
    let exp16 = (exp + 15 + carry) as u16;
    let mant16 = ((rounded >> 13) & 0x03FF) as u16;
    (exp16 << 10) | mant16
}

/// win32kfull 26100.863 0x2a5940 copies 100 bytes, then sends the current
/// desktop's persistent effect (0x4000007b) to uDWM, separate from MagSet*.
pub unsafe extern "win64" fn NtUserSetDesktopColorTransform(
    matrix: *const crate::misc::magnification::MagColorEffect,
) -> BOOL {
    let _guard = LastErrorGuard::save();
    let Some(effect) = crate::misc::magnification::read_color_effect(matrix) else {
        return FALSE;
    };
    if !misc::station::on_input_desktop()
        || !effect.transform.iter().flatten().all(|v| v.is_finite())
    {
        return FALSE;
    }
    crate::misc::magnification::set_desktop_color(effect);
    crate::types::TRUE
}

/// DWMCore 26100 RenderForCapture (0x39792) draws the desktop tree with
/// its color layer (0x1298e0). Our source is an 8-bit UNORM desktop.
/// Transform straight RGBA, then premultiply before quantizing. Transparent
/// padding outside the captured desktop is not part of the visual.
fn apply_desktop_color(bgra: &mut [u8], m: &[[f32; 4]; 5]) {
    for p in bgra.chunks_exact_mut(4) {
        if p[3] == 0 {
            continue;
        }
        let alpha = f32::from(p[3]);
        let r = f32::from(p[2]) / alpha;
        let g = f32::from(p[1]) / alpha;
        let b = f32::from(p[0]) / alpha;
        let a = alpha / 255.0;
        let channel = |i: usize| {
            r * m[0][i] + g * m[1][i] + b * m[2][i] + a * m[3][i] + m[4][i]
        };
        let out_alpha = channel(3) * 255.0;
        let byte = |v: f32| v.round_ties_even() as u8;
        p.copy_from_slice(&[
            byte(channel(2) * out_alpha),
            byte(channel(1) * out_alpha),
            byte(channel(0) * out_alpha),
            byte(out_alpha),
        ]);
    }
}

/// Composites the live guest desktop region `[x, x + width) x [y, y + height)`
/// into a top-down 32-bpp BGRA buffer (`width * height * 4` bytes) without
/// mutating host state or invoking guest `WndProc` callbacks.
pub(super) unsafe fn composite_guest_desktop_bgra(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    include_software_cursor: bool,
) -> Option<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    let bgra_len = w.checked_mul(h)?.checked_mul(4)?;
    if bgra_len > MAX_CAPTURE_BYTES {
        return None;
    }

    let cap_x0 = i64::from(x);
    let cap_y0 = i64::from(y);
    let cap_rect = (cap_x0, cap_y0, cap_x0 + i64::from(width), cap_y0 + i64::from(height));

    let mem_dc = gdi::CreateCompatibleDC(0);
    if mem_dc == 0 {
        return None;
    }
    let mut bmi = [0u32; 10];
    bmi[0] = 40;
    bmi[1] = width;
    bmi[2] = (-(height as i32)) as u32;
    bmi[3] = 0x0020_0001; // 1 plane, 32 bpp top-down BI_RGB
    let mut bits: *mut c_void = null_mut();
    let hbm = gdi::CreateDIBSection(mem_dc, bmi.as_ptr().cast::<u8>(), 0, &mut bits, null_mut(), 0);
    if hbm == 0 || bits.is_null() {
        let _ = gdi::DeleteDC(mem_dc);
        return None;
    }
    let old_bm = gdi::SelectObject(mem_dc, hbm);
    let dib_slice = std::slice::from_raw_parts_mut(bits.cast::<u8>(), bgra_len);
    dib_slice.fill(0);

    // Fill the in-desktop intersection with opaque COLOR_DESKTOP background.
    let screen = misc::virtual_screen();
    if let Some((il, it, ir, ib)) = intersect_rect_i64(cap_rect, rect_to_i64(screen)) {
        let colorref = misc::GetSysColor(COLOR_DESKTOP);
        let bg_pixel = [
            ((colorref >> 16) & 0xFF) as u8, // B
            ((colorref >> 8) & 0xFF) as u8,  // G
            (colorref & 0xFF) as u8,         // R
            0xFF,                            // A
        ];
        let x0 = (il - cap_x0) as usize;
        let x1 = (ir - cap_x0) as usize;
        let y0 = (it - cap_y0) as usize;
        let y1 = (ib - cap_y0) as usize;
        for row in y0..y1 {
            let row_base = row * w * 4;
            for col in x0..x1 {
                let off = row_base + col * 4;
                dib_slice[off..off + 4].copy_from_slice(&bg_pixel);
            }
        }
    }

    // Composite live top-level guest windows back-to-front (painter's order).
    let windows = window::top_level_windows();
    for hwnd in windows.into_iter().rev().take(MAX_COMPOSED_WINDOWS) {
        let hwnd_ptr = hwnd as HWND;
        if window::IsWindowVisible(hwnd_ptr) == FALSE || window::IsIconic(hwnd_ptr) != FALSE {
            continue;
        }
        let Some(win) = window::get(hwnd) else {
            continue;
        };
        let is_native = win.data().native;
        drop(win);
        if is_native {
            continue;
        }
        let mut cloaked_val: u32 = 0;
        if dwmapi::DwmGetWindowAttribute(
            hwnd_ptr,
            DWMWA_CLOAKED,
            (&mut cloaked_val as *mut u32).cast::<u8>(),
            std::mem::size_of::<u32>() as u32,
        ) == S_OK
            && cloaked_val != 0
        {
            continue;
        }
        let Some(bounds) = window::window_rect_screen(hwnd) else {
            continue;
        };
        if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
            continue;
        }
        let Some((il, it, ir, ib)) = intersect_rect_i64(cap_rect, rect_to_i64(bounds)) else {
            continue;
        };
        let bw = (ir - il) as i32;
        let bh = (ib - it) as i32;
        let dst_x = (il - cap_x0) as i32;
        let dst_y = (it - cap_y0) as i32;
        let src_x = (il - i64::from(bounds.left)) as i32;
        let src_y = (it - i64::from(bounds.top)) as i32;

        let win_dc = window::GetWindowDC(hwnd_ptr);
        if win_dc == 0 {
            continue;
        }
        let blitted = gdi::BitBlt(mem_dc, dst_x, dst_y, bw, bh, win_dc, src_x, src_y, SRCCOPY);
        let _ = window::ReleaseDC(hwnd_ptr, win_dc);

        if blitted != FALSE {
            // Standard GDI window backings are opaque surfaces in DWM desktop composition.
            let x0 = dst_x as usize;
            let x1 = x0 + bw as usize;
            let y0 = dst_y as usize;
            let y1 = y0 + bh as usize;
            for row in y0..y1 {
                let row_base = row * w * 4;
                for col in x0..x1 {
                    dib_slice[row_base + col * 4 + 3] = 0xFF;
                }
            }
        }
    }

    gdi::sprite410::compose_desktop_bgra(x, y, width, height, dib_slice);
    super::visual297::compose_desktop_bgra(x, y, width, height, dib_slice);
    crate::misc::dwmapi::flick422::compose_desktop(x, y, width, height, dib_slice);
    if include_software_cursor {
        cursor::compose_desktop_bgra(x, y, width, height, dib_slice);
    }
    if let Some(matrix) = crate::misc::magnification::desktop_color_matrix() {
        apply_desktop_color(dib_slice, &matrix);
    }
    let mut out = Vec::new();
    let ok = out.try_reserve_exact(bgra_len).is_ok();
    if ok {
        out.extend_from_slice(dib_slice);
    }

    if old_bm != 0 {
        let _ = gdi::SelectObject(mem_dc, old_bm);
    }
    let _ = gdi::DeleteObject(hbm);
    let _ = gdi::DeleteDC(mem_dc);

    ok.then_some(out)
}

/// Encodes a top-down 32-bpp BGRA snapshot into `dst` (sized `stride * height`)
/// according to `format`, zeroing any row alignment padding bytes.
fn encode_bgra_to_format(
    bgra: &[u8],
    width: usize,
    height: usize,
    format: u32,
    stride: usize,
    dst: &mut [u8],
) {
    let bpp = match supported_format_bpp(format) {
        Some(b) => usize::from(b),
        None => return,
    };
    let row_bytes = (width * bpp + 7) >> 3;
    for row in 0..height {
        let src_row = &bgra[row * width * 4..(row + 1) * width * 4];
        let dst_row = &mut dst[row * stride..(row + 1) * stride];
        match format {
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => {
                dst_row[..row_bytes].copy_from_slice(src_row);
            }
            DXGI_FORMAT_B8G8R8X8_UNORM => {
                for px in 0..width {
                    let s = px * 4;
                    dst_row[s] = src_row[s];
                    dst_row[s + 1] = src_row[s + 1];
                    dst_row[s + 2] = src_row[s + 2];
                    dst_row[s + 3] = 0xFF;
                }
            }
            DXGI_FORMAT_R8G8B8A8_UNORM => {
                for px in 0..width {
                    let s = px * 4;
                    dst_row[s] = src_row[s + 2];
                    dst_row[s + 1] = src_row[s + 1];
                    dst_row[s + 2] = src_row[s];
                    dst_row[s + 3] = src_row[s + 3];
                }
            }
            DXGI_FORMAT_R10G10B10A2_UNORM => {
                for px in 0..width {
                    let s = px * 4;
                    let b = u32::from(src_row[s]);
                    let g = u32::from(src_row[s + 1]);
                    let r = u32::from(src_row[s + 2]);
                    let a = u32::from(src_row[s + 3]);
                    let r10 = (r * 1023 + 127) / 255;
                    let g10 = (g * 1023 + 127) / 255;
                    let b10 = (b * 1023 + 127) / 255;
                    let a2 = (a * 3 + 127) / 255;
                    let packed = r10 | (g10 << 10) | (b10 << 20) | (a2 << 30);
                    dst_row[s..s + 4].copy_from_slice(&packed.to_le_bytes());
                }
            }
            DXGI_FORMAT_R16G16B16A16_UNORM => {
                for px in 0..width {
                    let s = px * 4;
                    let d = px * 8;
                    let r = u16::from(src_row[s + 2]) * 257;
                    let g = u16::from(src_row[s + 1]) * 257;
                    let b = u16::from(src_row[s]) * 257;
                    let a = u16::from(src_row[s + 3]) * 257;
                    dst_row[d..d + 2].copy_from_slice(&r.to_le_bytes());
                    dst_row[d + 2..d + 4].copy_from_slice(&g.to_le_bytes());
                    dst_row[d + 4..d + 6].copy_from_slice(&b.to_le_bytes());
                    dst_row[d + 6..d + 8].copy_from_slice(&a.to_le_bytes());
                }
            }
            DXGI_FORMAT_R16G16B16A16_FLOAT => {
                for px in 0..width {
                    let s = px * 4;
                    let d = px * 8;
                    let r = u8_norm_to_f16(src_row[s + 2]);
                    let g = u8_norm_to_f16(src_row[s + 1]);
                    let b = u8_norm_to_f16(src_row[s]);
                    let a = u8_norm_to_f16(src_row[s + 3]);
                    dst_row[d..d + 2].copy_from_slice(&r.to_le_bytes());
                    dst_row[d + 2..d + 4].copy_from_slice(&g.to_le_bytes());
                    dst_row[d + 4..d + 6].copy_from_slice(&b.to_le_bytes());
                    dst_row[d + 6..d + 8].copy_from_slice(&a.to_le_bytes());
                }
            }
            DXGI_FORMAT_R32G32B32A32_FLOAT => {
                for px in 0..width {
                    let s = px * 4;
                    let d = px * 16;
                    let r = f32::from(src_row[s + 2]) / 255.0f32;
                    let g = f32::from(src_row[s + 1]) / 255.0f32;
                    let b = f32::from(src_row[s]) / 255.0f32;
                    let a = f32::from(src_row[s + 3]) / 255.0f32;
                    dst_row[d..d + 4].copy_from_slice(&r.to_le_bytes());
                    dst_row[d + 4..d + 8].copy_from_slice(&g.to_le_bytes());
                    dst_row[d + 8..d + 12].copy_from_slice(&b.to_le_bytes());
                    dst_row[d + 12..d + 16].copy_from_slice(&a.to_le_bytes());
                }
            }
            DXGI_FORMAT_R8G8_UNORM => {
                for px in 0..width {
                    let s = px * 4;
                    let d = px * 2;
                    dst_row[d] = src_row[s + 2];
                    dst_row[d + 1] = src_row[s + 1];
                }
            }
            DXGI_FORMAT_R8_UNORM => {
                for px in 0..width {
                    dst_row[px] = src_row[px * 4 + 2];
                }
            }
            DXGI_FORMAT_A8_UNORM => {
                for px in 0..width {
                    dst_row[px] = src_row[px * 4 + 3];
                }
            }
            _ => {}
        }
        if row_bytes < stride {
            dst_row[row_bytes..stride].fill(0);
        }
    }
}

impl PendingVisualCapture {
    // Detached with the batch ID under CHANNELS. Only hierarchy nodes are
    // accepted by batch132, so their composited surface is transparent.
    pub(super) fn complete(self) {
        let _guard = LastErrorGuard::save();
        if let Some((_, bytes)) = calc_bitmap_layout(self.width, self.height, self.format) {
            let mut bitmap = Vec::new();
            if self.section.fits(bytes) && bitmap.try_reserve_exact(bytes).is_ok() {
                bitmap.resize(bytes, 0u8);
                if self.format == DXGI_FORMAT_B8G8R8X8_UNORM {
                    for pixel in bitmap.chunks_exact_mut(4) {
                        pixel[3] = 255;
                    }
                }
                if let Err(e) = self.section.write(&bitmap) {
                    log::warn!("visual capture output: {e}");
                }
            }
        }
        self.event.set();
    }

    pub(super) fn cancel(self) {
        self.event.set();
    }
}

/// Captures a snapshot of the guest desktop compositor into caller-provided
/// `section_handle` and signals `event_handle` upon completion.
pub unsafe extern "win64" fn NtDesktopCaptureBits(
    display_id: *const u64,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    format: u32,
    event_handle: HANDLE,
    section_handle: HANDLE,
) -> NTSTATUS {
    let _guard = LastErrorGuard::save();

    if event_handle.is_null() || section_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let luid = if display_id.is_null() {
        DEFAULT_DESKTOP_LUID
    } else {
        if !memory::guest_io_accessible(display_id as usize, std::mem::size_of::<u64>(), false) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut buf = [0u8; 8];
        if memory::read_guest_io_bytes(display_id.cast::<u8>(), &mut buf).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
        u64::from_le_bytes(buf)
    };

    let event = match resolve_event_handle(event_handle) {
        Ok(ev) => ev,
        Err(status) => return status,
    };
    let section = match validate_section_handle(section_handle) {
        Ok(sz) => sz,
        Err(status) => return status,
    };
    if let Err(status) = check_desktop_capture_rights() {
        return status;
    }

    if desktop_luid_matches(luid) {
        if let Some((stride, total_bytes)) = calc_bitmap_layout(width, height, format) {
            if section.fits(total_bytes) {
                let software_cursor = super::dconn::software_cursor_enabled();
                if let Some(bgra) = composite_guest_desktop_bgra(x, y, width, height, software_cursor) {
                    let mut dst = Vec::new();
                    if dst.try_reserve_exact(total_bytes).is_ok() {
                        dst.resize(total_bytes, 0);
                        encode_bgra_to_format(
                            &bgra,
                            width as usize,
                            height as usize,
                            format,
                            stride,
                            &mut dst,
                        );
                        if let Err(e) = section.write(&dst) {
                            log::warn!("desktop capture output: {e}");
                        }
                    }
                }
            }
        }
    }

    event.set();
    STATUS_SUCCESS
}

/// Queues a capture of a live DirectComposition visual resource (`TYPE_VISUAL = 0xb5`)
/// on `channel` into `section_handle`, executed when `NtDCompositionCommitChannel`
/// commits `channel` (signaling `event_handle`).
pub unsafe extern "win64" fn NtVisualCaptureBits(
    channel: u32,
    visual: u32,
    _x: i32,
    _y: i32,
    width: u32,
    height: u32,
    format: u32,
    event_handle: HANDLE,
    section_handle: HANDLE,
) -> NTSTATUS {
    let _guard = LastErrorGuard::save();

    if event_handle.is_null() || section_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let _resources = composition::resource_transaction();
    if channel == 0 || composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }

    let event = match resolve_event_handle(event_handle) {
        Ok(ev) => ev,
        Err(status) => return status,
    };
    let section = match validate_section_handle(section_handle) {
        Ok(section) => section,
        Err(status) => return status,
    };
    if visual == 0 || !batch132::has_channel_visual(channel, visual) {
        return STATUS_INVALID_PARAMETER;
    }

    composition::queue_capture(channel, PendingVisualCapture {
        width,
        height,
        format,
        event,
        section,
    })
}

#[cfg(test)]
mod tests {
    use crate::kernel32::threads;
    const FILE_MAP_WRITE: u32 = 0x0002;
    use super::*;
    use super::super::{dcomp52, dconn};
    use crate::kernel32::file::{CreateFileMappingW, INVALID_HANDLE_VALUE};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, WaitForSingleObject};
    use crate::types::TRUE;
    use crate::user32::{class, ws, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::null;

    const DWMWA_CLOAK: u32 = 13;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const FILE_MAP_READ: u32 = 0x0004;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const PATCOPY: u32 = 0x00F0_0021;

    struct TestWindow(HWND);

    impl TestWindow {
        unsafe fn new(x: i32, y: i32, w: i32, h: i32, colorref: u32) -> Self {
            let name = crate::strings::to_wide_z("Cap171TestWin");
            if class::find(&class::ClassName::Name("Cap171TestWin".into())).is_none() {
                let mut wc: class::WNDCLASS = std::mem::zeroed();
                wc.class_name = name.as_ptr() as usize;
                wc.wndproc = WNDPROC_HANDLE_DEF_WINDOW_W;
                assert_ne!(class::RegisterClassW(&wc), 0);
            }
            let hwnd_raw = window::CreateWindowExW(
                0,
                name.as_ptr(),
                null(),
                ws::POPUP | ws::VISIBLE,
                x,
                y,
                w,
                h,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            ) as usize;
            assert_ne!(hwnd_raw, 0);
            let hdc = window::GetWindowDC(hwnd_raw as HWND);
            assert_ne!(hdc, 0);
            let brush = gdi::CreateSolidBrush(colorref);
            assert_ne!(brush, 0);
            let old = gdi::SelectObject(hdc, brush);
            assert_ne!(gdi::PatBlt(hdc, 0, 0, w, h, PATCOPY), FALSE);
            let _ = gdi::SelectObject(hdc, old);
            let _ = gdi::DeleteObject(brush);
            let _ = window::ReleaseDC(hwnd_raw as HWND, hdc);
            Self(hwnd_raw as HWND)
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = window::DestroyWindow(self.0);
            }
        }
    }

    unsafe fn make_section(protect: u32, size: u32) -> HANDLE {
        let h = CreateFileMappingW(INVALID_HANDLE_VALUE, null_mut(), protect, 0, size, null());
        assert!(!h.is_null());
        h
    }

    unsafe fn fill_section(sec: HANDLE, size: usize, byte: u8) {
        let view = file::MapViewOfFile(sec, FILE_MAP_WRITE, 0, 0, size);
        assert!(!view.is_null());
        std::ptr::write_bytes(view.cast::<u8>(), byte, size);
        assert_ne!(file::UnmapViewOfFile(view), FALSE);
    }

    unsafe fn read_section(sec: HANDLE, size: usize) -> Vec<u8> {
        let view = file::MapViewOfFile(sec, FILE_MAP_READ, 0, 0, size);
        assert!(!view.is_null());
        let out = std::slice::from_raw_parts(view.cast::<u8>(), size).to_vec();
        assert_ne!(file::UnmapViewOfFile(view), FALSE);
        out
    }

    unsafe fn create_batch_visual(cid: u32, map: *mut c_void, id: u32) {
        let words: [u32; 4] = [2, id, 0xB5, 0];
        for (i, w) in words.iter().enumerate() {
            map.cast::<u8>()
                .add(i * 4)
                .copy_from_nonoverlapping(w.to_le_bytes().as_ptr(), 4);
        }
        let mut proc_count = 0u32;
        let mut has_del = 0xAAu8;
        assert_eq!(
            batch132::NtDCompositionProcessChannelBatchBuffer(
                cid,
                16,
                &mut proc_count,
                &mut has_del
            ),
            STATUS_SUCCESS
        );
        assert_eq!(proc_count, 1);
    }

    #[test]
    fn layout_and_f16_math_match_dwmcore_rules() {
        assert_eq!(calc_bitmap_layout(0, 4, DXGI_FORMAT_B8G8R8A8_UNORM), None);
        assert_eq!(calc_bitmap_layout(4, 0, DXGI_FORMAT_B8G8R8A8_UNORM), None);
        assert_eq!(calc_bitmap_layout(3, 2, DXGI_FORMAT_R8_UNORM), Some((4, 8)));
        assert_eq!(calc_bitmap_layout(3, 2, DXGI_FORMAT_R8G8_UNORM), Some((8, 16)));
        assert_eq!(
            calc_bitmap_layout(5, 3, DXGI_FORMAT_B8G8R8A8_UNORM),
            Some((20, 60))
        );
        assert_eq!(
            calc_bitmap_layout(2, 2, DXGI_FORMAT_R16G16B16A16_FLOAT),
            Some((16, 32))
        );
        assert_eq!(
            calc_bitmap_layout(2, 2, DXGI_FORMAT_R32G32B32A32_FLOAT),
            Some((32, 64))
        );
        assert_eq!(calc_bitmap_layout(4, 4, 0), None);
        assert_eq!(calc_bitmap_layout(MAX_CAPTURE_DIM + 1, 1, DXGI_FORMAT_R8_UNORM), None);

        assert_eq!(u8_norm_to_f16(0), 0x0000);
        assert_eq!(u8_norm_to_f16(255), 0x3C00);
        // 128/255 ~= 0.5019608 -> exponent -1 (biased 14 = 0x3800), mantissa ~= 4 -> 0x3804
        assert_eq!(u8_norm_to_f16(128), 0x3804);
    }

    #[test]
    fn desktop_capture_validates_handles_rights_and_unaligned_luid() {
        unsafe {
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            let sec_rw = make_section(PAGE_READWRITE, 4096);
            let sec_ro = make_section(PAGE_READONLY, 4096);
            let mut sec_dup_ro: HANDLE = null_mut();
            assert_ne!(
                threads::DuplicateHandle(
                    handles::CURRENT_PROCESS,
                    sec_rw,
                    handles::CURRENT_PROCESS,
                    &mut sec_dup_ro,
                    FILE_MAP_READ,
                    FALSE,
                    0,
                ),
                FALSE
            );

            teb::set_last_error(0x1122_3344);

            // Null event/section -> STATUS_INVALID_PARAMETER.
            assert_eq!(
                NtDesktopCaptureBits(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, null_mut(), sec_rw),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDesktopCaptureBits(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, null_mut()),
                STATUS_INVALID_PARAMETER
            );

            // Unreadable display_id -> STATUS_INVALID_PARAMETER.
            let noaccess = VirtualAlloc(null_mut(), 0x4000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!noaccess.is_null());
            let mut old_prot = 0u32;
            assert_ne!(VirtualProtect(noaccess, 0x4000, PAGE_NOACCESS, &mut old_prot), FALSE);
            assert_eq!(
                NtDesktopCaptureBits(
                    noaccess.cast::<u64>(),
                    0,
                    0,
                    4,
                    4,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    ev,
                    sec_rw
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_ne!(VirtualFree(noaccess, 0, MEM_RELEASE), FALSE);

            // Wrong object types & invalid/pseudo handles.
            assert_eq!(
                NtDesktopCaptureBits(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, sec_rw, sec_rw),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtDesktopCaptureBits(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, ev),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtDesktopCaptureBits(
                    null(),
                    0,
                    0,
                    4,
                    4,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    handles::CURRENT_PROCESS,
                    sec_rw
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDesktopCaptureBits(
                    null(),
                    0,
                    0,
                    4,
                    4,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    ev,
                    0xDEAD_BEEFusize as HANDLE
                ),
                STATUS_INVALID_HANDLE
            );

            // Read-only / narrowed-access section -> STATUS_ACCESS_DENIED.
            assert_eq!(
                NtDesktopCaptureBits(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec_ro),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDesktopCaptureBits(null(), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec_dup_ro),
                STATUS_ACCESS_DENIED
            );

            // Event must still be unsignaled and LastError preserved.
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            assert_eq!(teb::last_error(), 0x1122_3344);

            // Unaligned valid default LUID succeeds and signals event.
            let mut odd_luid = [0x5Au8; 10];
            odd_luid[1..9].copy_from_slice(&DEFAULT_DESKTOP_LUID.to_le_bytes());
            assert_eq!(
                NtDesktopCaptureBits(
                    odd_luid.as_ptr().add(1).cast::<u64>(),
                    0,
                    0,
                    2,
                    2,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    ev,
                    sec_rw
                ),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(teb::last_error(), 0x1122_3344);

            assert_ne!(CloseHandle(sec_dup_ro), FALSE);
            assert_ne!(CloseHandle(sec_ro), FALSE);
            assert_ne!(CloseHandle(sec_rw), FALSE);
            assert_ne!(CloseHandle(ev), FALSE);
        }
    }

    #[test]
    fn desktop_color_order_alpha_and_transparent_padding() {
        use crate::misc::magnification::*;
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut persistent = MagColorEffect::default();
        persistent.transform.swap(0, 2);
        let mut transient = MagColorEffect::default();
        transient.transform[4][0] = 0.25;
        transient.transform[3][3] = 0.5;
        let mut buf = [0u8; 101];
        unsafe {
            let unaligned = buf.as_mut_ptr().add(1).cast::<MagColorEffect>();
            unaligned.write_unaligned(persistent);
            assert_eq!(NtUserSetDesktopColorTransform(unaligned), TRUE);
            assert_eq!(NtUserSetDesktopColorTransform(null()), FALSE);
            assert_eq!(MagSetFullscreenColorEffect(&transient), TRUE);
            let combined = desktop_color_matrix().unwrap();
            assert_eq!(MagSetFullscreenColorEffect(null()), TRUE);
            assert_eq!(NtUserSetDesktopColorTransform(&MagColorEffect::default()), TRUE);
            let mut pixels = [0, 0, 128, 128, 0, 0, 0, 0];
            apply_desktop_color(&mut pixels, &combined);
            assert_eq!(pixels, [64, 0, 16, 64, 0, 0, 0, 0]);
        }
    }

    #[test]
    fn desktop_capture_composites_live_guest_windows_zorder_cloaking_and_formats() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Paint two overlapping guest top-level windows inside virtual screen.
            // COLORREF is 0x00BBGGRR:
            //   back  = (R=0x11, G=0x22, B=0x33) -> 0x0033_2211
            //   front = (R=0xAA, G=0xBB, B=0xCC) -> 0x00CC_BBAA
            let _back = TestWindow::new(40, 40, 20, 20, 0x0033_2211);
            let front = TestWindow::new(48, 40, 12, 20, 0x00CC_BBAA);

            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            let sec = make_section(PAGE_READWRITE, 4096);
            fill_section(sec, 4096, 0x77);

            // Capture 16x4 strip starting at (40, 40): cols 0..8 = back, cols 8..16 = front.
            assert_eq!(
                NtDesktopCaptureBits(null(), 40, 40, 16, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let data = read_section(sec, 4096);
            // Col 2 -> back window (BGRA = 33, 22, 11, FF)
            assert_eq!(&data[2 * 4..3 * 4], &[0x33, 0x22, 0x11, 0xFF]);
            // Col 10 -> front window (BGRA = CC, BB, AA, FF)
            assert_eq!(&data[10 * 4..11 * 4], &[0xCC, 0xBB, 0xAA, 0xFF]);
            // Bytes past stride*height (256) remain untouched sentinel 0x77.
            assert_eq!(data[256], 0x77);

            // Cloak front window (DWMWA_CLOAK = 13) -> back window is now visible at col 10.
            let cloak = 1u32;
            assert_eq!(
                dwmapi::DwmSetWindowAttribute(
                    front.0,
                    DWMWA_CLOAK,
                    (&cloak as *const u32).cast::<u8>(),
                    4
                ),
                S_OK
            );
            assert_ne!(ResetEvent(ev), FALSE);
            assert_eq!(
                NtDesktopCaptureBits(null(), 40, 40, 16, 4, DXGI_FORMAT_R8G8B8A8_UNORM, ev, sec),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let rgba = read_section(sec, 256);
            // RGBA = [11, 22, 33, FF]
            assert_eq!(&rgba[10 * 4..11 * 4], &[0x11, 0x22, 0x33, 0xFF]);

            // Odd width 3 in R8_UNORM verifies 4-byte stride alignment and zero padding.
            assert_ne!(ResetEvent(ev), FALSE);
            fill_section(sec, 64, 0xEE);
            assert_eq!(
                NtDesktopCaptureBits(null(), 40, 40, 3, 2, DXGI_FORMAT_R8_UNORM, ev, sec),
                STATUS_SUCCESS
            );
            let r8 = read_section(sec, 16);
            assert_eq!(&r8[0..8], &[0x11, 0x11, 0x11, 0x00, 0x11, 0x11, 0x11, 0x00]);
            assert_eq!(r8[8], 0xEE);

            // R16G16B16A16_UNORM encodes 0x11*257, 0x22*257, 0x33*257, 0xFFFF.
            assert_ne!(ResetEvent(ev), FALSE);
            assert_eq!(
                NtDesktopCaptureBits(null(), 40, 40, 1, 1, DXGI_FORMAT_R16G16B16A16_UNORM, ev, sec),
                STATUS_SUCCESS
            );
            let u16px = read_section(sec, 8);
            assert_eq!(
                u16px,
                [0x11, 0x11, 0x22, 0x22, 0x33, 0x33, 0xFF, 0xFF]
            );

            // Out-of-virtual-screen capture produces transparent zero pixels in B8G8R8A8.
            assert_ne!(ResetEvent(ev), FALSE);
            fill_section(sec, 64, 0x99);
            assert_eq!(
                NtDesktopCaptureBits(null(), -2000, -2000, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec),
                STATUS_SUCCESS
            );
            let oob = read_section(sec, 20);
            assert_eq!(&oob[0..16], &[0u8; 16]);
            assert_eq!(&oob[16..20], &[0x99; 4]);

            // Unknown non-default LUID signals event without overwriting section.
            let unknown_luid = 0x1234_5678_9ABC_DEF0u64;
            assert_ne!(ResetEvent(ev), FALSE);
            fill_section(sec, 64, 0xA5);
            assert_eq!(
                NtDesktopCaptureBits(
                    &unknown_luid,
                    40,
                    40,
                    4,
                    4,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    ev,
                    sec
                ),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(&read_section(sec, 64)[..4], &[0xA5, 0xA5, 0xA5, 0xA5]);

            assert_ne!(CloseHandle(sec), FALSE);
            assert_ne!(CloseHandle(ev), FALSE);
        }
    }

    #[test]
    fn visual_capture_queues_replaces_commits_and_retires_on_destroy() {
        unsafe {
            let mut ch: HANDLE = null_mut();
            let mut ch_sz: usize = 0x1000;
            let mut ch_map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch, &mut ch_sz, &mut ch_map),
                STATUS_SUCCESS
            );
            let cid = ch as usize as u32;

            create_batch_visual(cid, ch_map, 1);

            let mut shared_sec: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateAndBindSharedSection(cid, 2, 0x1000, &mut shared_sec),
                STATUS_SUCCESS
            );

            let ev1 = CreateEventW(null_mut(), TRUE, FALSE, null());
            let ev2 = CreateEventW(null_mut(), TRUE, FALSE, null());
            let sec1 = make_section(PAGE_READWRITE, 4096);
            let sec2 = make_section(PAGE_READWRITE, 4096);
            fill_section(sec1, 128, 0xCC);
            fill_section(sec2, 128, 0xDD);

            // Negative checks: bad channel, non-visual shared section ID, missing visual, null handles.
            assert_eq!(
                NtVisualCaptureBits(0, 1, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtVisualCaptureBits(cid, 2, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtVisualCaptureBits(cid, 99, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtVisualCaptureBits(cid, 1, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, null_mut(), sec1),
                STATUS_INVALID_PARAMETER
            );

            // Queue first capture -> neither signaled nor written before commit.
            assert_eq!(
                NtVisualCaptureBits(cid, 1, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);
            assert_eq!(read_section(sec1, 4), vec![0xCC; 4]);

            // Replace pending capture on same channel -> ev1 never signaled, sec1 untouched.
            assert_eq!(
                NtVisualCaptureBits(cid, 1, 0, 0, 3, 2, DXGI_FORMAT_R8_UNORM, ev2, sec2),
                STATUS_SUCCESS
            );
            // Closing caller's handle after NtVisualCaptureBits still allows commit via retained ref.
            let mut sec2_view_h: HANDLE = null_mut();
            assert_ne!(
                threads::DuplicateHandle(
                    handles::CURRENT_PROCESS,
                    sec2,
                    handles::CURRENT_PROCESS,
                    &mut sec2_view_h,
                    FILE_MAP_READ,
                    FALSE,
                    0,
                ),
                FALSE
            );
            assert_ne!(CloseHandle(sec2), FALSE);

            let mut batch_id = 0u32;
            let mut in_sync = 0x55u8;
            assert_eq!(
                dcomp52::NtDCompositionCommitChannel(ch, &mut batch_id, &mut in_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_OBJECT_0);
            assert_eq!(read_section(sec1, 4), vec![0xCC; 4]);
            let out2 = read_section(sec2_view_h, 16);
            assert_eq!(&out2[0..8], &[0u8; 8]);
            assert_eq!(&out2[8..16], &[0xDD; 8]);

            // Destroy channel with a pending capture -> CompleteDisconnection signals event.
            assert_ne!(ResetEvent(ev1), FALSE);
            assert_eq!(
                NtVisualCaptureBits(cid, 1, 0, 0, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);
            assert_eq!(composition::NtDCompositionDestroyChannel(ch), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_OBJECT_0);

            // Destroyed channel rejects further calls.
            assert_eq!(
                NtVisualCaptureBits(cid, 1, 0, 0, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM, ev1, sec1),
                STATUS_ACCESS_DENIED
            );

            assert_ne!(CloseHandle(sec2_view_h), FALSE);
            assert_ne!(CloseHandle(sec1), FALSE);
            assert_ne!(CloseHandle(shared_sec), FALSE);
            assert_ne!(CloseHandle(ev2), FALSE);
            assert_ne!(CloseHandle(ev1), FALSE);
        }
    }
}
