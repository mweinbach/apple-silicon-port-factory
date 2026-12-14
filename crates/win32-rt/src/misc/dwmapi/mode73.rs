//! Retail Windows 11 `10.0.26100.863` x64 `dwmapi.dll` shell-side iconic
//! thumbnail producer (`#160`, `DwmpSetIconicThumbnail`, ordinal-only).
//!
//! # Primary factual ABI & behavior evidence (static read-only binary inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `dwmapi.dll`
//! (`ImageBase = 0x180000000`, `llvm-objdump -p/-d`), `win32kfull.sys`,
//! `win32kbase.sys`, and Wine 12 `dlls/dwmapi/dwmapi.spec`:
//! - `#160` (`DwmpSetIconicThumbnail`, RVA `0x133d0..0x13a07`, ordinal-only,
//!   Wine 12 `dwmapi.spec` line 55 `160 stub @`):
//!   `(hwnd: HWND, hbitmap: usize, color: DWORD, min_width: i32) -> HRESULT`.
//!   - Emits the exact same ETW start/stop event descriptors (`0x180018bb0`
//!     ID `0x001b` / `0x180018df8` ID `0x001c`) as `DwmSetIconicThumbnail`
//!     (`0x8b50`).
//!   - Shell process gate (`0x18001346d..0x1800134b7`): calls
//!     `USER32!GetShellWindow()`, `USER32!GetWindowThreadProcessId`, and
//!     `GetCurrentProcessId()`; rejects null `hwnd` or any non-shell caller
//!     with `E_INVALIDARG` (`0x80070057`).
//!   - Non-null `hbitmap` path (`0x1800134ca..0x180013837`):
//!     - Calls `GDI32!GetObjectW(hbitmap, 0x68, &dib)` and requires a 32-bpp
//!       `DIBSECTION` (`ret == 0x68`, `dib.dsBm.bmBitsPixel == 32`,
//!       `dib.dsBmih.biClrUsed == 0`), failing otherwise with `E_INVALIDARG`.
//!     - Computes destination dimensions with a 1-pixel border (`+2` on each
//!       axis): default `(|bmWidth| + 2, |bmHeight| + 2)`, or when
//!       `min_width != 0 && min_width > bmWidth`,
//!       `(min_width + 2, MulDiv(min_width, bmWidth, bmHeight) + 2)`.
//!     - Creates a 32-bpp `BI_RGB` `DIBSECTION` (`CreateCompatibleDC(0)` +
//!       `CreateDIBSection`), fills it with opaque BGRA from `color`
//!       (`COLORREF 0x00BBGGRR` -> `[B, G, R, 0xFF]`) via `StretchDIBits`
//!       (`SRCCOPY`), alpha-blends `hbitmap` centered at
//!       `((dst_w - bmWidth) / 2, (dst_h - bmHeight) / 2)` via `GdiAlphaBlend`
//!       (`AC_SRC_OVER`, `SourceConstantAlpha = 255`, `AC_SRC_ALPHA`), and
//!       submits the composed 32-bpp surface via ALPC `0x4000003a` with
//!       `flags = 0` — the identical endpoint as `DwmSetIconicThumbnail`.
//!   - Null `hbitmap` path (`0x1800138b1..0x1800138f3`): sends ALPC `0x40000056`
//!     (`[0x40000056, hwnd, color]`) whose out-of-process `dwm.exe` server
//!     handler is absent from the reference set; after validating `hwnd` and
//!     shell ownership, returns honest `E_NOTIMPL`.
//!
//! # Documented limits & audited exclusions
//! - `#160`: non-null 32-bpp `DIBSECTION` composition runs on live guest
//!   `SetShellWindow` + GDI + `DwmSetIconicThumbnail` / `PrintWindow`
//!   producers; null `hbitmap` (`ALPC 0x40000056`) returns `E_NOTIMPL`.
//! - Retired ICF-folded no-ops (`0xc610`: `#103`, `#105`, `#143`, `#156`) and
//!   failure-only stubs (`0xb040`: `#104`, `#108`; `0xc940`: `#109`, `#110`,
//!   `#112`) are excluded.
//! - Reused historic Vista/Win7 Wine slots (`#115`, `#118..#121`, `#125..#126`,
//!   `#129..#130`, `#133..#134`) conflict with modern Win11 public exports and
//!   lack historic reference binaries; Wine ABI slots are preserved unbound.
//! - Out-of-process DWM ALPC requests (`#107` `0x40000033`, `#135` `0x40000042`,
//!   `#138`/`#145`/`#148` `0x40000049`, `#140` `0x4000004a`, `#144` `0x4000007d`,
//!   `#150..#155` `0x40000063..0x40000068`, `#157` `NtDCompositionDuplicateSwapchainHandleToDwm`
//!   + `0x4000004c`, `#158` `0x4000004e`, `#159` `0x4000007f`, `#161` `0x40000055`)
//!   and kernel DWM ALPC relays (`#139`/`#141` `NtUserSetWindowCompositionTransition`
//!   `win32kfull.sys 0x229fd0`, `#142` `NtUserUpdateDefaultDesktopThumbnail`
//!   `win32kfull.sys 0x2a9410`, both relaying to `ReferenceDwmApiPort`) have no
//!   local guest consumer and remain unresolved.

