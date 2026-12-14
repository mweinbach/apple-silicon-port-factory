//! Additional Win32 console helpers backed by the process console session
//! and screen buffer state (`GetConsoleNlsMode`, `SetConsoleNlsMode`,
//! `ShowConsoleCursor`, `SetConsoleMaximumWindowSize`, `SetConsolePalette`).
//!
//! Prototypes and semantics follow Windows NT console internals and ReactOS
//! `dll/win32/kernel32/client/console/console.c` & `wincon_undoc.h`.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const SYSPAL_STATIC: u32 = 1;
const SYSPAL_NOSTATIC: u32 = 2;
const SYSPAL_NOSTATIC256: u32 = 3;

fn require_live_console_handle(
    handle: HANDLE,
    write: bool,
) -> Result<MutexGuard<'static, file::ConsoleSession>, u32> {
    let f = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let session = attached()?;
    check_mode_access(&f, &session, write)?;
    Ok(session)
}

pub unsafe extern "win64" fn GetConsoleNlsMode(handle: HANDLE, mode: *mut u32) -> BOOL {
    if mode.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let session = match require_live_console_handle(handle, false) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let value = session.data.nls_mode;
    drop(session);
    store_dword(mode, value)
}

pub unsafe extern "win64" fn SetConsoleNlsMode(handle: HANDLE, mode: u32) -> BOOL {
    let mut session = match require_live_console_handle(handle, true) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    session.data.nls_mode = mode;
    TRUE
}

pub unsafe extern "win64" fn ShowConsoleCursor(handle: HANDLE, show: BOOL) -> i32 {
    match screen_handle(handle, WRITE) {
        Ok((buffer, _)) => {
            let mut screen = buffer.lock().unwrap();
            if show != FALSE {
                screen.cursor_show_count = screen.cursor_show_count.saturating_add(1);
            } else {
                screen.cursor_show_count = screen.cursor_show_count.saturating_sub(1);
            }
            screen.cursor_show_count
        }
        Err(e) => {
            teb::set_last_error(e);
            -1
        }
    }
}

