//! Caption drawing adapted from Wine 12.0-rc2 dlls/user32/nonclient.c
//! and dlls/win32u/defwnd.c. Copyright 1993, 1994, 1996 Alexandre Julliard,
//! 1995 Alex Korobka and 2022 Jacek Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    DrawFrameControl, FillRect, GetMenuState, GetSysColor, GetSysColorBrush,
    GetSystemMenu, GetSystemMetrics, NonClientMetricsW, SystemParametersInfoW,
    SPI_GETNONCLIENTMETRICS,
};
use crate::kernel32::memory::read_guest_io_bytes;
use crate::misc::{dwmapi::caption_style, gdi32 as gdi, uxtheme::nonclient_flags};
use crate::types::{BOOL, FALSE, HWND, LPCSTR, LPCWSTR};
use crate::user32::{cursor, guest, window, ws, RECT};

const DC_ACTIVE: u32 = 1;
const DC_SMALLCAP: u32 = 2;
const DC_ICON: u32 = 4;
const DC_TEXT: u32 = 8;
const DC_INBUTTON: u32 = 0x10;
const DC_GRADIENT: u32 = 0x20;
const DC_BUTTONS: u32 = 0x1000;
const DC_CENTER: u32 = 0x4000;
const WS_EX_CONTEXTHELP: u32 = 0x400;

/// USER32's ANSI variants use the guest ACP. Keep the original byte
/// count separately for callbacks, even if decoding replaces bad bytes.
pub(super) fn ansi_units(bytes: &[u8]) -> Option<Vec<u16>> {
    use crate::kernel32::string::{decode_cp_to_utf16_strict, resolve_cp};
    decode_cp_to_utf16_strict(resolve_cp(0), bytes, false).ok()
}

/// Monochrome 55AA pattern shared by DrawCaption, DrawState and GrayString.
/// Mono DDB rows are WORD aligned. The brush owns a snapshot of the image.
pub(super) unsafe fn checker(dc: usize, rect: RECT, rop: u32) -> bool {
    let rows = [0x55u16, 0xaa, 0x55, 0xaa, 0x55, 0xaa, 0x55, 0xaa];
    let bitmap = gdi::CreateBitmap(8, 8, 1, 1, rows.as_ptr().cast());
    if bitmap == 0 {
        return false;
    }
    let brush = gdi::CreatePatternBrush(bitmap);
    gdi::DeleteObject(bitmap);
    if brush == 0 {
        return false;
    }
    let old = gdi::SelectObject(dc, brush);
    let ok =
        old != 0 && gdi::PatBlt(dc, rect.left, rect.top, rect.width(), rect.height(), rop) != FALSE;
    if old != 0 {
        gdi::SelectObject(dc, old);
    }
    gdi::DeleteObject(brush);
    ok
}

#[repr(C)]
struct Vertex {
    x: i32,
    y: i32,
    color: [u16; 4],
}

fn vertex(x: i32, y: i32, rgb: u32) -> Vertex {
    let [r, g, b, _] = rgb.to_le_bytes();
    Vertex {
        x,
        y,
        color: [(r as u16) << 8, (g as u16) << 8, (b as u16) << 8, 0xff00],
    }
}

pub(super) unsafe fn caption_icon(hwnd: HWND, ex: u32) -> usize {
    if !hwnd.is_null() {
        for kind in [0, 1] {
            let icon = window::default_get_icon(hwnd as usize, kind) as usize;
            if icon != 0 {
                return icon;
            }
        }
        for index in [-34, -14] {
            let icon = window::GetClassLongPtrW(hwnd, index);
            if icon != 0 {
                return icon;
            }
        }
    }
    if ex & ws::EX_DLGMODALFRAME == 0 {
        cursor::LoadIconW(std::ptr::null_mut(), 32517usize as LPCWSTR)
    } else {
        0
    }
}