use super::{
    composition_enabled, live_window, DwmSetIconicThumbnail, DWM_E_COMPOSITIONDISABLED, E_HANDLE,
};
use crate::kernel32::process::{GetCurrentProcessId, MulDiv};
use crate::misc::gdi32 as gdi;
use crate::teb;
use crate::types::{
    DWORD, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, FALSE, HRESULT, HWND,
};
use crate::user32::window::{GetShellWindow, GetWindowThreadProcessId};
use std::ptr::null_mut;

const DIBSECTION_SIZE: i32 = 0x68;
const BITMAPINFOHEADER_SIZE: u32 = 40;
const DIB_RGB_COLORS: u32 = 0;
const SRCCOPY: u32 = 0x00CC_0020;
const BLEND_AC_SRC_ALPHA_OPAQUE: u32 = 0x01FF_0000;
const MAX_SURFACE_DIM: i32 = 32_768;
const MAX_SURFACE_PIXELS: usize = 64 * 1024 * 1024;

unsafe fn is_shell_process() -> bool {
    let shell = GetShellWindow();
    if shell.is_null() {
        return false;
    }
    let mut shell_pid = 0u32;
    GetWindowThreadProcessId(shell, &mut shell_pid);
    shell_pid != 0 && shell_pid == GetCurrentProcessId()
}

fn compute_target_size(bm_width: i32, bm_height: i32, min_width: i32) -> Option<(i32, i32)> {
    let abs_w = bm_width.checked_abs()?;
    let abs_h = bm_height.checked_abs()?;
    if abs_w == 0 || abs_h == 0 {
        return None;
    }
    let (dst_w, dst_h) = if min_width != 0 && min_width > bm_width {
        let w = min_width.checked_add(2)?;
        let scaled = unsafe { MulDiv(min_width, bm_width, bm_height) };
        if scaled <= 0 {
            return None;
        }
        (w, scaled.checked_add(2)?)
    } else {
        (abs_w.checked_add(2)?, abs_h.checked_add(2)?)
    };
    if dst_w <= 0 || dst_h <= 0 || dst_w > MAX_SURFACE_DIM || dst_h > MAX_SURFACE_DIM {
        return None;
    }
    let pixels = (dst_w as usize).checked_mul(dst_h as usize)?;
    let byte_len = pixels.checked_mul(4)?;
    if pixels > MAX_SURFACE_PIXELS || byte_len > i32::MAX as usize {
        return None;
    }
    Some((dst_w, dst_h))
}

