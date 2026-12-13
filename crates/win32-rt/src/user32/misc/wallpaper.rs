//! Guest-only desktop wallpaper. Based on Wine 12 dlls/user32/desktop.c
//! (1994 Alexandre Julliard, LGPL-2.1-or-later). The guest VFS supplies
//! the bitmap. No host desktop preference or persistent registry is changed.

use super::*;
use crate::misc::gdi32 as gdi;
use std::sync::Mutex;

struct Wallpaper {
    path: Vec<u16>,
    bitmap: usize,
    width: i32,
    height: i32,
}

impl Drop for Wallpaper {
    fn drop(&mut self) {
        unsafe {
            gdi::DeleteObject(self.bitmap);
        }
    }
}

static WALLPAPER: Mutex<Option<Wallpaper>> = Mutex::new(None);

fn current_path() -> Vec<u16> {
    WALLPAPER
        .lock()
        .unwrap()
        .as_ref()
        .map(|w| w.path.clone())
        .unwrap_or_default()
}

unsafe fn capture(name: *const u8, wide: bool) -> Result<Vec<u16>, u32> {
    if name.is_null() {
        return Ok(current_path());
    }
    if wide {
        return guest::wide_units(name.cast(), 32768).ok_or(e::NOACCESS);
    }
    let bytes = guest::ansi_bytes(name, 32768).ok_or(e::NOACCESS)?;
    crate::kernel32::string::mb_to_wide(0, 0, &bytes)
}

unsafe fn load(mut path: Vec<u16>) -> Result<Option<Wallpaper>, u32> {
    if path.is_empty() {
        return Ok(None);
    }
    if path.len() >= 260 {
        return Err(206); // ERROR_FILENAME_EXCED_RANGE
    }
    path.push(0);
    let bitmap = cursor::LoadImageW(std::ptr::null_mut(), path.as_ptr(), 0, 0, 0, 0x10);
    if bitmap == 0 {
        return Err(crate::teb::last_error());
    }
    path.pop();
    let mut info = [0i32; 8];
    if gdi::GetObjectW(bitmap, 32, info.as_mut_ptr().cast()) != 32 || info[1] < 1 || info[2] < 1 {
        gdi::DeleteObject(bitmap);
        return Err(e::INVALID_DATA);
    }
    Ok(Some(Wallpaper {
        path,
        bitmap,
        width: info[1],
        height: info[2],
    }))
}

pub(super) unsafe fn set(name: *const u8, wide: bool) -> BOOL {
    match capture(name, wide).and_then(|path| load(path)) {
        Ok(next) => {
            let previous = std::mem::replace(&mut *WALLPAPER.lock().unwrap(), next);
            drop(previous);
            TRUE
        }
        Err(code) => {
            set_error(code);
            FALSE
        }
    }
}

pub(super) unsafe fn get(count: u32, output: *mut u8, wide: bool) -> BOOL {
    if count == 0 || output.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut units = current_path();
    units.push(0);
    let bytes = if wide {
        units
            .iter()
            .flat_map(|unit| unit.to_le_bytes())
            .collect::<Vec<_>>()
    } else {
        match crate::kernel32::string::wide_to_mb(0, 0, &units, None) {
            Ok((bytes, _)) => bytes,
            Err(code) => {
                set_error(code);
                return FALSE;
            }
        }
    };
    let width = if wide { 2 } else { 1 };
    if bytes.len() > count as usize * width {
        set_error(e::INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !guest::valid(output as usize, bytes.len(), true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn SetDeskWallpaper(name: LPCSTR) -> BOOL {
    SystemParametersInfoA(SPI_SETDESKWALLPAPER, 260, name.cast_mut(), 1)
}

pub(in crate::user32) unsafe fn paint(hdc: usize, client: RECT) -> BOOL {
    // GDI bitmaps can be selected into just one memory DC at a time.
    // All disk I/O and guest callbacks run outside this short critical section.
    let locked = WALLPAPER.lock().unwrap();
    let Some(wall) = locked.as_ref() else {
        return TRUE;
    };
    let source = gdi::CreateCompatibleDC(hdc);
    if source == 0 {
        return FALSE;
    }
    let old = gdi::SelectObject(source, wall.bitmap);
    let result = if old != 0 {
        let x = (client.width() - wall.width).max(0) / 2;
        let y = (client.height() - wall.height).max(0) / 2;
        let result = gdi::BitBlt(hdc, x, y, wall.width, wall.height, source, 0, 0, 0x00cc0020);
        gdi::SelectObject(source, old);
        result
    } else {
        FALSE
    };
    gdi::DeleteDC(source);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readback_and_centered_pixel_survive_rejected_update() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let source = gdi::CreateCompatibleDC(0);
            let target = gdi::CreateCompatibleDC(0);
            let bitmap = gdi::CreateBitmap(1, 1, 1, 32, std::ptr::null());
            let dest = gdi::CreateBitmap(4, 4, 1, 32, std::ptr::null());
            let old = gdi::SelectObject(source, bitmap);
            let prev = gdi::SelectObject(target, dest);
            assert!(old != 0 && prev != 0);
            assert_eq!(gdi::SetPixel(source, 0, 0, 0x183059), 0x183059);
            gdi::SelectObject(source, old);
            gdi::DeleteDC(source);
            let saved = WALLPAPER.lock().unwrap().replace(Wallpaper {
                path: "paper.bmp".encode_utf16().collect(),
                bitmap,
                width: 1,
                height: 1,
            });
            assert_eq!(set(1 as *const u8, false), FALSE);
            let mut out = [0xff; 24];
            assert_eq!(get(4, out.as_mut_ptr().add(1), true), FALSE);
            assert_eq!(out, [0xff; 24]);
            assert_eq!(get(10, out.as_mut_ptr().add(1), true), TRUE);
            assert_eq!(&out[..5], &[0xff, b'p', 0, b'a', 0]);
            assert_eq!(out[21], 0xff);
            assert_eq!(paint(target, RECT::new(0, 0, 4, 4)), TRUE);
            assert_eq!(gdi::GetPixel(target, 1, 1), 0x183059);
            assert_ne!(gdi::GetPixel(target, 0, 0), 0x183059);
            assert_eq!(SetDeskWallpaper(b"\0".as_ptr()), TRUE);
            *WALLPAPER.lock().unwrap() = saved;
            gdi::SelectObject(target, prev);
            gdi::DeleteDC(target);
            gdi::DeleteObject(dest);
        }
    }
}