unsafe fn caption_font(small: bool) -> usize {
    let size = std::mem::size_of::<NonClientMetricsW>() as u32;
    let mut ncm = NonClientMetricsW::windows_default(size, 0);
    if SystemParametersInfoW(
        SPI_GETNONCLIENTMETRICS,
        size,
        std::ptr::addr_of_mut!(ncm).cast(),
        0,
    ) == FALSE
    {
        return 0;
    }
    let font = if small {
        std::ptr::addr_of!(ncm.lf_sm_caption_font)
    } else {
        std::ptr::addr_of!(ncm.lf_caption_font)
    };
    gdi::CreateFontIndirectW(font.cast())
}

struct Caption {
    hwnd: HWND,
    style: u32,
    ex: u32,
    flags: u32,
    rtl: bool,
    mirror_help: bool,
    background_color: Option<u32>,
    text_color: Option<u32>,
    icon: usize,
    text: Vec<u16>,
}

impl Caption {
    unsafe fn background(&self, dc: usize, rect: RECT) -> bool {
        let (style, flags, rtl) = (self.style, self.flags, self.rtl);
        let active = flags & DC_ACTIVE != 0;
        if flags & DC_INBUTTON != 0 {
            if FillRect(dc, &rect, GetSysColorBrush(15)) == FALSE {
                return false;
            }
            if !active {
                return true;
            }
            gdi::SetTextColor(dc, 0);
            gdi::SetBkColor(dc, 0xffffff);
            return checker(dc, rect, 0x00fa0089);
        }
        // Explicit DWM caption colors replace both ends of a caption gradient.
        // DC_INBUTTON draws a button face independently of frame attributes.
        if let Some(color) = self.background_color {
            let brush = gdi::CreateSolidBrush(color);
            if brush == 0 {
                return false;
            }
            let ok = FillRect(dc, &rect, brush) != FALSE;
            gdi::DeleteObject(brush);
            return ok;
        }
        let start = if active { 2 } else { 3 };
        if flags & DC_GRADIENT == 0 {
            return FillRect(dc, &rect, GetSysColorBrush(start)) != FALSE;
        }
        // Keep a solid band behind the icon and behind the system buttons.
        let first = GetSysColor(start);
        let last = GetSysColor(if active { 27 } else { 28 });
        let mut buttons = GetSystemMetrics(4) - 1;
        let mut icon = 0;
        if style & ws::SYSMENU != 0 {
            icon = GetSystemMetrics(49).min(rect.width());
            if style & (ws::MINIMIZEBOX | ws::MAXIMIZEBOX) != 0 {
                buttons += 2 * (GetSystemMetrics(30) + 1);
            }
        }
        let x = |offset| {
            if rtl {
                rect.right - offset
            } else {
                rect.left + offset
            }
        };
        let vertices = [
            vertex(x(0), rect.top, first),
            vertex(x(icon), rect.bottom, first),
            vertex(x((rect.width() - buttons).max(icon)), rect.top, last),
            vertex(x(rect.width()), rect.bottom, last),
        ];
        let mesh = [0u32, 1, 1, 2, 2, 3];
        gdi::GdiGradientFill(dc, vertices.as_ptr().cast(), 4, mesh.as_ptr(), 3, 0) != FALSE
    }

