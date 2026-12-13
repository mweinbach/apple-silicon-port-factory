//! Static ICO and CUR file loading, following Wine 12.0-rc2
//! dlls/user32/cursoricon.c (LGPL-2.1-or-later). See icon_api.rs for credits.
//! File entries have 32-bit byte offsets, unlike PE resource directories.
//! Cursor hotspots live in each file entry, outside the DIB/PNG payload.

use super::*;
use crate::kernel32::{file, threads::CloseHandle};
use crate::types::err;

const LR_LOADFROMFILE: u32 = 0x10;

pub unsafe extern "win64" fn LoadCursorFromFileW(name: LPCWSTR) -> usize {
    LoadImageW(NULL, name, 2, 0, 0, LR_LOADFROMFILE | LR_DEFAULTSIZE)
}

pub unsafe extern "win64" fn LoadCursorFromFileA(name: LPCSTR) -> usize {
    LoadImageA(NULL, name, 2, 0, 0, LR_LOADFROMFILE | LR_DEFAULTSIZE)
}

pub(super) unsafe fn file_name(name: *const u8, ansi: bool) -> Option<String> {
    crate::user32::guest::text(name, ansi, 32768).filter(|s| !s.is_empty())
}

unsafe fn contents(name: &str) -> Result<Vec<u8>, u32> {
    // Use OPEN_EXISTING through the runtime VFS, never a host path supplied
    // by the caller. Do not consume a pipe or an emulated device stream.
    let handle = file::create_file(name, 0x8000_0000, 3, file::FILE_ATTRIBUTE_NORMAL)?;
    let result = (|| {
        if !file::get_file(handle).is_some_and(|f| f.kind == file::FileKind::Disk) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let mut size = 0i64;
        if file::GetFileSizeEx(handle, &mut size) == FALSE {
            return Err(crate::teb::last_error());
        }
        if !(6..=80 * 1024 * 1024).contains(&size) {
            return Err(err::ERROR_INVALID_DATA);
        }
        let mut bytes = vec![0u8; size as usize];
        let mut got = 0;
        if file::ReadFile(
            handle,
            bytes.as_mut_ptr().cast(),
            size as u32,
            &mut got,
            NULL.cast(),
        ) == FALSE
        {
            return Err(crate::teb::last_error());
        }
        if i64::from(got) != size {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(bytes)
    })();
    CloseHandle(handle);
    result
}

fn word(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn dword(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

pub(super) fn decode(
    bytes: &[u8],
    icon: bool,
    cx: i32,
    cy: i32,
    flags: u32,
    extract: bool,
) -> Option<(IconData, u32)> {
    let header = bytes.get(..6)?;
    let kind = word(header, 2);
    let count = word(header, 4) as usize;
    if word(header, 0) != 0 || !matches!(kind, 1 | 2) || count == 0 {
        return None;
    }
    let end = 6 + count * 16;
    let directory = bytes.get(6..end)?;
    let mut images = Vec::with_capacity(count);
    for (index, entry) in directory.chunks_exact(16).enumerate() {
        let offset = dword(entry, 12);
        if offset < end {
            return None;
        }
        let image = bytes.get(offset..offset.checked_add(dword(entry, 8))?)?;
        let dimension = |n: u8| if n == 0 { 256 } else { i32::from(n) };
        let (w, h) = (dimension(entry[0]), dimension(entry[1]));
        let bits = if image.starts_with(b"\x89PNG\r\n\x1a\n") {
            let ihdr = image.get(..26)?;
            if &ihdr[12..16] != b"IHDR"
                || u32::from_be_bytes(ihdr[16..20].try_into().ok()?) != w as u32
                || u32::from_be_bytes(ihdr[20..24].try_into().ok()?) != h as u32
            {
                return None;
            }
            u16::from(ihdr[24])
                * match ihdr[25] {
                    0 | 3 => 1,
                    2 => 3,
                    4 => 2,
                    6 => 4,
                    _ => return None,
                }
        } else {
            let info = image.get(..40)?;
            let size = dword(info, 0);
            if !(40..=image.len()).contains(&size)
                || word(info, 12) != 1
                || dword(info, 4) != w as usize
                || (dword(info, 8) as i32).unsigned_abs() != 2 * h as u32
                || dword(info, 16) != 0
            {
                return None;
            }
            word(info, 14)
        };
        images.push(((w, h, bits, index as i32), entry, image));
    }
    let metric = if icon { 11 } else { 13 };
    let default_size = flags & LR_DEFAULTSIZE != 0;
    let want = |n, axis| {
        if n == 0 && default_size {
            unsafe { super::super::misc::GetSystemMetrics(axis) }
        } else {
            n
        }
    };
    let (tw, th) = (want(cx, metric), want(cy, metric + 1));
    let (fw, fh, _, _) = images[0].0;
    let index = if extract {
        // PrivateExtractIcons selects the default-size entry even when
        // the caller wants the native dimensions of the selected image.
        let w = if tw == 0 {
            unsafe { super::super::misc::GetSystemMetrics(11) }
        } else {
            tw
        };
        let h = if th == 0 {
            unsafe { super::super::misc::GetSystemMetrics(12) }
        } else {
            th
        };
        icon_api::select_entry(images.iter().map(|v| v.0), true, w, h, 32) as usize
    } else if !icon && tw == 0 && th == 0 {
        0
    } else {
        let (sw, sh) = if tw == 0 && th == 0 {
            (fw, fh)
        } else {
            (tw, th)
        };
        icon_api::select_entry(images.iter().map(|v| v.0), icon, sw, sh, 32) as usize
    };
    let ((w, h, bits, _), entry, image) = *images.get(index)?;
    // A file image is privately owned. There is no module/resource cache key.
    let mut data = decode_icon_resource_bytes(image, icon, w as u32, h as u32, bits, false)?;
    if !icon && kind == 2 {
        data.x_hotspot = word(entry, 4) as u32;
        data.y_hotspot = word(entry, 6) as u32;
    }
    let width = if tw == 0 { data.width } else { tw as u32 };
    let height = if th == 0 { data.height } else { th as u32 };
    resize_icon_data(&mut data, width, height);
    Some((data, index as u32))
}

pub(super) unsafe fn load(
    name: *const u8,
    ansi: bool,
    icon: bool,
    cx: i32,
    cy: i32,
    flags: u32,
) -> usize {
    let result = (|| {
        if !(0..=1024).contains(&cx) || !(0..=1024).contains(&cy) {
            return Err(e::INVALID_PARAMETER);
        }
        if flags & 1 != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let name = file_name(name, ansi).ok_or(e::INVALID_PARAMETER)?;
        let bytes = contents(&name)?;
        if bytes.starts_with(b"RIFF") {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        decode(&bytes, icon, cx, cy, flags, false)
            .map(|v| v.0)
            .ok_or(err::ERROR_INVALID_DATA)
    })();
    match result {
        Ok(data) => icon_api::install_image(data),
        Err(code) => {
            set_error(code);
            0
        }
    }
}

// BITMAPFILEHEADER contains a file-relative pixel offset. Strip only the
// optional gap before the image data before passing a packed DIB to the
// same decoder used for RT_BITMAP resources.
fn bmp(mut bytes: Vec<u8>) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.len() < 54 || &bytes[..2] != b"BM" || word(&bytes, 26) != 1 {
        return None;
    }
    let size = dword(&bytes, 2);
    if size != 0 {
        if !(54..=bytes.len()).contains(&size) {
            return None;
        }
        bytes.truncate(size);
    }
    let pixels = dword(&bytes, 10);
    let header_size = dword(&bytes, 14);
    let bpp = word(&bytes, 28);
    let compression = dword(&bytes, 30);
    let used = dword(&bytes, 46);
    if header_size < 40
        || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32)
        || dword(&bytes, 18) > i32::MAX as usize
    {
        return None;
    }
    let colors = if bpp <= 8 {
        if used > 1 << bpp {
            return None;
        }
        if used == 0 {
            1 << bpp
        } else {
            used
        }
    } else {
        0
    };
    let masks = match (header_size, compression) {
        (40, 3) => 12,
        (40, 6) => 16,
        _ => 0,
    };
    let first = 14 + header_size + masks + colors * 4;
    if pixels < first || pixels >= bytes.len() {
        return None;
    }
    bytes.drain(first..pixels);
    decode_dib_bitmap_to_bgra(&bytes[14..])
}

pub(super) unsafe fn load_bmp(name: *const u8, ansi: bool) -> usize {
    let result = (|| {
        let name = file_name(name, ansi).ok_or(e::INVALID_PARAMETER)?;
        let bytes = contents(&name)?;
        let (w, h, bgra) = bmp(bytes).ok_or(err::ERROR_INVALID_DATA)?;
        let handle = create_icon_color_dib(w, h, &bgra);
        if handle == 0 {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        Ok(handle)
    })();
    result.unwrap_or_else(|code| {
        set_error(code);
        0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_file_obeys_offset_and_size() {
        let mut bytes = vec![0; 62];
        bytes[0..2].copy_from_slice(b"BM");
        bytes[2] = 62;
        bytes[10] = 58;
        bytes[14] = 40;
        bytes[18] = 1;
        bytes[22] = 1;
        bytes[26] = 1;
        bytes[28] = 24;
        bytes[58..].copy_from_slice(&[12, 34, 56, 0]);
        assert_eq!(bmp(bytes.clone()), Some((1, 1, vec![12, 34, 56, 255])));
        bytes[2] = 61;
        assert!(bmp(bytes.clone()).is_none());
        bytes[2] = 62;
        bytes[10] = 52;
        assert!(bmp(bytes).is_none());
    }
}