fn bmi_header(width: i32, height: i32) -> [u8; 40] {
    let mut header = [0u8; 40];
    header[0..4].copy_from_slice(&BITMAPINFOHEADER_SIZE.to_le_bytes());
    header[4..8].copy_from_slice(&width.to_le_bytes());
    header[8..12].copy_from_slice(&height.to_le_bytes());
    header[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    header[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
    header
}

unsafe fn set_shell_iconic_thumbnail(
    hwnd: HWND,
    hbitmap: usize,
    color: DWORD,
    min_width: i32,
) -> HRESULT {
    if hwnd.is_null() || !is_shell_process() {
        return E_INVALIDARG;
    }
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if hbitmap == 0 {
        if live_window(hwnd).is_none() {
            return E_HANDLE;
        }
        log::warn!(
            "dwmapi!#160: NULL-bitmap solid-color ALPC request (0x40000056) is not supported"
        );
        return E_NOTIMPL;
    }

    let mut dib = [0u8; DIBSECTION_SIZE as usize];
    if gdi::GetObjectW(hbitmap, DIBSECTION_SIZE, dib.as_mut_ptr()) != DIBSECTION_SIZE {
        return E_INVALIDARG;
    }
    let bm_width = i32::from_le_bytes([dib[0x04], dib[0x05], dib[0x06], dib[0x07]]);
    let bm_height = i32::from_le_bytes([dib[0x08], dib[0x09], dib[0x0a], dib[0x0b]]);
    let bm_bits_pixel = u16::from_le_bytes([dib[0x12], dib[0x13]]);
    let bi_clr_used = u32::from_le_bytes([dib[0x40], dib[0x41], dib[0x42], dib[0x43]]);
    if bm_bits_pixel != 32 || bi_clr_used != 0 {
        return E_INVALIDARG;
    }
    let Some((dst_w, dst_h)) = compute_target_size(bm_width, bm_height, min_width) else {
        return E_INVALIDARG;
    };
    let (Some(src_w), Some(src_h)) = (bm_width.checked_abs(), bm_height.checked_abs()) else {
        return E_INVALIDARG;
    };
    if live_window(hwnd).is_none() {
        return E_HANDLE;
    }

    let hdc_dst = gdi::CreateCompatibleDC(0);
    if hdc_dst == 0 {
        return E_OUTOFMEMORY;
    }
    let dst_bmi = bmi_header(dst_w, dst_h);
    let mut bits = null_mut();
    let composed = gdi::CreateDIBSection(
        hdc_dst,
        dst_bmi.as_ptr(),
        DIB_RGB_COLORS,
        &mut bits,
        null_mut(),
        0,
    );
    if composed == 0 {
        gdi::DeleteDC(hdc_dst);
        return E_OUTOFMEMORY;
    }
    let old_dst = gdi::SelectObject(hdc_dst, composed);
    if old_dst == 0 {
        gdi::DeleteObject(composed);
        gdi::DeleteDC(hdc_dst);
        return E_OUTOFMEMORY;
    }

    // Retail 0x180013637..0x1800136a2: expand 1x1 opaque BGRA from COLORREF across dst_w x dst_h.
    let fill_bmi = bmi_header(1, 1);
    let bg_pixel = [
        ((color >> 16) & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        (color & 0xff) as u8,
        0xff,
    ];
    let filled = gdi::StretchDIBits(
        hdc_dst,
        0,
        0,
        dst_w,
        dst_h,
        0,
        0,
        1,
        1,
        bg_pixel.as_ptr(),
        fill_bmi.as_ptr(),
        DIB_RGB_COLORS,
        SRCCOPY,
    );
    if filled == 0 {
        gdi::SelectObject(hdc_dst, old_dst);
        gdi::DeleteObject(composed);
        gdi::DeleteDC(hdc_dst);
        return E_FAIL;
    }

    let hdc_src = gdi::CreateCompatibleDC(hdc_dst);
    if hdc_src == 0 {
        gdi::SelectObject(hdc_dst, old_dst);
        gdi::DeleteObject(composed);
        gdi::DeleteDC(hdc_dst);
        return E_OUTOFMEMORY;
    }
    let old_src = gdi::SelectObject(hdc_src, hbitmap);
    if old_src == 0 {
        gdi::DeleteDC(hdc_src);
        gdi::SelectObject(hdc_dst, old_dst);
        gdi::DeleteObject(composed);
        gdi::DeleteDC(hdc_dst);
        return E_INVALIDARG;
    }

    let x_dest = (dst_w - src_w) / 2;
    let y_dest = (dst_h - src_h) / 2;
    let blended = gdi::GdiAlphaBlend(
        hdc_dst,
        x_dest,
        y_dest,
        src_w,
        src_h,
        hdc_src,
        0,
        0,
        src_w,
        src_h,
        BLEND_AC_SRC_ALPHA_OPAQUE,
    );
    gdi::SelectObject(hdc_src, old_src);
    gdi::DeleteDC(hdc_src);
    gdi::SelectObject(hdc_dst, old_dst);
    gdi::DeleteDC(hdc_dst);
    if blended == FALSE {
        gdi::DeleteObject(composed);
        return E_INVALIDARG;
    }

    let hr = DwmSetIconicThumbnail(hwnd, composed, 0);
    gdi::DeleteObject(composed);
    hr
}

/// Retail `#160` (`DwmpSetIconicThumbnail`, RVA `0x133d0`, ordinal-only).
pub(super) unsafe extern "win64" fn DwmpSetIconicThumbnail(
    hwnd: HWND,
    hbitmap: usize,
    color: DWORD,
    min_width: i32,
) -> HRESULT {
    let saved_err = teb::last_error();
    let hr = set_shell_iconic_thumbnail(hwnd, hbitmap, color, min_width);
    teb::set_last_error(saved_err);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dwmapi::{
        compose_client, thumbnail, DwmInvalidateIconicBitmaps, DwmRegisterThumbnail,
        DwmSetWindowAttribute, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
    };
    use crate::types::{BOOL, S_OK, TRUE};
    use crate::user32::{window, ws, RECT, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};

    #[repr(C, packed)]
    #[derive(Clone, Copy, Default)]
    struct ThumbProps {
        flags: u32,
        destination: RECT,
        source: RECT,
        opacity: u8,
        visible: BOOL,
        client_only: BOOL,
    }
    const _: () = assert!(std::mem::size_of::<ThumbProps>() == 45);

    struct TestWindow(HWND);

    impl TestWindow {
        fn new(rect: RECT) -> Self {
            let h = window::create_virtual_dialog_hwnd(
                "DwmMode73Test",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            assert_ne!(h, 0);
            let win = window::get(h).unwrap();
            {
                let mut data = win.data();
                data.style = ws::POPUP | ws::VISIBLE;
                data.visible = true;
                data.minimized = false;
                data.native = false;
                data.rect = rect;
                data.client = rect;
            }
            Self(h as HWND)
        }

        fn object(&self) -> std::sync::Arc<window::Window> {
            window::get(self.0 as usize).unwrap()
        }

        unsafe fn enable_iconic(&self) {
            let one = 1u32;
            for attr in [7u32, 10u32] {
                assert_eq!(
                    DwmSetWindowAttribute(self.0, attr, std::ptr::addr_of!(one).cast(), 4),
                    S_OK
                );
            }
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                window::DestroyWindow(self.0);
            }
        }
    }

    unsafe fn make_dib32(width: i32, height: i32, fill: u32) -> (usize, *mut u32) {
        let mut info = [0u32; 10];
        info[..4].copy_from_slice(&[40, width as u32, (-height) as u32, 0x0020_0001]);
        let mut bits = null_mut();
        let bitmap = gdi::CreateDIBSection(0, info.as_ptr().cast(), 0, &mut bits, null_mut(), 0);
        assert!(bitmap != 0 && !bits.is_null());
        for i in 0..(width * height) as usize {
            bits.cast::<u32>().add(i).write_unaligned(fill);
        }
        (bitmap, bits.cast())
    }

    unsafe fn make_dib24(width: i32, height: i32) -> usize {
        let mut info = [0u32; 10];
        info[..4].copy_from_slice(&[40, width as u32, (-height) as u32, 0x0018_0001]);
        let mut bits = null_mut();
        let bitmap = gdi::CreateDIBSection(0, info.as_ptr().cast(), 0, &mut bits, null_mut(), 0);
        assert!(bitmap != 0 && !bits.is_null());
        bitmap
    }

    #[test]
    fn ord160_resolves_ordinal_only_and_computes_retail_dimensions() {
        let api: unsafe extern "win64" fn(HWND, usize, DWORD, i32) -> HRESULT =
            DwmpSetIconicThumbnail;
        assert_eq!(crate::lookup_ordinal("dwmapi.dll", 160), Some(api as *const ()));
        assert_eq!(crate::lookup("dwmapi.dll", "DwmpSetIconicThumbnail"), None);
        assert_eq!(crate::lookup("dwmapi.dll", "#160"), None);

        assert_eq!(compute_target_size(4, 4, 0), Some((6, 6)));
        assert_eq!(compute_target_size(4, 4, -5), Some((6, 6)));
        assert_eq!(compute_target_size(4, 4, 4), Some((6, 6)));
        assert_eq!(compute_target_size(4, 4, 8), Some((10, 10)));
        assert_eq!(compute_target_size(4, 2, 6), Some((8, 14)));
        assert_eq!(compute_target_size(0, 4, 0), None);
        assert_eq!(compute_target_size(4, 0, 0), None);
        assert_eq!(compute_target_size(4, 4, i32::MAX), None);
        assert_eq!(compute_target_size(MAX_SURFACE_DIM, 4, 0), None);
    }

    #[test]
    fn ord160_enforces_shell_gate_dib_validation_and_composites_live_thumbnails() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dest = TestWindow::new(RECT::new(0, 0, 16, 16));
        let src = TestWindow::new(RECT::new(0, 0, 16, 16));
        let non_iconic = TestWindow::new(RECT::new(0, 0, 16, 16));
        let shell = TestWindow::new(RECT::new(0, 0, 16, 16));

        unsafe {
            assert!(window::GetShellWindow().is_null());
            src.enable_iconic();

            // 4x4 premultiplied BGRA source icon:
            // (0,0) = transparent, (1,0) = opaque BGR 0x00AA5511,
            // (2,0) = 50% alpha premultiplied BGRA [0x10, 0x20, 0x30, 0x80].
            let (icon_dib, icon_bits) = make_dib32(4, 4, 0x0000_0000);
            icon_bits.add(1).write_unaligned(0xFF11_55AA);
            icon_bits.add(2).write_unaligned(0x8030_2010);

            let dib24 = make_dib24(4, 4);
            let ddb = gdi::CreateCompatibleBitmap(0, 4, 4);
            assert_ne!(ddb, 0);

            let bg_color: DWORD = 0x0060_4020; // R=0x20, G=0x40, B=0x60
            let sentinel_err = 0x1357_9BDFu32;
            teb::set_last_error(sentinel_err);

            // Without a registered shell window, #160 rejects with E_INVALIDARG.
            assert_eq!(DwmpSetIconicThumbnail(src.0, icon_dib, bg_color, 0), E_INVALIDARG);
            assert_eq!(teb::last_error(), sentinel_err);

            // Register current process as shell window owner.
            assert_eq!(window::SetShellWindow(shell.0), TRUE);
            assert_eq!(window::GetShellWindow(), shell.0);

            // Negative argument & surface checks with shell ownership active.
            teb::set_last_error(sentinel_err);
            assert_eq!(DwmpSetIconicThumbnail(null_mut(), icon_dib, bg_color, 0), E_INVALIDARG);
            assert_eq!(DwmpSetIconicThumbnail(0xdead_beefusize as HWND, 0, bg_color, 0), E_HANDLE);
            assert_eq!(DwmpSetIconicThumbnail(src.0, 0, bg_color, 0), E_NOTIMPL);
            assert_eq!(DwmpSetIconicThumbnail(src.0, 0xdead_beef, bg_color, 0), E_INVALIDARG);
            assert_eq!(DwmpSetIconicThumbnail(src.0, ddb, bg_color, 0), E_INVALIDARG);
            assert_eq!(DwmpSetIconicThumbnail(src.0, dib24, bg_color, 0), E_INVALIDARG);
            assert_eq!(
                DwmpSetIconicThumbnail(non_iconic.0, icon_dib, bg_color, 0),
                E_INVALIDARG
            );
            assert_eq!(
                DwmpSetIconicThumbnail(0xdead_beefusize as HWND, icon_dib, bg_color, 0),
                E_HANDLE
            );

            // A source DIB already selected into another DC cannot be selected into hdc_src.
            let busy_dc = gdi::CreateCompatibleDC(0);
            let old_busy = gdi::SelectObject(busy_dc, icon_dib);
            assert_ne!(old_busy, 0);
            assert_eq!(DwmpSetIconicThumbnail(src.0, icon_dib, bg_color, 0), E_INVALIDARG);
            assert_eq!(gdi::SelectObject(busy_dc, old_busy), icon_dib);
            assert_ne!(gdi::DeleteDC(busy_dc), FALSE);
            assert_eq!(teb::last_error(), sentinel_err);

            // Register a live thumbnail from src onto dest at 6x6 (exact 1:1 for 4x4 + 1px border).
            let mut thumb = 0usize;
            assert_eq!(DwmRegisterThumbnail(dest.0, src.0, &mut thumb), S_OK);
            let props6 = ThumbProps {
                flags: 0x1d, // RECT_DESTINATION | OPACITY | VISIBLE | SOURCE_CLIENTAREA_ONLY
                destination: RECT::new(0, 0, 6, 6),
                source: RECT::default(),
                opacity: 255,
                visible: TRUE,
                client_only: TRUE,
            };
            assert_eq!(
                DwmUpdateThumbnailProperties(thumb, std::ptr::addr_of!(props6).cast()),
                S_OK
            );
            let mut kind = u32::MAX;
            assert_eq!(thumbnail::DwmpQueryThumbnailType(thumb, &mut kind), S_OK);
            assert_eq!(kind, 3); // TT_BITMAPPENDING

            // 10x10 (min_width=8) exceeds requested 6x6 max bounds -> E_INVALIDARG.
            assert_eq!(DwmpSetIconicThumbnail(src.0, icon_dib, bg_color, 8), E_INVALIDARG);
            assert_eq!(thumbnail::DwmpQueryThumbnailType(thumb, &mut kind), S_OK);
            assert_eq!(kind, 3);

            // min_width=0 composes 6x6 (4+2 x 4+2) with 1px border and alpha-blended icon at (1,1).
            assert_eq!(DwmpSetIconicThumbnail(src.0, icon_dib, bg_color, 0), S_OK);
            assert_eq!(teb::last_error(), sentinel_err);
            assert_eq!(thumbnail::DwmpQueryThumbnailType(thumb, &mut kind), S_OK);
            assert_eq!(kind, 4); // TT_BITMAP

            let dc = gdi::CreateCompatibleDC(0);
            let (backing, _) = make_dib32(16, 16, 0xFF00_0000);
            let old = gdi::SelectObject(dc, backing);
            assert!(compose_client(&dest.object(), dc));
            // Outer 1px border at (0,0), (5,0), (0,5), (5,5) == bg_color.
            assert_eq!(gdi::GetPixel(dc, 0, 0), bg_color);
            assert_eq!(gdi::GetPixel(dc, 5, 0), bg_color);
            assert_eq!(gdi::GetPixel(dc, 0, 5), bg_color);
            assert_eq!(gdi::GetPixel(dc, 5, 5), bg_color);
            // Inside icon at (1,1)=transparent -> bg, (2,1)=opaque -> fg, (3,1)=50% blend -> 0x404040.
            assert_eq!(gdi::GetPixel(dc, 1, 1), bg_color);
            assert_eq!(gdi::GetPixel(dc, 2, 1), 0x00AA_5511);
            assert_eq!(gdi::GetPixel(dc, 3, 1), 0x0040_4040);
            // Outside 6x6 thumbnail remains untouched black.
            assert_eq!(gdi::GetPixel(dc, 6, 0), 0);

            // Resize thumbnail target to 10x10, invalidate, and exercise min_width=8 scaling (10x10).
            let props10 = ThumbProps {
                destination: RECT::new(0, 0, 10, 10),
                ..props6
            };
            assert_eq!(
                DwmUpdateThumbnailProperties(thumb, std::ptr::addr_of!(props10).cast()),
                S_OK
            );
            assert_eq!(DwmInvalidateIconicBitmaps(src.0), S_OK);
            assert_eq!(thumbnail::DwmpQueryThumbnailType(thumb, &mut kind), S_OK);
            assert_eq!(kind, 3);

            assert_eq!(DwmpSetIconicThumbnail(src.0, icon_dib, bg_color, 8), S_OK);
            assert_eq!(teb::last_error(), sentinel_err);
            assert_eq!(thumbnail::DwmpQueryThumbnailType(thumb, &mut kind), S_OK);
            assert_eq!(kind, 4);

            assert!(compose_client(&dest.object(), dc));
            // 10x10 tile with 4x4 icon centered at (3,3).
            assert_eq!(gdi::GetPixel(dc, 0, 0), bg_color);
            assert_eq!(gdi::GetPixel(dc, 2, 2), bg_color);
            assert_eq!(gdi::GetPixel(dc, 7, 7), bg_color);
            assert_eq!(gdi::GetPixel(dc, 9, 9), bg_color);
            assert_eq!(gdi::GetPixel(dc, 3, 3), bg_color);
            assert_eq!(gdi::GetPixel(dc, 4, 3), 0x00AA_5511);
            assert_eq!(gdi::GetPixel(dc, 5, 3), 0x0040_4040);
            assert_eq!(gdi::GetPixel(dc, 10, 0), 0);

            assert_eq!(DwmUnregisterThumbnail(thumb), S_OK);
            gdi::SelectObject(dc, old);
            assert_ne!(gdi::DeleteObject(backing), FALSE);
            assert_ne!(gdi::DeleteDC(dc), FALSE);
            assert_ne!(gdi::DeleteObject(ddb), FALSE);
            assert_ne!(gdi::DeleteObject(dib24), FALSE);

            // Destroying the shell window revokes shell ownership.
            drop(shell);
            assert!(window::GetShellWindow().is_null());
            assert_eq!(DwmpSetIconicThumbnail(src.0, icon_dib, bg_color, 0), E_INVALIDARG);
            assert_ne!(gdi::DeleteObject(icon_dib), FALSE);
            assert_eq!(teb::last_error(), sentinel_err);
        }
    }
}
