//! Pixel-based path compaction and dialog controls. Adapted from Wine
//! 12.0-rc2 dlls/shlwapi/path.c, Copyright 1999–2000 Juergen Schmied,
//! 2001–2002 Jon Griffiths. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::gdi32::{GetTextExtentPointW, SelectObject, SIZE};
use crate::misc::shell32::PathFindFileNameW;
use crate::strings::{read_ansi_bytes_z, read_wide_units_z};
use crate::types::*;
use crate::user32::dialog::GetDlgItem;
use crate::user32::message::SendMessageW;
use crate::user32::window::{GetClientRect, GetDC, ReleaseDC, SetWindowTextW};
use crate::user32::RECT;
use std::ptr::null_mut;

const MAX_PATH: usize = 260;
const ELLIPSIS: [u16; 3] = [46; 3];

unsafe fn width(dc: usize, text: &[u16]) -> Option<u32> {
    if text.is_empty() {
        return Some(0);
    }
    let mut size = SIZE { cx: 0, cy: 0 };
    if GetTextExtentPointW(dc, text.as_ptr(), text.len() as i32, &mut size) == FALSE {
        return None;
    }
    Some(size.cx.max(0) as u32)
}

unsafe fn measured_compaction(
    dc: usize,
    mut text: Vec<u16>,
    pixels: u32,
) -> Option<(Vec<u16>, BOOL)> {
    if width(dc, &text)? <= pixels {
        return Some((text, TRUE));
    }
    text.push(0);
    let file = PathFindFileNameW(text.as_ptr()).offset_from(text.as_ptr()) as usize;
    text.pop();
    let start = file.saturating_sub(1);
    let dots = width(dc, &ELLIPSIS)?;
    if start != 0 {
        let suffix = &text[start..];
        let suffix_width = width(dc, suffix)?;
        if width(dc, &text[..start])?.saturating_add(suffix_width) <= pixels {
            return Some((text, TRUE));
        }
        let fixed = suffix_width.saturating_add(dots);
        let mut keep = start.saturating_sub(3);
        while keep != 0 {
            if !(0xd800..=0xdbff).contains(&text[keep - 1])
                && width(dc, &text[..keep])?.saturating_add(fixed) <= pixels
            {
                break;
            }
            keep -= 1;
        }
        let mut result = text[..keep].to_vec();
        result.extend(ELLIPSIS);
        result.extend_from_slice(suffix);
        if result.len() >= MAX_PATH {
            return None;
        }
        return Some((result, (keep != 0) as BOOL));
    }

    // Without a directory, keep a prefix of the file name and end in "...".
    let mut keep = text.len().min(MAX_PATH - 3).saturating_sub(1);
    while keep != 0 {
        if !(0xd800..=0xdbff).contains(&text[keep - 1])
            && width(dc, &text[..keep])?.saturating_add(dots) <= pixels
        {
            text.truncate(keep);
            text.extend(ELLIPSIS);
            return Some((text, TRUE));
        }
        keep -= 1;
    }
    let period = dots / 3;
    let mut n = 0;
    while n < 3 && (n + 1) as u32 * period < pixels {
        n += 1;
    }
    Some((ELLIPSIS[..n].to_vec(), FALSE))
}

unsafe fn compact(dc: usize, text: Vec<u16>, pixels: u32) -> Option<(Vec<u16>, BOOL)> {
    if text.len() >= MAX_PATH {
        return None;
    }
    if dc != 0 {
        return measured_compaction(dc, text, pixels);
    }
    let screen = GetDC(null_mut());
    if screen == 0 {
        return None;
    }
    let result = measured_compaction(screen, text, pixels);
    ReleaseDC(null_mut(), screen);
    result
}

pub unsafe extern "win64" fn PathCompactPathW(dc: usize, path: LPWSTR, pixels: u32) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let Some((result, fits)) = compact(dc, read_wide_units_z(path, MAX_PATH), pixels) else {
        return FALSE;
    };
    path.cast::<u8>()
        .copy_from_nonoverlapping(result.as_ptr().cast(), result.len() * 2);
    path.add(result.len()).write_unaligned(0);
    fits
}

