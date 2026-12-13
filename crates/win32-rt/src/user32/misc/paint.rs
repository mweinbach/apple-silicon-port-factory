//! System colors and rectangle drawing adapted from Wine 12.0-rc2
//! dlls/win32u/sysparams.c and dlls/user32/uitools.c, LGPL-2.1-or-later.
//! Copyright 1994 Alexandre Julliard, 1997 Dimitrie O. Paun and Bertho A.
//! Stultiens, 2019 Zhiyi Zhang and 2021 Jacek Caban for CodeWeavers.

use crate::misc::gdi32;
use crate::types::*;
use crate::user32::{e, guest, message, set_error, window, RECT};
use std::sync::{Mutex, OnceLock};

const PATCOPY: u32 = 0x00f0_0021;
const DSTINVERT: u32 = 0x0055_0009;
const COLOR_DEFAULTS: [u32; 31] = [
    // COLORREF values, least significant byte is red.
    0x00c8d0d4, // COLOR_SCROLLBAR
    0x00a56e3a, // COLOR_BACKGROUND
    0x006a240a, // COLOR_ACTIVECAPTION
    0x00808080, // COLOR_INACTIVECAPTION
    0x00c8d0d4, // COLOR_MENU
    0x00ffffff, // COLOR_WINDOW
    0x00000000, // COLOR_WINDOWFRAME
    0x00000000, // COLOR_MENUTEXT
    0x00000000, // COLOR_WINDOWTEXT
    0x00ffffff, // COLOR_CAPTIONTEXT
    0x00c8d0d4, // COLOR_ACTIVEBORDER
    0x00c8d0d4, // COLOR_INACTIVEBORDER
    0x00808080, // COLOR_APPWORKSPACE
    0x006a240a, // COLOR_HIGHLIGHT
    0x00ffffff, // COLOR_HIGHLIGHTTEXT
    0x00c8d0d4, // COLOR_BTNFACE
    0x00808080, // COLOR_BTNSHADOW
    0x00808080, // COLOR_GRAYTEXT
    0x00000000, // COLOR_BTNTEXT
    0x00c8d0d4, // COLOR_INACTIVECAPTIONTEXT
    0x00ffffff, // COLOR_BTNHIGHLIGHT
    0x00404040, // COLOR_3DDKSHADOW
    0x00c8d0d4, // COLOR_3DLIGHT
    0x00000000, // COLOR_INFOTEXT
    0x00e1ffff, // COLOR_INFOBK
    0x00b5b5b5, // COLOR_ALTERNATEBTNFACE
    0x00c80000, // COLOR_HOTLIGHT
    0x00f0caa6, // COLOR_GRADIENTACTIVECAPTION
    0x00c0c0c0, // COLOR_GRADIENTINACTIVECAPTION
    0x006a240a, // COLOR_MENUHILIGHT
    0x00c8d0d4, // COLOR_MENUBAR
];

#[derive(Clone, Copy)]
struct SystemColor {
    value: u32,
    brush: usize,
    pen: usize,
    borrowed_brush: bool,
}

struct SavedTempColors {
    token: usize,
    count: usize,
    entries: [SystemColor; 31],
}

struct SystemColorState {
    entries: [SystemColor; 31],
    saved: Option<SavedTempColors>,
    next_token: u32,
}

fn system_colors() -> &'static Mutex<SystemColorState> {
    static COLORS: OnceLock<Mutex<SystemColorState>> = OnceLock::new();
    COLORS.get_or_init(|| {
        Mutex::new(SystemColorState {
            entries: COLOR_DEFAULTS.map(|value| SystemColor {
                value,
                brush: 0,
                pen: 0,
                borrowed_brush: false,
            }),
            saved: None,
            next_token: 1,
        })
    })
}

pub unsafe extern "win64" fn GetSysColor(index: i32) -> u32 {
    system_colors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .get(index as usize)
        .map_or(0, |c| c.value)
}

unsafe fn system_object(index: i32, pen: bool) -> usize {
    let mut colors = system_colors().lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = colors.entries.get_mut(index as usize) else {
        return 0;
    };
    let current = if pen { slot.pen } else { slot.brush };
    if current != 0 {
        return current;
    }
    let created = if pen {
        gdi32::CreatePen(0, 1, slot.value)
    } else {
        gdi32::CreateSolidBrush(slot.value)
    };
    if created != 0 {
        gdi32::set_system_object(created, true);
        if pen {
            slot.pen = created;
        } else {
            slot.brush = created;
            slot.borrowed_brush = false;
        }
    }
    created
}