pub unsafe extern "win64" fn SetConsoleMaximumWindowSize(handle: HANDLE, max_size: u32) -> BOOL {
    let [x, y] = unpack(max_size);
    if x <= 0 || y <= 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    with_screen(handle, WRITE, |screen, _| {
        screen.max_window = [x, y];
        let [w, h] = screen.window_size();
        if w > screen.max_window[0] || h > screen.max_window[1] {
            screen.window[2] = screen.window[0] + w.min(screen.max_window[0]) - 1;
            screen.window[3] = screen.window[1] + h.min(screen.max_window[1]) - 1;
            screen.follow_cursor();
        }
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn SetConsolePalette(
    handle: HANDLE,
    palette: usize,
    usage: u32,
) -> BOOL {
    if palette == 0 || !matches!(usage, SYSPAL_STATIC | SYSPAL_NOSTATIC | SYSPAL_NOSTATIC256) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut raw = [0u8; 16 * 4];
    let count = crate::misc::gdi32::GetPaletteEntries(palette, 0, 16, raw.as_mut_ptr()) as usize;
    if count == 0 {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    with_screen(handle, WRITE, |screen, _| {
        if screen.host_palette {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        for i in 0..count.min(16) {
            let r = u32::from(raw[i * 4]);
            let g = u32::from(raw[i * 4 + 1]);
            let b = u32::from(raw[i * 4 + 2]);
            screen.colors[i] = r | (g << 8) | (b << 16);
        }
        Ok(TRUE)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_nls_cursor_count_max_window_and_palette_semantics() {
        unsafe {
            let _: unsafe extern "win64" fn(HANDLE, *mut u32) -> BOOL = GetConsoleNlsMode;
            let _: unsafe extern "win64" fn(HANDLE, u32) -> BOOL = SetConsoleNlsMode;
            let _: unsafe extern "win64" fn(HANDLE, BOOL) -> i32 = ShowConsoleCursor;
            let _: unsafe extern "win64" fn(HANDLE, u32) -> BOOL = SetConsoleMaximumWindowSize;
            let _: unsafe extern "win64" fn(HANDLE, usize, u32) -> BOOL = SetConsolePalette;

            let _session = super::super::tests::Session::new();
            let primary = super::super::tests::private_console(false, 0xC000_0000);
            let buf = CreateConsoleScreenBuffer(0xC000_0000, 3, ptr::null(), 1, ptr::null_mut());
            let buf2 = CreateConsoleScreenBuffer(0xC000_0000, 3, ptr::null(), 1, ptr::null_mut());
            let ro = CreateConsoleScreenBuffer(0x8000_0000, 3, ptr::null(), 1, ptr::null_mut());
            assert_ne!(buf, INVALID_HANDLE_VALUE);
            assert_ne!(buf2, INVALID_HANDLE_VALUE);
            assert_ne!(ro, INVALID_HANDLE_VALUE);

            // NLS mode round-trip with odd-aligned output pointer and access checks.
            assert_eq!(SetConsoleNlsMode(ro, 0x0000_0015), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(SetConsoleNlsMode(buf, 0x0000_0015), TRUE);
            let mut mode_raw = [0xAAu8; 6];
            let odd_mode = mode_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(GetConsoleNlsMode(ro, odd_mode), TRUE);
            assert_eq!(odd_mode.read_unaligned(), 0x0000_0015);
            assert_eq!(mode_raw[0], 0xAA);
            assert_eq!(mode_raw[5], 0xAA);
            assert_eq!(GetConsoleNlsMode(buf, ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetConsoleNlsMode(INVALID_HANDLE_VALUE, odd_mode), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // ShowConsoleCursor tracks per-buffer display count independently of text caret.
            let mut cinfo = [0u32; 2];
            assert_eq!(GetConsoleCursorInfo(buf, cinfo.as_mut_ptr()), TRUE);
            assert_eq!(cinfo, [25, 1]);
            assert_eq!(ShowConsoleCursor(buf, FALSE), -1);
            assert_eq!(ShowConsoleCursor(buf, FALSE), -2);
            assert_eq!(GetConsoleCursorInfo(buf, cinfo.as_mut_ptr()), TRUE);
            assert_eq!(cinfo, [25, 1]);
            // Changing text caret visibility via SetConsoleCursorInfo does not alter show count.
            assert_eq!(SetConsoleCursorInfo(buf, [50u32, 0].as_ptr()), TRUE);
            assert_eq!(ShowConsoleCursor(buf, TRUE), -1);
            assert_eq!(GetConsoleCursorInfo(buf, cinfo.as_mut_ptr()), TRUE);
            assert_eq!(cinfo, [50, 0]);
            // Independent buffer keeps its own show count.
            assert_eq!(ShowConsoleCursor(buf2, TRUE), 1);
            assert_eq!(ShowConsoleCursor(buf, TRUE), 0);
            assert_eq!(ShowConsoleCursor(ro, TRUE), -1);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(ShowConsoleCursor(INVALID_HANDLE_VALUE, TRUE), -1);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // SetConsoleMaximumWindowSize updates GetLargestConsoleWindowSize, clamps srWindow,
            // and constrains SetConsoleWindowInfo.
            assert_eq!(SetConsoleMaximumWindowSize(buf, pack([0, 20])), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetConsoleMaximumWindowSize(buf, pack([96, 34])), TRUE);
            assert_eq!(GetLargestConsoleWindowSize(buf), pack([96, 34]));
            let mut ex = [0u8; 96];
            ex[0..4].copy_from_slice(&96u32.to_le_bytes());
            assert_eq!(file::GetConsoleScreenBufferInfoEx(buf, ex.as_mut_ptr()), TRUE);
            let sr_right = i16::from_le_bytes(ex[18..20].try_into().unwrap());
            let sr_bottom = i16::from_le_bytes(ex[20..22].try_into().unwrap());
            let max_w = i16::from_le_bytes(ex[22..24].try_into().unwrap());
            let max_h = i16::from_le_bytes(ex[24..26].try_into().unwrap());
            assert_eq!((sr_right, sr_bottom, max_w, max_h), (95, 33, 96, 34));
            assert_eq!(file::SetConsoleWindowInfo(buf, TRUE, [0, 0, 96, 33].as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(file::SetConsoleWindowInfo(buf, TRUE, [0, 0, 95, 33].as_ptr()), TRUE);

            // SetConsolePalette rejects primary PTY buffers (preserving host_palette guard)
            // and applies GDI palette entries to alternate screen buffer ColorTable.
            let mut logpal = [0u8; 4 + 2 * 4];
            logpal[0..2].copy_from_slice(&0x0300u16.to_le_bytes()); // palVersion
            logpal[2..4].copy_from_slice(&2u16.to_le_bytes()); // palNumEntries
            logpal[4..8].copy_from_slice(&[0x12, 0x34, 0x56, 0]);
            logpal[8..12].copy_from_slice(&[0xAB, 0xCD, 0xEF, 0]);
            let hpal = crate::misc::gdi32::CreatePalette(logpal.as_ptr().cast());
            assert_ne!(hpal, 0);

            let mut pri_ex = [0u8; 96];
            pri_ex[0..4].copy_from_slice(&96u32.to_le_bytes());
            assert_eq!(file::GetConsoleScreenBufferInfoEx(primary, pri_ex.as_mut_ptr()), TRUE);
            let old_pri_c0 = u32::from_le_bytes(pri_ex[32..36].try_into().unwrap());
            assert_eq!(SetConsolePalette(primary, hpal, SYSPAL_STATIC), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            pri_ex[32..36].copy_from_slice(&(old_pri_c0 ^ 0x0011_2233).to_le_bytes());
            assert_eq!(file::SetConsoleScreenBufferInfoEx(primary, pri_ex.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            pri_ex[0..4].copy_from_slice(&96u32.to_le_bytes());
            assert_eq!(file::GetConsoleScreenBufferInfoEx(primary, pri_ex.as_mut_ptr()), TRUE);
            assert_eq!(u32::from_le_bytes(pri_ex[32..36].try_into().unwrap()), old_pri_c0);

            assert_eq!(SetConsolePalette(buf, hpal, 99), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetConsolePalette(ro, hpal, SYSPAL_STATIC), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(SetConsolePalette(buf, hpal, SYSPAL_STATIC), TRUE);
            ex[0..4].copy_from_slice(&96u32.to_le_bytes());
            assert_eq!(file::GetConsoleScreenBufferInfoEx(buf, ex.as_mut_ptr()), TRUE);
            assert_eq!(u32::from_le_bytes(ex[32..36].try_into().unwrap()), 0x0056_3412);
            assert_eq!(u32::from_le_bytes(ex[36..40].try_into().unwrap()), 0x00EF_CDAB);
            assert_eq!(crate::misc::gdi32::DeleteObject(hpal), TRUE);

            assert_eq!(CloseConsoleHandle(ro), TRUE);
            assert_eq!(CloseConsoleHandle(buf2), TRUE);
            assert_eq!(CloseConsoleHandle(buf), TRUE);
            assert_eq!(CloseConsoleHandle(primary), TRUE);
        }
    }
}