    unsafe fn buttons(&self, dc: usize, rect: &mut RECT) -> bool {
        if self.flags & DC_BUTTONS == 0 || self.style & ws::SYSMENU == 0 {
            return true;
        }
        let small = self.flags & DC_SMALLCAP != 0 || self.ex & ws::EX_TOOLWINDOW != 0;
        let mut button = |index: usize, glyph: u32, disabled: bool| {
            let size = GetSystemMetrics(if small {
                51
            } else if glyph == 0 {
                4
            } else {
                30
            });
            if rect.width() <= 0 {
                return true;
            }
            let mut r = *rect;
            if self.rtl {
                r.right = (r.left + size).min(rect.right);
                rect.left = r.right;
                r.left += 2;
            } else {
                r.left = (r.right - size).max(rect.left);
                rect.right = r.left;
                r.right -= 2;
            }
            r.top += 2;
            r.bottom -= 2;
            if r.width() <= 0 || r.height() <= 0 {
                return true;
            }
            // TITLEBARINFOEX indexes remain stable when a minimize or
            // maximize button changes to the restore glyph.
            let state = glyph
                | if disabled {
                    0x100 // DFCS_INACTIVE
                } else if window::caption_button_pressed(self.hwnd as usize, index) {
                    0x200 // DFCS_PUSHED
                } else {
                    0
                };
            if super::api_hook::call_button(self.hwnd, dc, glyph, r, state) {
                return true;
            }
            if glyph == 4 && self.mirror_help {
                return gdi::draw_mirrored_caption_help_state(
                    dc, r.left, r.top, r.right, r.bottom, state,
                )
                .is_ok();
            }
            DrawFrameControl(dc, &mut r, 1, state) != FALSE
        };
        let menu = GetSystemMenu(self.hwnd, FALSE);
        let close_disabled = menu != 0 && GetMenuState(menu, 0xf060, 0) & 3 != 0;
        if !button(5, 0, close_disabled) {
            return false;
        }
        if small {
            return true;
        }
        if self.style & (ws::MINIMIZEBOX | ws::MAXIMIZEBOX) != 0 {
            button(
                3,
                if self.style & ws::MAXIMIZE != 0 { 3 } else { 2 },
                self.style & ws::MAXIMIZEBOX == 0,
            ) && button(
                2,
                if self.style & ws::MINIMIZE != 0 { 3 } else { 1 },
                self.style & ws::MINIMIZEBOX == 0,
            )
        } else {
            self.ex & WS_EX_CONTEXTHELP == 0 || button(4, 4, false)
        }
    }

    unsafe fn paint(&self, dc: usize, mut rect: RECT, font: usize) -> bool {
        let rtl = self.rtl;
        if gdi::IntersectClipRect(dc, rect.left, rect.top, rect.right, rect.bottom) == 0
            || !self.background(dc, rect)
            || !self.buttons(dc, &mut rect)
        {
            return false;
        }
        if self.icon != 0 && rect.width() > 0 {
            let (w, h) = (GetSystemMetrics(49), GetSystemMetrics(50));
            let x = if rtl {
                rect.right - w - 2
            } else {
                rect.left + 2
            };
            let y = rect.top + (rect.height() - h) / 2;
            if gdi::DrawIconEx(dc, x, y, self.icon, w, h, 0, 0, 3) == FALSE {
                return false;
            }
            if rtl {
                rect.right = x;
            } else {
                rect.left = x + w;
            }
        }
        if self.text.is_empty() || rect.width() <= 2 {
            return true;
        }
        let color = if self.flags & DC_INBUTTON != 0 {
            GetSysColor(18)
        } else {
            self.text_color
                .unwrap_or_else(|| GetSysColor(if self.flags & DC_ACTIVE != 0 { 9 } else { 19 }))
        };
        if gdi::SelectObject(dc, font) == 0 {
            return false;
        }
        gdi::SetTextColor(dc, color);
        gdi::SetBkMode(dc, 1);
        if rtl {
            rect.right -= 2;
        } else {
            rect.left += 2;
        }
        let align = if self.flags & DC_CENTER != 0 {
            1
        } else if rtl {
            2
        } else {
            0
        };
        // SINGLELINE | VCENTER | NOPREFIX | END_ELLIPSIS
        super::text::draw_caption_text(
            dc,
            self.text.as_ptr(),
            self.text.len() as i32,
            &mut rect,
            0x8824 | align,
        ) != 0
    }
}

