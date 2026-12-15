//! Guest-local `kernel32.dll` graphical console screen buffer producer and
//! observable consumers (`CONSOLE_GRAPHICS_BUFFER`, `InvalidateConsoleDIBits`,
//! `SetConsoleCursor`, and the process console window `"ConsoleWindowClass"`).
//!
//! # Primary factual ABI & behavior evidence (static read-only binary inspection)
//! Verified with `llvm-objdump -d` and PDB symbol inspection against retail
//! Windows x64 images:
//!
//! 1. **Windows 10/11 x64 `kernel32.dll`** (SHA-256
//!    `c81c6fb1fcb852c5f0c8660097362b41914d51eee512c4c284dbf7dbd4f729c3`) and
//!    **Windows 7/8 x64 `kernel32.dll`** (SHA-256
//!    `260be62fcbc788d7fc312629059ef6563aebc4089fee0169d71fdeac93bacca7`):
//!    - `InvalidateConsoleDIBits` (`#926` RVA `0x73630`; Win7 `#866` RVA `0x65c90`):
//!      `BOOL WINAPI InvalidateConsoleDIBits(HANDLE hConsoleOutput, const SMALL_RECT *lpRect)`.
//!      Reads 8-byte `SMALL_RECT` (`{ Left, Top, Right, Bottom }` `i16`x4) and
//!      issues console L3 call `0x03000007`.
//!    - `SetConsoleCursor` (`#1321` RVA `0x72860`; Win7 `#1245` RVA `0x64fe0`):
//!      `BOOL WINAPI SetConsoleCursor(HANDLE hConsoleOutput, HCURSOR hCursor)`.
//!      Passes 8-byte `HCURSOR` in L3 console call `0x03000009`.
//!
//! 2. **Windows 10/11 x64 `kernelbase.dll`** (SHA-256
//!    `4b402f3f1d9638d19ae35f2450aa183f02db38a76aa6ade8ca3e2a4c3947bfb7`):
//!    - `CreateConsoleScreenBuffer` (`#199`, RVA `0x130300..0x130580`):
//!      When `dwFlags == CONSOLE_GRAPHICS_BUFFER` (`2`), `lpScreenBufferData` is
//!      a 40-byte (`0x28`) Win64 `CONSOLE_GRAPHICS_BUFFER_INFO`:
//!      `+0x00 DWORD dwBitMapInfoLength`, `+0x08 LPBITMAPINFO lpBitMapInfo`,
//!      `+0x10 DWORD dwUsage`, `+0x18 HANDLE hMutex` (OUT), `+0x20 PVOID lpBitMap` (OUT).
//!      Rejects `dwBitMapInfoLength > 0xFFE7` (`dwBitMapInfoLength + 0x18 > 0xFFFF`)
//!      with `STATUS_INTEGER_OVERFLOW` (`ERROR_ARITHMETIC_OVERFLOW` = `534`).
//!
//! 3. **Windows `conhostv1.dll`** (SHA-256
//!    `0892f872abeb0b0ad42c41e6bd0cf28789a9f2402091bda96f630e702a483050`) +
//!    **`ConhostV1.pdb`** (SHA-256
//!    `422aad2102addce566397e122a67664bc8d42f37f6b2fce9f175d35d5191a169`):
//!    - `CreateConsoleBitmap` (`0x18000fc70`) / `FreeConsoleBitmap` (`0x180010048`):
//!      Copies `BITMAPINFO`, normalizes positive `biHeight` to `-biHeight`
//!      (top-down) and forces `biCompression = BI_RGB (0)`, allocates a shared
//!      RW bitmap of `biSizeImage` bytes and a synchronization mutant (`hMutex`),
//!      and initializes `ScreenBufferSize = { biWidth, abs(biHeight) }` and
//!      `Window = { 0, 0, biWidth - 1, abs(biHeight) - 1 }`.
//!    - `SrvInvalidateBitMapRect` (`0x1800100f0`) -> `SB_WriteToScreen` (`0x180021c88`)
//!      -> `WriteRegionToScreenBitMap` (`0x180010304`):
//!      Requires `GENERIC_WRITE`; rejects non-graphics text buffers when no VDM
//!      buffer is registered (`STATUS_INVALID_PARAMETER` -> `ERROR_INVALID_PARAMETER`);
//!      for an inactive graphics buffer returns `TRUE` without painting; for the
//!      active graphics buffer clips `lpRect` to `Window`, acquires `hMutex`,
//!      calls `SetDIBitsToDevice` onto the console window DC with
//!      `XDest = Left - Window.Left`, `YDest = Top - Window.Top`,
//!      `XSrc = Left`, `YSrc = Height - 1 - Bottom`, `uStartScan = 0`,
//!      `cScanLines = Height`, and releases `hMutex`.
//!    - `SrvSetConsoleCursor` (`0x180023990`) + `ConsoleWindowProc` (`WM_SETCURSOR`
//!      `0x1800079c8`, `WM_PAINT` `0x180007800`):
//!      Strictly requires a `CONSOLE_GRAPHICS_BUFFER` handle (`HandleType & 0x4`)
//!      with `GENERIC_WRITE` (text-mode handles fail with `ERROR_INVALID_HANDLE`).
//!      Stores `hCursor` (or `ghNormalCursor` = `LoadCursorW(NULL, IDC_ARROW)`
//!      when `hCursor == NULL`) on the screen buffer and posts
//!      `PostMessageW(hConsoleWnd, WM_SETCURSOR, 0, -1)`. `ConsoleWindowProc`
//!      applies `SetCursor(NULL)` when `ShowConsoleCursor` count `< 0` and
//!      `SetCursor(screen->CursorHandle)` otherwise on `HTCLIENT`.
//!    - Note: `conhostv2.dll` (SHA-256
//!      `42ffda9d50aa93c648b5c407d8007fe19b63c0a256a55c51f832420772a766e7`)
//!      rejects `CONSOLE_GRAPHICS_BUFFER` (`0x180017de7`); this implementation
//!      follows the legacy `conhostv1.dll` contract in strictly guest-local state.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32 as gdi;
use crate::user32::{
    class, cursor, defproc, message, register_typed_host_wndproc, window, LPARAM, LRESULT, POINT,
    RECT, WPARAM,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Once;

pub(super) const CONSOLE_GRAPHICS_BUFFER: u32 = 2;

const DIB_RGB_COLORS: u32 = 0;
const DIB_PAL_COLORS: u32 = 1;
const BI_RGB: u32 = 0;

const CONSOLE_GRAPHICS_BUFFER_INFO_SIZE: usize = 40;
const BITMAPINFOHEADER_SIZE: usize = 40;
// Retail `kernelbase!CreateConsoleScreenBuffer` (`0x180130398..0x1801303a8`):
// checks `dwBitMapInfoLength <= 0xffff` and `dwBitMapInfoLength + 0x18 <= 0xffff`.
const MAX_BITMAPINFO_BYTES: usize = 0xFFE7;
const MAX_BITMAP_BYTES: usize = 64 * 1024 * 1024;
const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;

const INFINITE: u32 = 0xFFFF_FFFF;

const IDC_ARROW: usize = 32512;
const HTCLIENT: isize = 1;

const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETCURSOR: u32 = 0x0020;
const WM_NCHITTEST: u32 = 0x0084;
const WM_PRINTCLIENT: u32 = 0x0318;

const WS_POPUP: u32 = 0x8000_0000;
const CS_GLOBALCLASS: u32 = 0x4000;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;

/// Guards `console_wndproc` against re-locking `console_session()` while
/// `OwnedConsoleWindow::drop` is destroying the console HWND.
static DESTROYING_HWND: AtomicUsize = AtomicUsize::new(0);

static CONSOLE_CLASS_ONCE: Once = Once::new();

#[derive(Default)]
pub(super) struct OwnedConsoleWindow(pub(super) usize);

impl Drop for OwnedConsoleWindow {
    fn drop(&mut self) {
        let hwnd = self.0;
        self.0 = 0;
        if hwnd != 0 {
            let prev = DESTROYING_HWND.swap(hwnd, Ordering::AcqRel);
            unsafe {
                if window::IsWindow(hwnd as HWND) != FALSE {
                    window::DestroyWindow(hwnd as HWND);
                }
            }
            DESTROYING_HWND.store(prev, Ordering::Release);
        }
    }
}

/// Shared backing storage for a `CONSOLE_GRAPHICS_BUFFER`.
/// Held behind an `Arc` so in-flight `InvalidateConsoleDIBits` / `WM_PAINT`
/// transfers can drop all console locks before waiting on `server_mutex` and
/// calling `SetDIBitsToDevice`, remaining lifetime-safe even under concurrent
/// `CloseHandle`.
pub(super) struct GraphicsBacking {
    bmi: Vec<u8>,
    usage: u32,
    width: i32,
    height: i32,
    bits: crate::heap::ProcessView,
    bits_len: usize,
    server_mutex: Arc<crate::handles::MutexObj>,
}

pub(super) struct GraphicsBuffer {
    backing: Arc<GraphicsBacking>,
    /// Per-buffer mouse cursor (`ScreenInfo->CursorHandle` at `+0x40` in
    /// `conhostv1.dll`). `0` resolves lazily to `LoadCursorW(NULL, IDC_ARROW)`.
    cursor_handle: usize,
}

unsafe fn default_cursor() -> usize {
    cursor::LoadCursorW(ptr::null_mut(), IDC_ARROW as LPCWSTR)
}

fn ensure_console_class_registered() {
    CONSOLE_CLASS_ONCE.call_once(|| unsafe {
        let saved = teb::last_error();
        let cls = crate::strings::to_wide_z("ConsoleWindowClass");
        let wc = class::WNDCLASS {
            style: CS_GLOBALCLASS,
            wndproc: register_typed_host_wndproc(console_wndproc),
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: default_cursor(),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
        };
        let _ = class::RegisterClassW(&wc);
        teb::set_last_error(saved);
    });
}

fn resize_console_window_if_needed(hwnd: HWND, [w, h]: [i32; 2]) {
    let w = w.clamp(1, i16::MAX as i32);
    let h = h.clamp(1, i16::MAX as i32);
    unsafe {
        let mut rc = RECT::default();
        if window::GetClientRect(hwnd, &mut rc) != FALSE
            && (rc.right - rc.left) == w
            && (rc.bottom - rc.top) == h
        {
            return;
        }
        window::SetWindowPos(
            hwnd,
            ptr::null_mut(),
            0,
            0,
            w,
            h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Ensure the attached console session owns a live hidden `"ConsoleWindowClass"`
/// guest HWND. Never holds `console_session()` across USER32 window creation.
unsafe fn ensure_console_window(desired_size: Option<[i32; 2]>) -> Result<HWND, u32> {
    // Measuring the stock fonts enters GDI. Do it outside the console lock.
    let fonts = desired_size.is_none().then(console_fonts).and_then(Result::ok);
    let (existing, initial_size, title, lifetime) = {
        let session = attached()?;
        let existing = session.data.window.0;
        let lifetime = Arc::downgrade(&session.data.lifetime);
        if existing != 0 && window::IsWindow(existing as HWND) != FALSE {
            (existing, [0, 0], Vec::new(), lifetime)
        } else {
            let size = desired_size.unwrap_or_else(|| {
                let active = session.data.active();
                let screen = active.lock().unwrap();
                if let Some(gfx) = &screen.graphics {
                    let [ww, wh] = screen.window_size();
                    [ww.clamp(1, gfx.backing.width), wh.clamp(1, gfx.backing.height)]
                } else {
                    let [cols, rows] = screen.window_size();
                    let [cw, ch] = fonts.map_or([8, 16], |f| f[screen.font].cell);
                    [
                        cols.saturating_mul(cw).clamp(1, 4096),
                        rows.saturating_mul(ch).clamp(1, 4096),
                    ]
                }
            });
            let mut title = session
                .data
                .title
                .as_ref()
                .unwrap_or(&session.data.original_title)
                .clone();
            title.push(0);
            (0, size, title, lifetime)
        }
    };

    if existing != 0 {
        let hwnd = existing as HWND;
        if let Some(size) = desired_size {
            resize_console_window_if_needed(hwnd, size);
        }
        return Ok(hwnd);
    }

    // A creation hook may reenter GetConsoleWindow before publication.
    thread_local! { static CREATING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if CREATING.replace(true) { return Err(err::ERROR_INVALID_HANDLE); }
    ensure_console_class_registered();
    let cls = crate::strings::to_wide_z("ConsoleWindowClass");
    let w = initial_size[0].clamp(1, i16::MAX as i32);
    let h = initial_size[1].clamp(1, i16::MAX as i32);
    let created = window::CreateWindowExW(
        0,
        cls.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        0,
        0,
        w,
        h,
        ptr::null_mut(),
        0,
        ptr::null_mut(),
        ptr::null_mut(),
    );
    CREATING.set(false);
    if created.is_null() {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }

    let result = {
        let mut session = console_session().lock().unwrap();
        if !session.attached || !lifetime.ptr_eq(&Arc::downgrade(&session.data.lifetime)) {
            Err(err::ERROR_INVALID_HANDLE)
        } else {
            let live = session.data.window.0;
            if live != 0 && window::IsWindow(live as HWND) != FALSE {
                Ok((live as HWND, true))
            } else {
                session.data.window = OwnedConsoleWindow(created as usize);
                Ok((created, false))
            }
        }
    };

    match result {
        Ok((hwnd, raced)) => {
            if raced {
                window::DestroyWindow(created);
                if let Some(size) = desired_size {
                    resize_console_window_if_needed(hwnd, size);
                }
            }
            Ok(hwnd)
        }
        Err(e) => {
            window::DestroyWindow(created);
            Err(e)
        }
    }
}

/// Backing implementation for `kernel32!GetConsoleWindow` and
/// `kernelbase!GetConsoleWindow`. Returns `NULL` when detached and preserves
/// `LastError` on success.
pub(crate) unsafe fn console_window() -> HWND {
    let saved = teb::last_error();
    let hwnd = match ensure_console_window(None) {
        Ok(h) => h,
        Err(_) => {
            teb::set_last_error(saved);
            return ptr::null_mut();
        }
    };
    teb::set_last_error(saved);
    hwnd
}

/// Snapshot the currently active graphics screen buffer and viewport window
/// without holding console locks during GDI/USER32 calls.
fn snapshot_active_graphics() -> Option<(Arc<GraphicsBacking>, [i32; 4])> {
    let active = {
        let session = console_session().lock().unwrap();
        if !session.attached {
            return None;
        }
        session.data.active()
    };
    let screen = active.lock().unwrap();
    let gfx = screen.graphics.as_ref()?;
    Some((Arc::clone(&gfx.backing), screen.window))
}

/// Snapshot the active screen buffer's cursor display count and cursor handle.
fn snapshot_active_cursor() -> Option<(i32, usize)> {
    let active = {
        let session = console_session().lock().unwrap();
        if !session.attached {
            return None;
        }
        session.data.active()
    };
    let screen = active.lock().unwrap();
    let hcur = screen
        .graphics
        .as_ref()
        .map_or(0, |gfx| gfx.cursor_handle);
    Some((screen.cursor_show_count, hcur))
}

/// Blit `rect` (inclusive `SMALL_RECT` coordinates in buffer space) from a
/// `CONSOLE_GRAPHICS_BUFFER` onto the console window DC (or an explicit
/// `BeginPaint` / `WM_PRINTCLIENT` target DC), matching
/// `conhostv1.dll!SB_WriteToScreen` (`0x180021c88`) and
/// `WriteRegionToScreenBitMap` (`0x180010304`).
unsafe fn paint_graphics_rect(
    hwnd: HWND,
    backing: &GraphicsBacking,
    window_rect: [i32; 4],
    rect: [i32; 4],
    target_dc: Option<usize>,
) -> bool {
    let left = rect[0].max(window_rect[0]).max(0);
    let top = rect[1].max(window_rect[1]).max(0);
    let right = rect[2].min(window_rect[2]).min(backing.width - 1);
    let bottom = rect[3].min(window_rect[3]).min(backing.height - 1);
    if left > right || top > bottom {
        return true;
    }

    let x_dest = left - window_rect[0];
    let y_dest = top - window_rect[1];
    let dw_width = (right - left + 1) as u32;
    let dw_height = (bottom - top + 1) as u32;
    let x_src = left;
    // `backing.bmi` is normalized top-down (`biHeight = -backing.height`), so
    // `SetDIBitsToDevice`'s bottom-up `YSrc` is `Height - 1 - Bottom`, matching
    // `conhostv1.dll!WriteRegionToScreenBitMap` (`0x18001033e..0x18001034d`).
    let y_src = backing.height - 1 - bottom;
    let c_scan_lines = backing.height as u32;
    let window_w = (window_rect[2] - window_rect[0] + 1).max(1);
    let window_h = (window_rect[3] - window_rect[1] + 1).max(1);

    use crate::handles::{wait_for, WaitResult};
    let wait = wait_for(&[backing.server_mutex.clone()], false, INFINITE, false);
    if !matches!(wait, WaitResult::Object(0) | WaitResult::Abandoned(0)) {
        return false;
    }
    // The mutex wait and window creation can both outlive an activation.
    let current = {
        let session = console_session().lock().unwrap();
        session.attached && session.data.window.0 == hwnd as usize
    } && snapshot_active_graphics().is_some_and(|(active, viewport)| {
        std::ptr::eq(active.as_ref(), backing) && viewport == window_rect
    });
    if !current || !memory::guest_io_accessible(backing.bits.as_ptr() as usize, backing.bits_len, false) {
        backing.server_mutex.release(teb::thread_id());
        return false;
    }

    let (hdc, owned_dc) = match target_dc {
        Some(dc) => (dc, false),
        None => (window::GetDC(hwnd), true),
    };
    let painted = if hdc != 0 {
        if owned_dc {
            let _ = gdi::ensure_window_bitmap(hdc, window_w, window_h);
        }
        gdi::SetDIBitsToDevice(
            hdc,
            x_dest,
            y_dest,
            dw_width,
            dw_height,
            x_src,
            y_src,
            0,
            c_scan_lines,
            backing.bits.as_ptr().cast(),
            backing.bmi.as_ptr(),
            backing.usage,
        ) > 0
    } else {
        false
    };
    if owned_dc && hdc != 0 {
        window::ReleaseDC(hwnd, hdc);
    }
    backing.server_mutex.release(teb::thread_id());
    painted
}

/// Host window procedure for `"ConsoleWindowClass"`, implementing the
/// `WM_SETCURSOR`, `WM_PAINT`, `WM_PRINTCLIENT`, and `WM_ERASEBKGND` paths of
/// `conhostv1.dll!ConsoleWindowProc`.
unsafe extern "win64" fn console_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if DESTROYING_HWND.load(Ordering::Acquire) == hwnd as usize {
        return defproc::DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_SETCURSOR => {
            let mut hit_code = lparam;
            if hit_code == -1 {
                let mut pt = POINT::default();
                if cursor::GetCursorPos(&mut pt) != FALSE && window::WindowFromPoint(pt) == hwnd {
                    let packed =
                        (((pt.y as u16) as u32) << 16 | (pt.x as u16) as u32) as i32 as LPARAM;
                    hit_code = defproc::DefWindowProcW(hwnd, WM_NCHITTEST, 0, packed);
                }
            }
            if (hit_code as u16) as isize == HTCLIENT {
                if let Some((show_count, cursor_handle)) = snapshot_active_cursor() {
                    if show_count < 0 {
                        cursor::SetCursor(0);
                    } else {
                        let hcur = if cursor_handle != 0 {
                            cursor_handle
                        } else {
                            default_cursor()
                        };
                        cursor::SetCursor(hcur);
                    }
                    return 1;
                }
            }
            defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_PAINT => {
            let mut ps: window::PAINTSTRUCT = std::mem::zeroed();
            let hdc = window::BeginPaint(hwnd, &mut ps);
            if hdc != 0 {
                if let Some((backing, win_rect)) = snapshot_active_graphics() {
                    let rc = ps.rc_paint;
                    if rc.right > rc.left && rc.bottom > rc.top {
                        let update = [
                            win_rect[0].saturating_add(rc.left),
                            win_rect[1].saturating_add(rc.top),
                            win_rect[0].saturating_add(rc.right - 1),
                            win_rect[1].saturating_add(rc.bottom - 1),
                        ];
                        let _ = paint_graphics_rect(hwnd, &backing, win_rect, update, Some(hdc));
                    }
                } else {
                    eudc369::paint(hwnd, hdc);
                }
                window::EndPaint(hwnd, &ps);
            }
            0
        }
        WM_PRINTCLIENT => {
            let hdc = wparam;
            if hdc != 0 {
                if let Some((backing, win_rect)) = snapshot_active_graphics() {
                    let _ = paint_graphics_rect(hwnd, &backing, win_rect, win_rect, Some(hdc));
                } else {
                    eudc369::paint(hwnd, hdc);
                }
            }
            0
        }
        WM_ERASEBKGND => {
            if snapshot_active_graphics().is_some() {
                return 1;
            }
            defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => defproc::DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Producer hook invoked by `CreateConsoleScreenBuffer` when
/// `dwFlags == CONSOLE_GRAPHICS_BUFFER (2)`.
pub(super) unsafe fn create_graphics_screen_buffer(
    access: u32,
    handle_flags: u32,
    data: *mut c_void,
) -> HANDLE {
    let mut gbi_raw = [0u8; CONSOLE_GRAPHICS_BUFFER_INFO_SIZE];
    if let Err(e) = read_guest(data.cast::<u8>(), &mut gbi_raw) {
        return invalid_handle(e);
    }
    // Preflight output slots (`hMutex` + `lpBitMap` at `+0x18..+0x28`) before
    // allocating memory or handles so unwritable guest buffers leak nothing.
    let Some(out_addr) = (data as usize).checked_add(0x18) else {
        return invalid_handle(err::ERROR_NOACCESS);
    };
    if !memory::guest_io_accessible(out_addr, 16, true) {
        return invalid_handle(err::ERROR_NOACCESS);
    }

    let bmi_len = u32::from_le_bytes(gbi_raw[0..4].try_into().unwrap()) as usize;
    let bmi_ptr = u64::from_le_bytes(gbi_raw[8..16].try_into().unwrap()) as usize;
    let usage = u32::from_le_bytes(gbi_raw[16..20].try_into().unwrap());

    if bmi_len > MAX_BITMAPINFO_BYTES {
        return invalid_handle(ERROR_ARITHMETIC_OVERFLOW);
    }
    if bmi_len < BITMAPINFOHEADER_SIZE
        || bmi_ptr == 0
        || !matches!(usage, DIB_RGB_COLORS | DIB_PAL_COLORS)
    {
        return invalid_handle(err::ERROR_INVALID_PARAMETER);
    }

    let mut bmi = Vec::new();
    if bmi.try_reserve_exact(bmi_len).is_err() {
        return invalid_handle(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    bmi.resize(bmi_len, 0);
    if let Err(e) = read_guest(bmi_ptr as *const u8, &mut bmi) {
        return invalid_handle(e);
    }

    let bi_size = u32::from_le_bytes(bmi[0..4].try_into().unwrap()) as usize;
    let bi_width = i32::from_le_bytes(bmi[4..8].try_into().unwrap());
    let bi_height = i32::from_le_bytes(bmi[8..12].try_into().unwrap());
    let bi_planes = u16::from_le_bytes(bmi[12..14].try_into().unwrap());
    let bi_bit_count = u16::from_le_bytes(bmi[14..16].try_into().unwrap());
    let bi_compression = u32::from_le_bytes(bmi[16..20].try_into().unwrap());
    let bi_size_image = u32::from_le_bytes(bmi[20..24].try_into().unwrap()) as usize;
    let bi_clr_used = u32::from_le_bytes(bmi[32..36].try_into().unwrap()) as usize;

    if bi_size < BITMAPINFOHEADER_SIZE
        || bi_size > bmi_len
        || bi_width <= 0
        || bi_width > i16::MAX as i32
        || bi_height == 0
        || bi_height == i32::MIN
        || bi_height.unsigned_abs() > i16::MAX as u32
        || bi_planes != 1
        || !matches!(bi_bit_count, 1 | 4 | 8 | 16 | 24 | 32)
    {
        return invalid_handle(err::ERROR_INVALID_PARAMETER);
    }

    let abs_height = bi_height.unsigned_abs() as i32;
    let stride = match (bi_width as usize)
        .checked_mul(bi_bit_count as usize)
        .and_then(|bits| bits.checked_add(31))
    {
        Some(padded) => (padded / 32) * 4,
        None => return invalid_handle(err::ERROR_INVALID_PARAMETER),
    };
    let Some(min_image_bytes) = stride.checked_mul(abs_height as usize) else {
        return invalid_handle(err::ERROR_NOT_ENOUGH_MEMORY);
    };
    if bi_size_image == 0 || bi_size_image < min_image_bytes {
        return invalid_handle(err::ERROR_INVALID_PARAMETER);
    }
    if bi_size_image > MAX_BITMAP_BYTES || bi_width as usize * abs_height as usize > MAX_BITMAP_BYTES / 4 {
        return invalid_handle(err::ERROR_NOT_ENOUGH_MEMORY);
    }

    let colors = if bi_bit_count <= 8 {
        let full = 1usize << bi_bit_count;
        if bi_clr_used == 0 {
            full
        } else {
            bi_clr_used.min(full)
        }
    } else {
        bi_clr_used
    };
    let entry_size = if usage == DIB_PAL_COLORS { 2 } else { 4 };
    let Some(needed_bmi) = colors
        .checked_mul(entry_size)
        .and_then(|table| bi_size.checked_add(table))
    else {
        return invalid_handle(err::ERROR_INVALID_PARAMETER);
    };
    if needed_bmi > bmi_len {
        return invalid_handle(err::ERROR_INVALID_PARAMETER);
    }

    // Match `conhostv1.dll!CreateConsoleBitmap` (`0x18000fd67..0x18000fdc7`):
    // normalize positive `biHeight` to top-down `-biHeight` and force `BI_RGB`.
    if bi_height > 0 {
        bmi[8..12].copy_from_slice(&(-bi_height).to_le_bytes());
    }
    if bi_compression != BI_RGB {
        bmi[16..20].copy_from_slice(&BI_RGB.to_le_bytes());
    }

    let Some(view) = crate::heap::ProcessView::new(bi_size_image) else {
        return invalid_handle(err::ERROR_NOT_ENOUGH_MEMORY);
    };
    let bits = view.as_ptr();
    let mutex_obj = Arc::new(crate::handles::MutexObj::new(0, 0, None));
    let backing = Arc::new(GraphicsBacking {
        bmi,
        usage,
        width: bi_width,
        height: abs_height,
        bits: view,
        bits_len: bi_size_image,
        server_mutex: mutex_obj.clone(),
    });

    let client_mutex = crate::handles::insert(mutex_obj);
    if client_mutex.is_null() {
        return invalid_handle(err::ERROR_NOT_ENOUGH_MEMORY);
    }

    let created = {
        let session = match attached() {
            Ok(s) => s,
            Err(e) => {
                threads::CloseHandle(client_mutex);
                return invalid_handle(e);
            }
        };
        let mut screen = session.data.active().lock().unwrap().new_buffer();
        screen.width = bi_width;
        screen.height = abs_height;
        screen.window = [0, 0, bi_width - 1, abs_height - 1];
        screen.max_window = [bi_width, abs_height];
        screen.default_window = [bi_width, abs_height];
        screen.graphics = Some(GraphicsBuffer {
            backing,
            cursor_handle: 0,
        });
        file::open_console_device(
            &session,
            false,
            access,
            0,
            handle_flags,
            Some(Arc::new(Mutex::new(screen))),
        )
    };

    let handle = match created {
        Ok(h) => h,
        Err(e) => {
            threads::CloseHandle(client_mutex);
            return invalid_handle(e);
        }
    };

    let mut out_bytes = [0u8; 16];
    out_bytes[0..8].copy_from_slice(&(client_mutex as usize as u64).to_le_bytes());
    out_bytes[8..16].copy_from_slice(&(bits as usize as u64).to_le_bytes());
    if let Err(e) = write_guest(out_addr as *mut u8, &out_bytes) {
        threads::CloseHandle(handle);
        threads::CloseHandle(client_mutex);
        return invalid_handle(e);
    }

    handle
}

/// Activation hook invoked by `SetConsoleActiveScreenBuffer` after updating
/// `session.data.active` and releasing the `console_session()` lock.
pub(super) unsafe fn on_active_screen_changed(screen: &ScreenRef) {
    let gfx_snapshot = {
        let guard = screen.lock().unwrap();
        guard
            .graphics
            .as_ref()
            .map(|gfx| (Arc::clone(&gfx.backing), guard.window))
    };

    if let Some((backing, win_rect)) = gfx_snapshot {
        let size = [
            (win_rect[2] - win_rect[0] + 1).max(1),
            (win_rect[3] - win_rect[1] + 1).max(1),
        ];
        if let Ok(hwnd) = ensure_console_window(Some(size)) {
            let _ = paint_graphics_rect(hwnd, &backing, win_rect, win_rect, None);
            message::PostMessageW(hwnd, WM_SETCURSOR, 0, -1);
        }
    } else {
        let existing = {
            let session = console_session().lock().unwrap();
            if session.attached {
                session.data.window.0
            } else {
                0
            }
        };
        if existing != 0 && window::IsWindow(existing as HWND) != FALSE {
            eudc369::invalidate(Some(screen));
            message::PostMessageW(existing as HWND, WM_SETCURSOR, 0, -1);
        }
    }
}

/// Notification hook for `ShowConsoleCursor` matching
/// `conhostv1.dll!SrvShowConsoleCursor` (`0x180023de6..0x180023e01`).
pub(super) unsafe fn notify_cursor_change(screen: &ScreenRef) {
    let hwnd = {
        let session = console_session().lock().unwrap();
        if !session.attached || !Arc::ptr_eq(&session.data.active(), screen) {
            return;
        }
        session.data.window.0
    };
    if hwnd != 0 && window::IsWindow(hwnd as HWND) != FALSE {
        message::PostMessageW(hwnd as HWND, WM_SETCURSOR, 0, -1);
    }
}

pub unsafe extern "win64" fn InvalidateConsoleDIBits(
    handle: HANDLE,
    lp_rect: *const i16,
) -> BOOL {
    if lp_rect.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let raw_rect = match read_value::<[i16; 4]>(lp_rect.cast()) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let rect = raw_rect.map(i32::from);

    let (buffer, _) = match screen_handle(handle, WRITE) {
        Ok(pair) => pair,
        Err(e) => return fail(e),
    };

    let (backing, win_rect) = {
        let screen = buffer.lock().unwrap();
        match &screen.graphics {
            Some(gfx) => (Arc::clone(&gfx.backing), screen.window),
            None => return fail(err::ERROR_INVALID_PARAMETER),
        }
    };

    let is_active = {
        let session = match attached() {
            Ok(s) => s,
            Err(e) => return fail(e),
        };
        Arc::ptr_eq(&session.data.active(), &buffer)
    };
    if !is_active {
        return TRUE;
    }

    let size = [
        (win_rect[2] - win_rect[0] + 1).max(1),
        (win_rect[3] - win_rect[1] + 1).max(1),
    ];
    let hwnd = match ensure_console_window(Some(size)) {
        Ok(h) => h,
        Err(e) => return fail(e),
    };

    if !paint_graphics_rect(hwnd, &backing, win_rect, rect, None) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    TRUE
}

pub unsafe extern "win64" fn SetConsoleCursor(handle: HANDLE, hcursor: usize) -> BOOL {
    let (buffer, _) = match screen_handle(handle, WRITE) {
        Ok(pair) => pair,
        Err(e) => return fail(e),
    };

    // Resolve default arrow cursor before locking the screen buffer.
    let effective = if hcursor == 0 {
        default_cursor()
    } else {
        hcursor
    };

    let win_size = {
        let mut screen = buffer.lock().unwrap();
        let Some(gfx) = screen.graphics.as_mut() else {
            // `conhostv1.dll!SrvSetConsoleCursor` (`0x1800239b3`) passes
            // `CONSOLE_GRAPHICS_OUTPUT_HANDLE` (0x4) only, rejecting text buffers.
            return fail(err::ERROR_INVALID_HANDLE);
        };
        gfx.cursor_handle = effective;
        [
            (screen.window[2] - screen.window[0] + 1).max(1),
            (screen.window[3] - screen.window[1] + 1).max(1),
        ]
    };

    let (is_active, existing_hwnd) = {
        let session = match attached() {
            Ok(s) => s,
            Err(e) => return fail(e),
        };
        (
            Arc::ptr_eq(&session.data.active(), &buffer),
            session.data.window.0,
        )
    };

    let hwnd = if is_active {
        match ensure_console_window(Some(win_size)) {
            Ok(h) => h,
            Err(e) => return fail(e),
        }
    } else if existing_hwnd != 0 && window::IsWindow(existing_hwnd as HWND) != FALSE {
        existing_hwnd as HWND
    } else {
        ptr::null_mut()
    };

    if !hwnd.is_null() {
        message::PostMessageW(hwnd, WM_SETCURSOR, 0, -1);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::MSG;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const WAIT_OBJECT_0: u32 = 0;

    const WM_MOUSEMOVE: i32 = 0x0200;
    const PM_REMOVE: u32 = 0x0001;
    const PW_CLIENTONLY: u32 = 1;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const IDC_CROSS: usize = 32515;

    fn make_bmi_header(w: i32, h: i32, bpp: u16, size_image: u32, clr_used: u32) -> [u8; 40] {
        let mut hdr = [0u8; 40];
        hdr[0..4].copy_from_slice(&40u32.to_le_bytes());
        hdr[4..8].copy_from_slice(&w.to_le_bytes());
        hdr[8..12].copy_from_slice(&h.to_le_bytes());
        hdr[12..14].copy_from_slice(&1u16.to_le_bytes());
        hdr[14..16].copy_from_slice(&bpp.to_le_bytes());
        hdr[16..20].copy_from_slice(&BI_RGB.to_le_bytes());
        hdr[20..24].copy_from_slice(&size_image.to_le_bytes());
        hdr[32..36].copy_from_slice(&clr_used.to_le_bytes());
        hdr
    }

    fn write_gbi(dst: &mut [u8], bmi_len: u32, bmi_ptr: usize, usage: u32) {
        dst[0..4].copy_from_slice(&bmi_len.to_le_bytes());
        dst[4..8].copy_from_slice(&0u32.to_le_bytes());
        dst[8..16].copy_from_slice(&(bmi_ptr as u64).to_le_bytes());
        dst[16..20].copy_from_slice(&usage.to_le_bytes());
        dst[20..40].fill(0);
    }

    fn read_gbi_out(src: &[u8]) -> (HANDLE, *mut u8) {
        let h = u64::from_le_bytes(src[24..32].try_into().unwrap()) as usize as HANDLE;
        let p = u64::from_le_bytes(src[32..40].try_into().unwrap()) as usize as *mut u8;
        (h, p)
    }

    fn pack_lparam(lo: i32, hi: i32) -> LPARAM {
        (((lo as u32) & 0xFFFF) | (((hi as u32) & 0xFFFF) << 16)) as i32 as LPARAM
    }

    #[test]
    fn graphics_buffer_dib_invalidation_paint_viewport_and_palette() {
        unsafe {
            let _: unsafe extern "win64" fn(HANDLE, *const i16) -> BOOL = InvalidateConsoleDIBits;
            let _: unsafe extern "win64" fn(HANDLE, usize) -> BOOL = SetConsoleCursor;

            let _session = super::super::tests::Session::new();
            let text_buf = CreateConsoleScreenBuffer(
                0xC000_0000,
                3,
                ptr::null(),
                1,
                ptr::null_mut(),
            );
            assert_ne!(text_buf, INVALID_HANDLE_VALUE);

            // 1. Validation & fault-safety checks before any allocation.
            assert_eq!(
                CreateConsoleScreenBuffer(0xC000_0000, 3, ptr::null(), CONSOLE_GRAPHICS_BUFFER, ptr::null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let bmi_bad_len = make_bmi_header(8, -8, 32, 8 * 8 * 4, 0);
            let mut gbi_bad = [0u8; 40];
            write_gbi(&mut gbi_bad, 0xFFE8, bmi_bad_len.as_ptr() as usize, DIB_RGB_COLORS);
            assert_eq!(
                CreateConsoleScreenBuffer(
                    0xC000_0000,
                    3,
                    ptr::null(),
                    CONSOLE_GRAPHICS_BUFFER,
                    gbi_bad.as_mut_ptr().cast(),
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), ERROR_ARITHMETIC_OVERFLOW);

            // Zero biSizeImage fails with ERROR_INVALID_PARAMETER.
            let bmi_zero = make_bmi_header(8, -8, 32, 0, 0);
            write_gbi(&mut gbi_bad, 40, bmi_zero.as_ptr() as usize, DIB_RGB_COLORS);
            assert_eq!(
                CreateConsoleScreenBuffer(
                    0xC000_0000,
                    3,
                    ptr::null(),
                    CONSOLE_GRAPHICS_BUFFER,
                    gbi_bad.as_mut_ptr().cast(),
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Read-only CONSOLE_GRAPHICS_BUFFER_INFO fails cleanly with ERROR_NOACCESS.
            let ro_page = memory::VirtualAlloc(ptr::null_mut(), 0x4000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut valid_gbi = [0u8; 40];
            write_gbi(&mut valid_gbi, 40, bmi_bad_len.as_ptr() as usize, DIB_RGB_COLORS);
            ptr::copy_nonoverlapping(valid_gbi.as_ptr(), ro_page.cast::<u8>(), 40);
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(ro_page, 0x4000, PAGE_READONLY, &mut old_prot), TRUE);
            assert_eq!(
                CreateConsoleScreenBuffer(0xC000_0000, 3, ptr::null(), CONSOLE_GRAPHICS_BUFFER, ro_page),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(memory::VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);

            // 2. Create 16x12 32bpp graphics buffer via odd-aligned GBI + odd-aligned BITMAPINFO.
            let mut bmi_unaligned = [0xAAu8; 42];
            bmi_unaligned[1..41].copy_from_slice(&make_bmi_header(16, -12, 32, 16 * 12 * 4, 0));
            let mut gbi_unaligned = [0xBBu8; 42];
            write_gbi(
                &mut gbi_unaligned[1..41],
                40,
                bmi_unaligned.as_ptr().add(1) as usize,
                DIB_RGB_COLORS,
            );
            let hgfx = CreateConsoleScreenBuffer(
                0xC000_0000,
                3,
                ptr::null(),
                CONSOLE_GRAPHICS_BUFFER,
                gbi_unaligned.as_mut_ptr().add(1).cast(),
            );
            assert_ne!(hgfx, INVALID_HANDLE_VALUE);
            assert_eq!((gbi_unaligned[0], gbi_unaligned[41]), (0xBB, 0xBB));
            let (hmutex, bits) = read_gbi_out(&gbi_unaligned[1..41]);
            assert!(!hmutex.is_null() && !bits.is_null());

            // Buffer dimensions match BITMAPINFOHEADER.
            let mut csbi = [0u16; 11];
            assert_eq!(file::GetConsoleScreenBufferInfo(hgfx, csbi.as_mut_ptr()), TRUE);
            assert_eq!((csbi[0] as i16, csbi[1] as i16), (16, 12));
            assert_eq!(
                (csbi[5] as i16, csbi[6] as i16, csbi[7] as i16, csbi[8] as i16),
                (0, 0, 15, 11)
            );

            // Text-mode buffer, read-only graphics buffer, null/unreadable rect checks.
            let sample_rect = [0i16, 0, 3, 3];
            assert_eq!(InvalidateConsoleDIBits(text_buf, sample_rect.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(InvalidateConsoleDIBits(hgfx, ptr::null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let noacc = memory::VirtualAlloc(ptr::null_mut(), 0x4000, MEM_COMMIT_RESERVE, PAGE_NOACCESS);
            assert!(!noacc.is_null());
            assert_eq!(InvalidateConsoleDIBits(hgfx, noacc.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(memory::VirtualFree(noacc, 0, MEM_RELEASE), TRUE);

            let mut ro_gbi = [0u8; 40];
            write_gbi(&mut ro_gbi, 40, bmi_bad_len.as_ptr() as usize, DIB_RGB_COLORS);
            let hgfx_ro = CreateConsoleScreenBuffer(
                0x8000_0000,
                3,
                ptr::null(),
                CONSOLE_GRAPHICS_BUFFER,
                ro_gbi.as_mut_ptr().cast(),
            );
            assert_ne!(hgfx_ro, INVALID_HANDLE_VALUE);
            let (ro_mutex, _) = read_gbi_out(&ro_gbi);
            assert_eq!(InvalidateConsoleDIBits(hgfx_ro, sample_rect.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(threads::CloseHandle(ro_mutex), TRUE);
            assert_eq!(CloseConsoleHandle(hgfx_ro), TRUE);

            // 3. Activate graphics buffer -> console HWND created & sized to 16x12.
            assert_eq!(SetConsoleActiveScreenBuffer(hgfx), TRUE);
            let hwnd = console_window();
            assert!(!hwnd.is_null());
            assert_eq!(window::IsWindow(hwnd), TRUE);
            let mut cls_buf = [0u16; 32];
            let cls_len = window::GetClassNameW(hwnd, cls_buf.as_mut_ptr(), 32) as usize;
            assert_eq!(String::from_utf16_lossy(&cls_buf[..cls_len]), "ConsoleWindowClass");

            // Write distinct pixels into DIB under hMutex; test same-thread reentrant
            // InvalidateConsoleDIBits on an unaligned SMALL_RECT {2, 3, 5, 6}.
            assert_eq!(threads::WaitForSingleObject(hmutex, INFINITE), WAIT_OBJECT_0);
            // (0, 0): BGR = [0x10, 0x20, 0x30] -> COLORREF 0x0010_2030 (outside rect!)
            ptr::copy_nonoverlapping([0x10u8, 0x20, 0x30, 0xFF].as_ptr(), bits, 4);
            // (2, 3): BGR = [0x78, 0x56, 0x34] -> COLORREF 0x0078_5634 (inside rect!)
            ptr::copy_nonoverlapping([0x78u8, 0x56, 0x34, 0xFF].as_ptr(), bits.add((3 * 16 + 2) * 4), 4);
            // (5, 6): BGR = [0xEF, 0xCD, 0xAB] -> COLORREF 0x00EF_CDAB (inside rect!)
            ptr::copy_nonoverlapping([0xEFu8, 0xCD, 0xAB, 0xFF].as_ptr(), bits.add((6 * 16 + 5) * 4), 4);

            let mut rect_raw = [0xDDu8; 10];
            let rect_bytes: [u8; 8] = [
                2i16.to_le_bytes()[0], 2i16.to_le_bytes()[1],
                3i16.to_le_bytes()[0], 3i16.to_le_bytes()[1],
                5i16.to_le_bytes()[0], 5i16.to_le_bytes()[1],
                6i16.to_le_bytes()[0], 6i16.to_le_bytes()[1],
            ];
            rect_raw[1..9].copy_from_slice(&rect_bytes);
            assert_eq!(InvalidateConsoleDIBits(hgfx, rect_raw.as_ptr().add(1).cast()), TRUE);
            assert_eq!((rect_raw[0], rect_raw[9]), (0xDD, 0xDD));
            // Same-thread reentrancy preserved our mutex ownership.
            assert_eq!(threads::ReleaseMutex(hmutex), TRUE);

            let hdc = window::GetDC(hwnd);
            assert_ne!(hdc, 0);
            assert_eq!(gdi::GetPixel(hdc, 2, 3), 0x0078_5634);
            assert_eq!(gdi::GetPixel(hdc, 5, 6), 0x00EF_CDAB);
            assert_eq!(gdi::GetPixel(hdc, 0, 0), 0x0000_0000);

            // Second invalidation reveals (0, 0) without clobbering (2, 3).
            assert_eq!(InvalidateConsoleDIBits(hgfx, [0i16, 0, 1, 1].as_ptr()), TRUE);
            assert_eq!(gdi::GetPixel(hdc, 0, 0), 0x0010_2030);
            assert_eq!(gdi::GetPixel(hdc, 2, 3), 0x0078_5634);
            window::ReleaseDC(hwnd, hdc);

            // Scrolled viewport via SetConsoleWindowInfo: DIB (2, 3) lands at client (0, 0).
            assert_eq!(file::SetConsoleWindowInfo(hgfx, TRUE, [2u16, 3, 9, 10].as_ptr()), TRUE);
            assert_eq!(InvalidateConsoleDIBits(hgfx, [2i16, 3, 9, 10].as_ptr()), TRUE);
            let hdc_scroll = window::GetDC(hwnd);
            assert_ne!(hdc_scroll, 0);
            assert_eq!(gdi::GetPixel(hdc_scroll, 0, 0), 0x0078_5634);
            assert_eq!(gdi::GetPixel(hdc_scroll, 3, 3), 0x00EF_CDAB);
            window::ReleaseDC(hwnd, hdc_scroll);

            assert_eq!(file::SetConsoleWindowInfo(hgfx, TRUE, [0u16, 0, 15, 11].as_ptr()), TRUE);
            assert_eq!(InvalidateConsoleDIBits(hgfx, [0i16, 0, 15, 11].as_ptr()), TRUE);
            let hdc = window::GetDC(hwnd);
            assert_ne!(hdc, 0);

            // 4. WM_PAINT and PrintWindow observe live DIB updates.
            // USER32 suppresses update regions for a hidden window.
            window::ShowWindow(hwnd, 4); // SW_SHOWNOACTIVATE
            assert_eq!(window::IsWindowVisible(hwnd), TRUE);
            ptr::copy_nonoverlapping([0x44u8, 0x55, 0x66, 0xFF].as_ptr(), bits.add((1 * 16 + 1) * 4), 4);
            assert_eq!(window::InvalidateRect(hwnd, ptr::null(), FALSE), TRUE);
            assert_eq!(window::UpdateWindow(hwnd), TRUE);
            assert_eq!(gdi::GetPixel(hdc, 1, 1), 0x0044_5566);

            let memdc = gdi::CreateCompatibleDC(hdc);
            let membm = gdi::CreateCompatibleBitmap(hdc, 16, 12);
            let old_bm = gdi::SelectObject(memdc, membm);
            assert_eq!(window::PrintWindow(hwnd, memdc, PW_CLIENTONLY), TRUE);
            assert_eq!(gdi::GetPixel(memdc, 1, 1), 0x0044_5566);
            assert_eq!(gdi::GetPixel(memdc, 2, 3), 0x0078_5634);
            gdi::SelectObject(memdc, old_bm);
            gdi::DeleteObject(membm);
            gdi::DeleteDC(memdc);

            // 5. Cross-thread hMutex synchronization + early client CloseHandle(hMutex).
            assert_eq!(threads::WaitForSingleObject(hmutex, INFINITE), WAIT_OBJECT_0);
            let bits_addr = bits as usize;
            let hgfx_addr = hgfx as usize;
            let worker = std::thread::spawn(move || {
                // Blocks on server_mutex until main thread finishes writing and releases hmutex.
                assert_eq!(InvalidateConsoleDIBits(hgfx_addr as HANDLE, [4i16, 4, 4, 4].as_ptr()), TRUE);
            });
            std::thread::sleep(std::time::Duration::from_millis(20));
            ptr::copy_nonoverlapping([0x99u8, 0x88, 0x77, 0xFF].as_ptr(), (bits_addr + (4 * 16 + 4) * 4) as *mut u8, 4);
            assert_eq!(threads::ReleaseMutex(hmutex), TRUE);
            worker.join().unwrap();
            assert_eq!(gdi::GetPixel(hdc, 4, 4), 0x0099_8877);

            // Closing caller's hMutex does not break server_mutex.
            assert_eq!(threads::CloseHandle(hmutex), TRUE);
            ptr::copy_nonoverlapping([0x12u8, 0x34, 0x56, 0xFF].as_ptr(), bits.add((4 * 16 + 4) * 4), 4);
            assert_eq!(InvalidateConsoleDIBits(hgfx, [4i16, 4, 4, 4].as_ptr()), TRUE);
            assert_eq!(gdi::GetPixel(hdc, 4, 4), 0x0012_3456);

            // 6. Second inactive 8bpp indexed buffer with positive biHeight (+8 -> top-down).
            let mut bmi8 = [0u8; 40 + 4 * 4];
            bmi8[0..40].copy_from_slice(&make_bmi_header(8, 8, 8, 8 * 8, 4));
            bmi8[40..44].copy_from_slice(&[0x00, 0x00, 0x00, 0x00]); // index 0 = black
            bmi8[44..48].copy_from_slice(&[0xAA, 0xBB, 0xCC, 0x00]); // index 1 = RGB(0xCC,0xBB,0xAA)
            let mut gbi8 = [0u8; 40];
            write_gbi(&mut gbi8, bmi8.len() as u32, bmi8.as_ptr() as usize, DIB_RGB_COLORS);
            let hgfx2 = CreateConsoleScreenBuffer(
                0xC000_0000,
                3,
                ptr::null(),
                CONSOLE_GRAPHICS_BUFFER,
                gbi8.as_mut_ptr().cast(),
            );
            assert_ne!(hgfx2, INVALID_HANDLE_VALUE);
            let (hmutex2, bits2) = read_gbi_out(&gbi8);
            *bits2.add(1 * 8 + 2) = 1; // row 1 (top-down), col 2 -> index 1
            // Inactive buffer invalidation succeeds without overwriting active hgfx's pixels.
            assert_eq!(InvalidateConsoleDIBits(hgfx2, [0i16, 0, 7, 7].as_ptr()), TRUE);
            assert_eq!(gdi::GetPixel(hdc, 2, 3), 0x0078_5634);
            window::ReleaseDC(hwnd, hdc);

            // Activating hgfx2 resizes and paints its indexed DIB onto the console HWND.
            assert_eq!(SetConsoleActiveScreenBuffer(hgfx2), TRUE);
            let hdc2 = window::GetDC(hwnd);
            assert_eq!(gdi::GetPixel(hdc2, 2, 1), 0x00AA_BBCC);
            assert_eq!(gdi::GetPixel(hdc2, 0, 0), 0x0000_0000);
            window::ReleaseDC(hwnd, hdc2);

            assert_eq!(threads::CloseHandle(hmutex2), TRUE);
            assert_eq!(CloseConsoleHandle(hgfx2), TRUE);
            assert_eq!(CloseConsoleHandle(hgfx), TRUE);
            assert_eq!(CloseConsoleHandle(text_buf), TRUE);
        }
    }

    #[test]
    fn console_cursor_set_show_reset_and_buffer_switch() {
        unsafe {
            let saved_cursor = cursor::GetCursor();
            let hwnd_to_check;
            {
                let _session = super::super::tests::Session::new();
                let text_buf = CreateConsoleScreenBuffer(0xC000_0000, 3, ptr::null(), 1, ptr::null_mut());
                assert_ne!(text_buf, INVALID_HANDLE_VALUE);

                let bmi = make_bmi_header(8, -8, 32, 8 * 8 * 4, 0);
                let mut gbi1 = [0u8; 40];
                write_gbi(&mut gbi1, 40, bmi.as_ptr() as usize, DIB_RGB_COLORS);
                let hgfx1 = CreateConsoleScreenBuffer(
                    0xC000_0000,
                    3,
                    ptr::null(),
                    CONSOLE_GRAPHICS_BUFFER,
                    gbi1.as_mut_ptr().cast(),
                );
                let (m1, _) = read_gbi_out(&gbi1);

                let mut gbi2 = [0u8; 40];
                write_gbi(&mut gbi2, 40, bmi.as_ptr() as usize, DIB_RGB_COLORS);
                let hgfx2 = CreateConsoleScreenBuffer(
                    0xC000_0000,
                    3,
                    ptr::null(),
                    CONSOLE_GRAPHICS_BUFFER,
                    gbi2.as_mut_ptr().cast(),
                );
                let (m2, _) = read_gbi_out(&gbi2);

                let mut gbi_ro = [0u8; 40];
                write_gbi(&mut gbi_ro, 40, bmi.as_ptr() as usize, DIB_RGB_COLORS);
                let hgfx_ro = CreateConsoleScreenBuffer(
                    0x8000_0000,
                    3,
                    ptr::null(),
                    CONSOLE_GRAPHICS_BUFFER,
                    gbi_ro.as_mut_ptr().cast(),
                );
                let (m_ro, _) = read_gbi_out(&gbi_ro);

                let h_arrow = cursor::LoadCursorW(ptr::null_mut(), IDC_ARROW as LPCWSTR);
                let h_cross = cursor::LoadCursorW(ptr::null_mut(), IDC_CROSS as LPCWSTR);
                let and_mask = [0xFFu8; 32];
                let xor_mask = [0x01u8; 32];
                let h_custom = cursor::CreateCursor(
                    ptr::null_mut(),
                    2,
                    2,
                    16,
                    16,
                    and_mask.as_ptr(),
                    xor_mask.as_ptr(),
                );
                assert!(h_arrow != 0 && h_cross != 0 && h_custom != 0 && h_custom != h_arrow);

                // Negative handle & access checks (matching conhostv1 SrvSetConsoleCursor).
                assert_eq!(SetConsoleCursor(INVALID_HANDLE_VALUE, h_custom), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(SetConsoleCursor(text_buf, h_custom), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(SetConsoleCursor(hgfx_ro, h_custom), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

                // Activate hgfx1, set custom cursor, observe posted WM_SETCURSOR(0, -1)
                // and HTCLIENT WM_SETCURSOR cursor update.
                assert_eq!(SetConsoleActiveScreenBuffer(hgfx1), TRUE);
                let hwnd = console_window();
                assert!(!hwnd.is_null());
                hwnd_to_check = hwnd;

                // Drain any prior WM_SETCURSOR from activation.
                let mut msg: MSG = std::mem::zeroed();
                while message::PeekMessageW(&mut msg, hwnd, WM_SETCURSOR, WM_SETCURSOR, PM_REMOVE) != FALSE {}

                assert_eq!(SetConsoleCursor(hgfx1, h_custom), TRUE);
                assert_eq!(
                    message::PeekMessageW(&mut msg, hwnd, WM_SETCURSOR, WM_SETCURSOR, PM_REMOVE),
                    TRUE
                );
                assert_eq!(msg.message, WM_SETCURSOR);
                assert_eq!(msg.wparam, 0);
                assert_eq!(msg.lparam, -1);

                cursor::SetCursor(h_arrow);
                assert_eq!(
                    message::SendMessageW(
                        hwnd,
                        WM_SETCURSOR,
                        hwnd as usize,
                        pack_lparam(HTCLIENT as i32, WM_MOUSEMOVE),
                    ),
                    1
                );
                assert_eq!(cursor::GetCursor(), h_custom);

                // ShowConsoleCursor hides (< 0 -> NULL) and restores (>= 0 -> h_custom).
                assert_eq!(ShowConsoleCursor(hgfx1, FALSE), -1);
                assert_eq!(
                    message::SendMessageW(
                        hwnd,
                        WM_SETCURSOR,
                        hwnd as usize,
                        pack_lparam(HTCLIENT as i32, WM_MOUSEMOVE),
                    ),
                    1
                );
                assert_eq!(cursor::GetCursor(), 0);
                assert_eq!(ShowConsoleCursor(hgfx1, TRUE), 0);
                assert_eq!(
                    message::SendMessageW(
                        hwnd,
                        WM_SETCURSOR,
                        hwnd as usize,
                        pack_lparam(HTCLIENT as i32, WM_MOUSEMOVE),
                    ),
                    1
                );
                assert_eq!(cursor::GetCursor(), h_custom);

                // Independent cursor on hgfx2 takes effect when hgfx2 becomes active.
                assert_eq!(SetConsoleCursor(hgfx2, h_cross), TRUE);
                assert_eq!(
                    message::SendMessageW(
                        hwnd,
                        WM_SETCURSOR,
                        hwnd as usize,
                        pack_lparam(HTCLIENT as i32, WM_MOUSEMOVE),
                    ),
                    1
                );
                assert_eq!(cursor::GetCursor(), h_custom);
                assert_eq!(SetConsoleActiveScreenBuffer(hgfx2), TRUE);
                assert_eq!(
                    message::SendMessageW(
                        hwnd,
                        WM_SETCURSOR,
                        hwnd as usize,
                        pack_lparam(HTCLIENT as i32, WM_MOUSEMOVE),
                    ),
                    1
                );
                assert_eq!(cursor::GetCursor(), h_cross);

                // NULL resets graphics buffer cursor to IDC_ARROW.
                assert_eq!(SetConsoleCursor(hgfx2, 0), TRUE);
                assert_eq!(
                    message::SendMessageW(
                        hwnd,
                        WM_SETCURSOR,
                        hwnd as usize,
                        pack_lparam(HTCLIENT as i32, WM_MOUSEMOVE),
                    ),
                    1
                );
                assert_eq!(cursor::GetCursor(), h_arrow);

                assert_eq!(cursor::DestroyCursor(h_custom), TRUE);
                assert_eq!(threads::CloseHandle(m_ro), TRUE);
                assert_eq!(threads::CloseHandle(m2), TRUE);
                assert_eq!(threads::CloseHandle(m1), TRUE);
                assert_eq!(CloseConsoleHandle(hgfx_ro), TRUE);
                assert_eq!(CloseConsoleHandle(hgfx2), TRUE);
                assert_eq!(CloseConsoleHandle(hgfx1), TRUE);
                assert_eq!(CloseConsoleHandle(text_buf), TRUE);
            }
            // Dropping the console session destroys its ConsoleWindowClass HWND.
            assert_eq!(window::IsWindow(hwnd_to_check), FALSE);
            cursor::SetCursor(saved_cursor);
        }
    }
}