pub unsafe extern "win64" fn GetSysColorBrush(index: i32) -> usize {
    system_object(index, false)
}

pub(crate) unsafe fn sys_color_pen(index: i32) -> usize {
    system_object(index, true)
}

pub unsafe extern "win64" fn SetSysColors(
    count: i32,
    indices: *const i32,
    values: *const u32,
) -> BOOL {
    if indices as usize <= 0xffff || count < 0 || (count > 0 && values as usize <= 0xffff) {
        return FALSE;
    }
    // Build the update before mutating the cache. Repeated indices take the
    // last value and out-of-range indices are ignored.
    let mut changes = [None; 31];
    for i in 0..count as usize {
        if let Some(entry) = changes.get_mut(indices.add(i).read_unaligned() as usize) {
            *entry = Some(values.add(i).read_unaligned() & 0x00ff_ffff);
        }
    }
    {
        let mut colors = system_colors().lock().unwrap_or_else(|e| e.into_inner());
        for (entry, update) in colors.entries.iter_mut().zip(changes) {
            let Some(value) = update else { continue };
            if entry.value == value {
                continue;
            }
            if entry.brush != 0 {
                let h = std::mem::take(&mut entry.brush);
                if !std::mem::take(&mut entry.borrowed_brush) {
                    gdi32::set_system_object(h, false);
                    gdi32::DeleteObject(h);
                }
            }
            if entry.pen != 0 {
                let h = std::mem::take(&mut entry.pen);
                gdi32::set_system_object(h, false);
                gdi32::DeleteObject(h);
            }
            entry.value = value;
        }
    }
    // WM_SYSCOLORCHANGE may reenter any of the functions above.
    message::send_message_timeout(0xffff, 0x0015, 0, 0, 2000);
    for hwnd in window::top_level_windows() {
        window::InvalidateRect(hwnd as HWND, std::ptr::null(), TRUE);
        for child in super::descendant_windows(hwnd) {
            window::InvalidateRect(child as HWND, std::ptr::null(), TRUE);
        }
    }
    TRUE
}

// Process-local temporary color/brush save and restore (desk.cpl preview).
// Caller-supplied brushes are borrowed for the duration of the override and
// never deleted on restore or subsequent SetSysColors calls.
pub(super) unsafe fn set_sys_colors_temp(
    colors: *const u32,
    brushes: *const usize,
    n: usize,
) -> usize {
    if colors.is_null() {
        if !brushes.is_null() || n == 0 {
            return 0;
        }
        let to_delete = {
            let mut state = system_colors().lock().unwrap_or_else(|e| e.into_inner());
            match &state.saved {
                Some(saved) if saved.token == n => {}
                _ => return 0,
            }
            let saved = state.saved.take().unwrap();
            let mut cleanup = Vec::new();
            for i in 0..saved.count {
                let cur = state.entries[i];
                let orig = saved.entries[i];
                if cur.brush != 0 && !cur.borrowed_brush && cur.brush != orig.brush {
                    cleanup.push(cur.brush);
                }
                if cur.pen != 0 && cur.pen != orig.pen {
                    cleanup.push(cur.pen);
                }
                state.entries[i] = orig;
            }
            cleanup
        };
        for h in to_delete {
            gdi32::set_system_object(h, false);
            gdi32::DeleteObject(h);
        }
        return 1;
    }
    if brushes.is_null() || n == 0 || n > COLOR_DEFAULTS.len() {
        return 0;
    }
    let color_bytes = n * std::mem::size_of::<u32>();
    let brush_bytes = n * std::mem::size_of::<usize>();
    if !guest::valid(colors as usize, color_bytes, false)
        || !guest::valid(brushes as usize, brush_bytes, false)
    {
        set_error(e::NOACCESS);
        return 0;
    }
    let mut new_colors = [0u32; 31];
    let mut new_brushes = [0usize; 31];
    for i in 0..n {
        new_colors[i] = colors.add(i).read_unaligned() & 0x00ff_ffff;
        let h = brushes.add(i).read_unaligned();
        if h != 0 && gdi32::GetObjectType(h) != 2 {
            return 0;
        }
        new_brushes[i] = h;
    }
    let mut state = system_colors().lock().unwrap_or_else(|e| e.into_inner());
    if state.saved.is_some() {
        return 0;
    }
    let token = state.next_token as usize;
    state.next_token = state.next_token.wrapping_add(1).max(1);
    let saved_entries = state.entries;
    for i in 0..n {
        state.entries[i] = SystemColor {
            value: new_colors[i],
            brush: new_brushes[i],
            pen: 0,
            borrowed_brush: new_brushes[i] != 0,
        };
    }
    state.saved = Some(SavedTempColors {
        token,
        count: n,
        entries: saved_entries,
    });
    token
}