unsafe fn draw(
    hwnd: HWND,
    dc: usize,
    bounds: *const RECT,
    font: usize,
    icon: usize,
    source: *const u8,
    ansi: bool,
    mut flags: u32,
) -> BOOL {
    let mut raw = [0u8; std::mem::size_of::<RECT>()];
    if flags & !0x503f != 0
        || gdi::GetCurrentObject(dc, 7) == 0
        || (!hwnd.is_null() && !window::exists(hwnd as usize))
        || !guest::valid(bounds as usize, raw.len(), false)
        || read_guest_io_bytes(bounds.cast(), &mut raw).is_err()
    {
        return FALSE;
    }
    let rect = raw.as_ptr().cast::<RECT>().read_unaligned();
    if rect.right <= rect.left
        || rect.bottom <= rect.top
        || [rect.left, rect.top, rect.right, rect.bottom]
            .into_iter()
            .any(|n| n.unsigned_abs() > 0x3fffffff)
    {
        return FALSE;
    }
    let (style, ex) = if hwnd.is_null() {
        (0, 0)
    } else {
        (
            window::GetWindowLongW(hwnd, -16) as u32,
            window::GetWindowLongW(hwnd, -20) as u32,
        )
    };
    let (rtl, background_color, text_color) = if hwnd.is_null() {
        (false, None, None)
    } else {
        caption_style(hwnd)
    };
    let options = nonclient_flags(hwnd);
    if options & 1 != 0 {
        flags &= !DC_TEXT;
    }
    if options & 2 != 0 || flags & DC_SMALLCAP != 0 {
        flags &= !DC_ICON;
    }
    let icon = if flags & DC_ICON == 0 {
        0
    } else if icon == 0 {
        caption_icon(hwnd, ex)
    } else {
        icon
    };
    if icon != 0 && cursor::icon_dimensions(icon).is_none() {
        return FALSE;
    }
    let text = if flags & DC_TEXT == 0 {
        Vec::new()
    } else if source.is_null() {
        window::internal_text(hwnd as usize).unwrap_or_default()
    } else {
        let units = if ansi {
            guest::ansi_bytes(source, 32768).and_then(|bytes| ansi_units(&bytes))
        } else {
            guest::wide_units(source.cast(), 32768)
        };
        let Some(text) = units else { return FALSE };
        text
    };
    if text.len() > i32::MAX as usize {
        return FALSE;
    }
    let caption = Caption {
        hwnd,
        style,
        ex,
        flags,
        rtl,
        mirror_help: rtl && options & 8 == 0,
        background_color,
        text_color,
        icon,
        text,
    };
    let owned = !caption.text.is_empty() && font == 0;
    let font = if owned {
        caption_font(flags & DC_SMALLCAP != 0)
    } else {
        font
    };
    if !caption.text.is_empty() && (font == 0 || gdi::GetObjectType(font) != 6) {
        return FALSE;
    }
    let saved = gdi::SaveDC(dc);
    let painted = saved != 0 && caption.paint(dc, rect, font);
    let restored = saved != 0 && gdi::RestoreDC(dc, saved) != FALSE;
    if owned {
        gdi::DeleteObject(font);
    }
    // DrawCaption documents a nonzero result on successful drawing.
    (painted && restored) as BOOL
}

pub unsafe extern "win64" fn DrawCaption(
    hwnd: HWND,
    dc: usize,
    rect: *const RECT,
    flags: u32,
) -> BOOL {
    draw(
        hwnd,
        dc,
        rect,
        0,
        0,
        std::ptr::null(),
        false,
        flags & 0x103f,
    )
}

pub unsafe extern "win64" fn DrawCaptionTempA(
    hwnd: HWND,
    dc: usize,
    rect: *const RECT,
    font: usize,
    icon: usize,
    text: LPCSTR,
    flags: u32,
) -> BOOL {
    draw(hwnd, dc, rect, font, icon, text, true, flags)
}