pub unsafe extern "win64" fn PathCompactPathA(dc: usize, path: LPSTR, pixels: u32) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let bytes = read_ansi_bytes_z(path, MAX_PATH);
    if bytes.len() >= MAX_PATH {
        return FALSE;
    }
    let Ok(input) = mb_to_wide(0, 0, &bytes) else {
        return FALSE;
    };
    let Some((result, fits)) = compact(dc, input, pixels) else {
        return FALSE;
    };
    let Ok((bytes, _)) = wide_to_mb(0, 0, &result, None) else {
        return FALSE;
    };
    if bytes.len() >= MAX_PATH {
        return FALSE;
    }
    path.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
    path.add(bytes.len()).write(0);
    fits
}

pub unsafe extern "win64" fn PathSetDlgItemPathW(dialog: HWND, id: i32, path: LPCWSTR) {
    const WM_GETFONT: u32 = 0x31;
    let control = GetDlgItem(dialog, id);
    if control.is_null() {
        return;
    }
    let mut text = read_wide_units_z(path, MAX_PATH);
    text.resize(MAX_PATH + 1, 0);
    let mut rect = RECT::default();
    if GetClientRect(control, &mut rect) != FALSE {
        let dc = GetDC(dialog);
        if dc != 0 {
            let font = SendMessageW(control, WM_GETFONT, 0, 0) as usize;
            let old = if font == 0 { 0 } else { SelectObject(dc, font) };
            if old != 0 {
                PathCompactPathW(dc, text.as_mut_ptr(), rect.right.max(0) as u32);
                SelectObject(dc, old);
            }
            ReleaseDC(dialog, dc);
        }
    }
    SetWindowTextW(control, text.as_ptr());
}

pub unsafe extern "win64" fn PathSetDlgItemPathA(dialog: HWND, id: i32, path: LPCSTR) {
    let Ok(mut text) = mb_to_wide(0, 0, &read_ansi_bytes_z(path, MAX_PATH)) else {
        return;
    };
    text.push(0);
    PathSetDlgItemPathW(dialog, id, text.as_ptr());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide, to_wide_z};

    #[test]
    fn pixel_width_uses_the_device_context_and_retains_the_leaf() {
        unsafe {
            let dc = GetDC(null_mut());
            assert_ne!(dc, 0);
            let input = r"C:\A long folder name\file.txt";
            let mut text = to_wide_z(input);
            text.resize(MAX_PATH, 0);
            let full = width(dc, &text[..input.len()]).unwrap();
            assert_eq!(PathCompactPathW(dc, text.as_mut_ptr(), full), TRUE);
            assert_eq!(from_wide(text.as_ptr()), input);
            let limit = width(dc, &to_wide_z(r"C:\A")[..4]).unwrap()
                + width(dc, &ELLIPSIS).unwrap()
                + width(dc, &to_wide_z(r"\file.txt")[..9]).unwrap();
            assert_eq!(PathCompactPathW(dc, text.as_mut_ptr(), limit), TRUE);
            let shortened = from_wide(text.as_ptr());
            assert!(shortened.starts_with("C:") && shortened.ends_with(r"...\file.txt"));
            let mut bytes = [0u8; MAX_PATH];
            bytes[..input.len()].copy_from_slice(input.as_bytes());
            assert_eq!(PathCompactPathA(dc, bytes.as_mut_ptr(), limit), TRUE);
            assert_eq!(from_ansi(bytes.as_ptr()), shortened);
            ReleaseDC(null_mut(), dc);
            let mut file = to_wide_z("narrow.txt");
            assert_eq!(PathCompactPathW(0, file.as_mut_ptr(), 0), FALSE);
            assert_eq!(file[0], 0);
        }
    }
}