unsafe fn paint_rect(dc: usize, rect: *const RECT, brush: usize, frame: bool) -> BOOL {
    if rect.is_null() {
        return FALSE;
    }
    let r = rect.read_unaligned();
    if frame && (r.left >= r.right || r.top >= r.bottom) {
        return FALSE;
    }
    let h = if (1..=31).contains(&brush) {
        GetSysColorBrush(brush as i32 - 1)
    } else {
        brush
    };
    // A font, bitmap or pen is selectable too. Do not disturb its DC slot.
    if gdi32::GetObjectType(h) != 2 {
        return FALSE;
    }
    let old = gdi32::SelectObject(dc, h);
    if old == 0 {
        return FALSE;
    }
    let w = r.right.saturating_sub(r.left);
    let height = r.bottom.saturating_sub(r.top);
    let result = if frame {
        gdi32::PatBlt(dc, r.left, r.top, w, 1, PATCOPY)
            & gdi32::PatBlt(dc, r.left, r.bottom - 1, w, 1, PATCOPY)
            & gdi32::PatBlt(dc, r.left, r.top, 1, height, PATCOPY)
            & gdi32::PatBlt(dc, r.right - 1, r.top, 1, height, PATCOPY)
    } else {
        gdi32::PatBlt(dc, r.left, r.top, w, height, PATCOPY)
    };
    gdi32::SelectObject(dc, old);
    result
}

pub unsafe extern "win64" fn FillRect(dc: usize, rect: *const RECT, brush: usize) -> i32 {
    paint_rect(dc, rect, brush, false)
}

pub unsafe extern "win64" fn FrameRect(dc: usize, rect: *const RECT, brush: usize) -> i32 {
    paint_rect(dc, rect, brush, true)
}

pub unsafe extern "win64" fn InvertRect(dc: usize, rect: *const RECT) -> BOOL {
    if rect.is_null() {
        return FALSE;
    }
    let r = rect.read_unaligned();
    gdi32::PatBlt(
        dc,
        r.left,
        r.top,
        r.right.saturating_sub(r.left),
        r.bottom.saturating_sub(r.top),
        DSTINVERT,
    )
}