pub unsafe extern "win64" fn DrawCaptionTempW(
    hwnd: HWND,
    dc: usize,
    rect: *const RECT,
    font: usize,
    icon: usize,
    text: LPCWSTR,
    flags: u32,
) -> BOOL {
    draw(hwnd, dc, rect, font, icon, text.cast(), false, flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::{dwmapi::DwmSetWindowAttribute, uxtheme::SetWindowThemeAttribute};
    use crate::types::{S_OK, TRUE};

    const WS_EX_LAYOUTRTL: u32 = 0x400000;

    #[test]
    fn caption_language_registration_changes_visual_order() {
        use crate::misc::win32u::NtUserRegisterLPK;
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let dc = gdi::CreateCompatibleDC(0);
            let bitmap = gdi::CreateCompatibleBitmap(dc, 160, 32);
            let old = gdi::SelectObject(dc, bitmap);
            let bounds = RECT::new(0, 0, 160, 32);
            let text = crate::strings::to_wide_z("\u{202e}WiZ\u{202c}");
            let paint = |flags| {
                assert_eq!(NtUserRegisterLPK(flags), TRUE);
                assert_eq!(DrawCaptionTempW(std::ptr::null_mut(), dc, &bounds, 0, 0, text.as_ptr(), DC_TEXT), TRUE);
                (0..32).flat_map(|y| (0..160).map(move |x| gdi::GetPixel(dc, x, y))).collect::<Vec<_>>()
            };
            let raw = paint(0);
            let shaped = paint(1);
            let other = paint(0x8000_0008);
            let high = paint(0xffff_fff0);
            NtUserRegisterLPK(0);
            gdi::SelectObject(dc, old);
            gdi::DeleteObject(bitmap);
            gdi::DeleteDC(dc);
            assert!(raw != shaped);
            assert!(other == shaped && high == raw);
        }
    }

    #[test]
    fn caption_flags_and_explicit_text_are_isolated_from_caller_dc() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let caption: unsafe extern "win64" fn(HWND, usize, *const RECT, u32) -> BOOL = DrawCaption;
        let temp: unsafe extern "win64" fn(
            HWND,
            usize,
            *const RECT,
            usize,
            usize,
            LPCWSTR,
            u32,
        ) -> BOOL = DrawCaptionTempW;
        for (name, ptr) in [
            ("DrawCaption", caption as *const ()),
            ("DrawCaptionTempA", DrawCaptionTempA as *const ()),
            ("DrawCaptionTempW", temp as *const ()),
        ] {
            assert_eq!(crate::lookup("user32.dll", name), Some(ptr));
        }
        unsafe {
            let hwnd = window::create_virtual_dialog_hwnd(
                "CaptionTest",
                "Window text",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let dc = gdi::CreateCompatibleDC(0);
            let bitmap = gdi::CreateCompatibleBitmap(dc, 160, 32);
            assert_ne!(gdi::SelectObject(dc, bitmap), 0);
            gdi::SetTextColor(dc, 0x102030);
            gdi::SetBkColor(dc, 0x334455);
            let snapshot = || {
                (
                    gdi::GetTextColor(dc),
                    gdi::GetBkColor(dc),
                    gdi::GetBkMode(dc),
                    [2, 6, 7].map(|kind| gdi::GetCurrentObject(dc, kind)),
                )
            };
            let initial = snapshot();
            let mut bytes = [0xccu8; 18];
            let rect = bytes.as_mut_ptr().add(1).cast::<RECT>();
            rect.write_unaligned(RECT::new(2, 2, 158, 30));
            assert_eq!(caption(hwnd, 0, rect, DC_ACTIVE), FALSE);
            assert_eq!(caption(hwnd, dc, std::ptr::null(), 0), FALSE);
            assert_eq!(caption(hwnd, dc, rect, DC_GRADIENT | DC_ACTIVE), TRUE);
            assert_eq!(gdi::GetPixel(dc, 2, 6), GetSysColor(2));
            assert_eq!(gdi::GetPixel(dc, 157, 6), GetSysColor(27));
            assert_ne!(gdi::GetPixel(dc, 70, 6), GetSysColor(2));
            assert_eq!(gdi::GetPixel(dc, 1, 6), 0);
            assert_eq!(caption(hwnd, dc, rect, DC_INBUTTON | DC_ACTIVE), TRUE);
            let mut pixels = [gdi::GetPixel(dc, 2, 2), gdi::GetPixel(dc, 3, 2)];
            pixels.sort();
            assert_eq!(pixels, [GetSysColor(15), 0xffffff]);
            assert_eq!(caption(hwnd, dc, rect, DC_TEXT), TRUE);
            let mut text_bytes = [0u8; 5];
            text_bytes[1] = b'X';
            let text = text_bytes.as_ptr().add(1).cast();
            assert_eq!(temp(hwnd, dc, rect, bitmap, 0, text, DC_TEXT), FALSE);
            assert_eq!(temp(hwnd, dc, rect, 0, 0, text, DC_TEXT), TRUE);
            let wide = (2..30)
                .flat_map(|y| (2..158).map(move |x| gdi::GetPixel(dc, x, y)))
                .collect::<Vec<_>>();
            assert!(wide.iter().any(|p| *p != GetSysColor(3)));
            assert_eq!(
                DrawCaptionTempA(hwnd, dc, rect, 0, 0, b"X\0".as_ptr(), DC_TEXT),
                TRUE
            );
            let ansi = (2..30)
                .flat_map(|y| (2..158).map(move |x| gdi::GetPixel(dc, x, y)))
                .collect::<Vec<_>>();
            assert_eq!(wide, ansi);
            let and = [0u8; 4];
            let xor = [0xff00_00ffu32; 4];
            let icon = cursor::CreateIcon(
                std::ptr::null_mut(),
                2,
                2,
                1,
                32,
                and.as_ptr(),
                xor.as_ptr().cast(),
            );
            assert_ne!(icon, 0);
            assert_eq!(
                temp(hwnd, dc, rect, 0, icon, std::ptr::null(), DC_ICON),
                TRUE
            );
            assert_eq!(gdi::GetPixel(dc, 9, 16), 0xff0000);
            let opts = [3u32, 3];
            assert_eq!(
                SetWindowThemeAttribute(hwnd, 1, opts.as_ptr().cast(), 8),
                S_OK
            );
            assert_eq!(temp(hwnd, dc, rect, 0, icon, text, DC_ICON | DC_TEXT), TRUE);
            assert!((2..30).all(|y| (2..158).all(|x| gdi::GetPixel(dc, x, y) == GetSysColor(3))));
            assert_eq!(cursor::DestroyIcon(icon), TRUE);
            window::SetWindowLongW(hwnd, -16, (ws::CAPTION | ws::SYSMENU) as i32);
            window::SetWindowLongW(hwnd, -20, (WS_EX_CONTEXTHELP | WS_EX_LAYOUTRTL) as i32);
            let help = || {
                assert_eq!(caption(hwnd, dc, rect, DC_BUTTONS), TRUE);
                let x = 2 + GetSystemMetrics(4);
                let size = GetSystemMetrics(30);
                (2..30)
                    .flat_map(|y| (x..x + size).map(move |x| gdi::GetPixel(dc, x, y)))
                    .collect::<Vec<_>>()
            };
            let mirrored = help();
            let flags = [8u32, 8];
            assert_eq!(
                SetWindowThemeAttribute(hwnd, 1, flags.as_ptr().cast(), 8),
                S_OK
            );
            assert!(mirrored != help());
            let override_color = 0x012345u32;
            assert_eq!(
                DwmSetWindowAttribute(hwnd, 35, std::ptr::addr_of!(override_color).cast(), 4),
                S_OK
            );
            assert_eq!(caption(hwnd, dc, rect, DC_GRADIENT | DC_ACTIVE), TRUE);
            assert!([2, 70, 157]
                .into_iter()
                .all(|x| gdi::GetPixel(dc, x, 6) == override_color));
            assert_eq!(caption(hwnd, dc, rect, DC_INBUTTON | DC_ACTIVE), TRUE);
            let mut checked = [gdi::GetPixel(dc, 2, 2), gdi::GetPixel(dc, 3, 2)];
            checked.sort();
            assert_eq!(checked, pixels);
            assert_eq!(caption(hwnd, dc, rect, DC_INBUTTON), TRUE);
            assert_eq!(gdi::GetPixel(dc, 2, 2), GetSysColor(15));
            assert_eq!(snapshot(), initial);
            assert_eq!((bytes[0], bytes[17]), (0xcc, 0xcc));
            assert_eq!(gdi::DeleteDC(dc), TRUE);
            assert_eq!(gdi::DeleteObject(bitmap), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }
}