pub unsafe extern "win64" fn DrawFocusRect(dc: usize, rect: *const RECT) -> BOOL {
    if rect.is_null() {
        return FALSE;
    }
    let r = rect.read_unaligned();
    if r.left >= r.right || r.top >= r.bottom {
        return FALSE;
    }
    let mut clip = gdi32::GdiRect::default();
    if gdi32::GetClipBox(dc, &mut clip) == 0 {
        return FALSE;
    }
    // Bound iteration by the physical bitmap even for a huge guest clip region.
    let mut bitmap = [0u8; 32];
    let handle = gdi32::GetCurrentObject(dc, 7);
    if gdi32::GetObjectW(handle, 32, bitmap.as_mut_ptr()) < 12 {
        return FALSE;
    }
    let width = i32::from_le_bytes(bitmap[4..8].try_into().unwrap());
    let height = i32::from_le_bytes(bitmap[8..12].try_into().unwrap()).saturating_abs();
    let left = r.left.max(clip.left).max(0);
    let top = r.top.max(clip.top).max(0);
    let right = r.right.min(clip.right).min(width);
    let bottom = r.bottom.min(clip.bottom).min(height);
    // PS_ALTERNATE with R2_NOT, transparent gaps and no duplicate corners.
    let invert = |x: i32, y: i32| {
        if (x ^ y ^ r.left ^ r.top) & 1 == 0 {
            gdi32::PatBlt(dc, x, y, 1, 1, DSTINVERT);
        }
    };
    for x in left..right {
        if r.top >= top && r.top < bottom {
            invert(x, r.top);
        }
        if r.bottom - 1 != r.top && r.bottom - 1 >= top && r.bottom <= bottom {
            invert(x, r.bottom - 1);
        }
    }
    for y in top.max(r.top + 1)..bottom.min(r.bottom - 1) {
        if r.left >= left && r.left < right {
            invert(r.left, y);
        }
        if r.right - 1 != r.left && r.right - 1 >= left && r.right <= right {
            invert(r.right - 1, y);
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unaligned_rectangles_paint_real_pixels_restore_the_brush_and_xor_twice() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let bitmap = gdi32::CreateCompatibleBitmap(dc, 8, 8);
            let old_bitmap = gdi32::SelectObject(dc, bitmap);
            let old_brush = gdi32::GetCurrentObject(dc, 2);
            let frame = gdi32::CreateSolidBrush(0x00332211);
            let mut bytes = [0u8; 17];
            let rect = bytes.as_mut_ptr().add(1).cast::<RECT>();
            rect.write_unaligned(RECT::new(1, 1, 7, 7));
            assert_eq!(FillRect(dc, rect, 6), 1); // COLOR_WINDOW + 1
            assert_eq!(gdi32::GetPixel(dc, 2, 2), 0x00ffffff);
            assert_eq!(FrameRect(dc, rect, frame), 1);
            assert_eq!(gdi32::GetPixel(dc, 1, 1), 0x00332211);
            assert_eq!(gdi32::GetPixel(dc, 6, 6), 0x00332211);
            assert_eq!(gdi32::GetPixel(dc, 7, 7), 0);
            assert_eq!(gdi32::GetPixel(dc, 2, 2), 0x00ffffff);
            assert_eq!(DrawFocusRect(dc, rect), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 1, 1), 0x00ccddee);
            assert_eq!(gdi32::GetPixel(dc, 2, 1), 0x00332211);
            assert_eq!(DrawFocusRect(dc, rect), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 1, 1), 0x00332211);
            assert_eq!(InvertRect(dc, rect), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 2, 2), 0);
            assert_eq!(gdi32::GetCurrentObject(dc, 2), old_brush);
            assert_eq!(FillRect(dc, rect, bitmap), 0);
            assert_eq!(FrameRect(dc, &RECT::default(), frame), 0);
            assert_eq!(InvertRect(0, rect), FALSE);
            gdi32::SelectObject(dc, old_bitmap);
            gdi32::DeleteObject(bitmap);
            gdi32::DeleteObject(frame);
            gdi32::DeleteDC(dc);
        }
    }

    #[test]
    fn system_colors_protect_cached_objects_and_apply_unaligned_updates() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(GetSysColorBrush(-1), 0);
            assert_eq!(sys_color_pen(31), 0);
            let old_color = GetSysColor(15);
            let old = GetSysColorBrush(15);
            let pen = sys_color_pen(15);
            assert_eq!(gdi32::DeleteObject(old), TRUE);
            assert_eq!(gdi32::GetObjectType(old), 2);
            assert_eq!(gdi32::GetObjectType(pen), 1);
            assert_eq!(GetSysColorBrush(15), old);
            let mut ids = [0u8; 13];
            let mut colors = [0u8; 13];
            let indices = ids.as_mut_ptr().add(1).cast::<i32>();
            let values = colors.as_mut_ptr().add(1).cast::<u32>();
            for (n, index) in [15, -2, 15].into_iter().enumerate() {
                indices.add(n).write_unaligned(index);
                values.add(n).write_unaligned(0x00123450 + n as u32);
            }
            assert_eq!(SetSysColors(3, indices, values), TRUE);
            assert_eq!(GetSysColor(15), 0x00123452);
            assert_ne!(GetSysColorBrush(15), old);
            assert_ne!(sys_color_pen(15), pen);
            assert_eq!(SetSysColors(1, &15, &old_color), TRUE);
            assert_eq!(GetSysColor(15), old_color);
            assert_eq!(SetSysColors(1, 1usize as *const i32, values), FALSE);
        }
    }
}
