//! Additional Win32 console helpers backed by the process console session
//! and screen buffer state (`GetConsoleNlsMode`, `SetConsoleNlsMode`,
//! `ShowConsoleCursor`, `SetConsoleMaximumWindowSize`, `SetConsolePalette`,
//! `ConsoleMenuControl`, `SetConsoleMenuClose`, `GetConsoleHardwareState`,
//! `SetConsoleHardwareState`, `RegisterConsoleIME`, `RegisterConsoleVDM`,
//! `VDMConsoleOperation`).
//!
//! Prototypes and semantics follow Windows NT console internals and ReactOS
//! `dll/win32/kernel32/client/console/console.c`, `vdm.c`, `frontendctl.c`,
//! and `sdk/include/reactos/wincon_undoc.h`.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const SYSPAL_STATIC: u32 = 1;
const SYSPAL_NOSTATIC: u32 = 2;
const SYSPAL_NOSTATIC256: u32 = 3;

const SC_RESTORE: usize = 0xF120;
const SC_MOVE: usize = 0xF010;
const SC_SIZE: usize = 0xF000;
const SC_MINIMIZE: usize = 0xF020;
const SC_MAXIMIZE: usize = 0xF030;
const SC_CLOSE: u32 = 0xF060;
const MF_STRING: u32 = 0x0000;
const MF_ENABLED: u32 = 0x0000;
const MF_GRAYED: u32 = 0x0001;
const MF_SEPARATOR: u32 = 0x0800;

const CONSOLE_HARDWARE_STATE_GDI_MANAGED: u32 = 0;
const CONSOLE_HARDWARE_STATE_DIRECT: u32 = 1;

const CONSOLE_UNREGISTER_VDM: u32 = 0;
const CONSOLE_REGISTER_VDM: u32 = 1;
const CONSOLE_REGISTER_WOW: u32 = 2;

const VDM_HIDE_WINDOW: u32 = 1;
const VDM_IS_ICONIC: u32 = 2;
const VDM_CLIENT_RECT: u32 = 3;
const VDM_CLIENT_TO_SCREEN: u32 = 4;
const VDM_SCREEN_TO_CLIENT: u32 = 5;
const VDM_IS_HIDDEN: u32 = 6;
const VDM_FULLSCREEN_NOPAINT: u32 = 7;
const VDM_SET_VIDEO_MODE: u32 = 8;

const MEM_COMMIT_RESERVE: u32 = 0x3000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_READWRITE: u32 = 0x04;
const MAX_VDM_BYTES: usize = 16 * 1024 * 1024;
const VDM_VIDEO_STATE_BYTES: u32 = 4096;

#[derive(Default)]
pub(super) struct OwnedMenu(pub(super) usize);

impl Drop for OwnedMenu {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                crate::user32::misc::DestroyMenu(self.0);
            }
        }
    }
}

pub(super) struct VdmRegistration {
    pub(super) vdm_ptr: usize,
    pub(super) state_ptr: usize,
}

impl Drop for VdmRegistration {
    fn drop(&mut self) {
        unsafe {
            if self.vdm_ptr != 0 {
                memory::VirtualFree(self.vdm_ptr as *mut std::ffi::c_void, 0, MEM_RELEASE);
            }
            if self.state_ptr != 0 {
                memory::VirtualFree(self.state_ptr as *mut std::ffi::c_void, 0, MEM_RELEASE);
            }
        }
    }
}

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
            let count = screen.cursor_show_count;
            drop(screen);
            super::bitmap282::notify_cursor_change(&buffer);
            count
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

unsafe fn build_console_system_menu(close_disabled: bool) -> usize {
    let hmenu = crate::user32::misc::CreatePopupMenu();
    if hmenu == 0 {
        return 0;
    }
    for (id, text) in [
        (SC_RESTORE, "&Restore"),
        (SC_MOVE, "&Move"),
        (SC_SIZE, "&Size"),
        (SC_MINIMIZE, "Mi&nimize"),
        (SC_MAXIMIZE, "Ma&ximize"),
        (0, ""),
        (SC_CLOSE as usize, "&Close\tAlt+F4"),
    ] {
        if id == 0 {
            crate::user32::misc::AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
        } else {
            let wide = crate::strings::to_wide_z(text);
            crate::user32::misc::AppendMenuW(hmenu, MF_STRING, id, wide.as_ptr());
        }
    }
    if close_disabled {
        crate::user32::misc::EnableMenuItem(hmenu, SC_CLOSE, MF_GRAYED);
    }
    hmenu
}

pub unsafe extern "win64" fn ConsoleMenuControl(
    handle: HANDLE,
    _cmd_id_low: u32,
    _cmd_id_high: u32,
) -> usize {
    if let Err(e) = screen_handle(handle, WRITE) {
        return fail(e);
    }
    let close_disabled = {
        let session = match attached() {
            Ok(s) => s,
            Err(e) => return fail(e),
        };
        if session.data.sys_menu.0 != 0 {
            return session.data.sys_menu.0;
        }
        session.data.menu_close_disabled
    };
    let created = build_console_system_menu(close_disabled);
    if created == 0 {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut session = match attached() {
        Ok(s) => s,
        Err(e) => {
            crate::user32::misc::DestroyMenu(created);
            return fail(e);
        }
    };
    if session.data.sys_menu.0 == 0 {
        let sync_disabled = session.data.menu_close_disabled;
        session.data.sys_menu = OwnedMenu(created);
        drop(session);
        if sync_disabled != close_disabled {
            crate::user32::misc::EnableMenuItem(
                created,
                SC_CLOSE,
                if sync_disabled { MF_GRAYED } else { MF_ENABLED },
            );
        }
        return created;
    }
    let existing = session.data.sys_menu.0;
    drop(session);
    crate::user32::misc::DestroyMenu(created);
    existing
}

pub unsafe extern "win64" fn SetConsoleMenuClose(enable: BOOL) -> BOOL {
    let disabled = enable == FALSE;
    let hmenu = {
        let mut session = match attached() {
            Ok(s) => s,
            Err(e) => return fail(e),
        };
        session.data.menu_close_disabled = disabled;
        session.data.sys_menu.0
    };
    if hmenu != 0 {
        crate::user32::misc::EnableMenuItem(
            hmenu,
            SC_CLOSE,
            if disabled { MF_GRAYED } else { MF_ENABLED },
        );
    }
    TRUE
}

pub unsafe extern "win64" fn GetConsoleHardwareState(
    handle: HANDLE,
    flags: *mut u32,
    state: *mut u32,
) -> BOOL {
    if flags.is_null() || state.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(flags as usize, 4, true)
        || !memory::guest_io_accessible(state as usize, 4, true)
    {
        return fail(err::ERROR_NOACCESS);
    }
    with_screen(handle, READ, |screen, _| {
        write_guest(flags, &[screen.hw_flags])?;
        write_guest(state, &[screen.hw_state])?;
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn SetConsoleHardwareState(
    handle: HANDLE,
    flags: u32,
    state: u32,
) -> BOOL {
    with_screen(handle, WRITE, |screen, _| match state {
        CONSOLE_HARDWARE_STATE_GDI_MANAGED => {
            screen.hw_flags = flags;
            screen.hw_state = CONSOLE_HARDWARE_STATE_GDI_MANAGED;
            Ok(TRUE)
        }
        CONSOLE_HARDWARE_STATE_DIRECT => Err(err::ERROR_NOT_SUPPORTED),
        _ => Err(err::ERROR_INVALID_PARAMETER),
    })
}

pub unsafe extern "win64" fn RegisterConsoleIME(
    hwnd: HWND,
    attach_thread_id: *mut u32,
) -> BOOL {
    if hwnd.is_null() || crate::user32::window::IsWindow(hwnd) == FALSE {
        return fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if !attach_thread_id.is_null() && !memory::guest_io_accessible(attach_thread_id as usize, 4, true)
    {
        return fail(err::ERROR_NOACCESS);
    }
    let mut session = match attached() {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let existing = session.data.ime_hwnd;
    if existing != 0 && crate::user32::window::IsWindow(existing as HWND) != FALSE {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    let owner_tid = if session.data.owner_thread_id != 0 {
        session.data.owner_thread_id
    } else {
        threads::GetCurrentThreadId()
    };
    if !attach_thread_id.is_null() {
        if let Err(e) = write_guest(attach_thread_id, &[owner_tid]) {
            return fail(e);
        }
    }
    session.data.ime_hwnd = hwnd as usize;
    TRUE
}

pub unsafe extern "win64" fn RegisterConsoleVDM(
    register_flags: u32,
    start_hardware_event: HANDLE,
    end_hardware_event: HANDLE,
    error_hardware_event: HANDLE,
    _unused_var: u32,
    video_state_length: *mut u32,
    video_state: *mut usize,
    _unused_buffer: *mut std::ffi::c_void,
    // Keep consecutive stack arguments in separate Win64 slots on Apple ARM64.
    _unused_buffer_length: usize,
    vdm_buffer_size: usize,
    vdm_buffer: *mut usize,
) -> BOOL {
    match register_flags {
        CONSOLE_UNREGISTER_VDM => {
            let mut session = match attached() {
                Ok(s) => s,
                Err(e) => return fail(e),
            };
            if session.data.vdm.take().is_none() {
                return fail(err::ERROR_INVALID_PARAMETER);
            }
            drop(session);
            eudc369::invalidate(None);
            TRUE
        }
        CONSOLE_REGISTER_VDM | CONSOLE_REGISTER_WOW => {
            let is_event = |h: HANDLE| crate::handles::get_as::<crate::handles::Event>(h).is_some();
            if register_flags == CONSOLE_REGISTER_VDM {
                if !is_event(start_hardware_event) || !is_event(end_hardware_event) {
                    return fail(err::ERROR_INVALID_HANDLE);
                }
            } else {
                if (!start_hardware_event.is_null() && !is_event(start_hardware_event))
                    || (!end_hardware_event.is_null() && !is_event(end_hardware_event))
                {
                    return fail(err::ERROR_INVALID_HANDLE);
                }
            }
            if !error_hardware_event.is_null() && !is_event(error_hardware_event) {
                return fail(err::ERROR_INVALID_HANDLE);
            }
            let [w, h] = unpack(vdm_buffer_size as u32);
            if register_flags == CONSOLE_REGISTER_VDM {
                if w <= 0 || h <= 0 || vdm_buffer.is_null() {
                    return fail(err::ERROR_INVALID_PARAMETER);
                }
            } else if w < 0 || h < 0 {
                return fail(err::ERROR_INVALID_PARAMETER);
            }
            let vdm_bytes = if w > 0 && h > 0 && !vdm_buffer.is_null() {
                let Some(bytes) = (w as usize)
                    .checked_mul(h as usize)
                    .and_then(|cells| cells.checked_mul(4))
                else {
                    return fail(err::ERROR_NOT_ENOUGH_MEMORY);
                };
                if bytes > MAX_VDM_BYTES {
                    return fail(err::ERROR_NOT_ENOUGH_MEMORY);
                }
                bytes
            } else {
                0
            };
            if (!video_state_length.is_null()
                && !memory::guest_io_accessible(video_state_length as usize, 4, true))
                || (!video_state.is_null()
                    && !memory::guest_io_accessible(
                        video_state as usize,
                        std::mem::size_of::<usize>(),
                        true,
                    ))
                || (!vdm_buffer.is_null()
                    && !memory::guest_io_accessible(
                        vdm_buffer as usize,
                        std::mem::size_of::<usize>(),
                        true,
                    ))
            {
                return fail(err::ERROR_NOACCESS);
            }
            {
                let session = match attached() {
                    Ok(s) => s,
                    Err(e) => return fail(e),
                };
                if session.data.vdm.is_some() {
                    return fail(err::ERROR_ACCESS_DENIED);
                }
            }
            let vdm_ptr = if vdm_bytes > 0 {
                let p = memory::VirtualAlloc(
                    ptr::null_mut(),
                    vdm_bytes,
                    MEM_COMMIT_RESERVE,
                    PAGE_READWRITE,
                );
                if p.is_null() {
                    return fail(err::ERROR_NOT_ENOUGH_MEMORY);
                }
                p as usize
            } else {
                0
            };
            let mut reg = VdmRegistration {
                vdm_ptr,
                state_ptr: 0,
            };
            let mut state_len = 0u32;
            if !video_state.is_null() {
                let p = memory::VirtualAlloc(
                    ptr::null_mut(),
                    VDM_VIDEO_STATE_BYTES as usize,
                    MEM_COMMIT_RESERVE,
                    PAGE_READWRITE,
                );
                if p.is_null() {
                    return fail(err::ERROR_NOT_ENOUGH_MEMORY);
                }
                reg.state_ptr = p as usize;
                state_len = VDM_VIDEO_STATE_BYTES;
            }
            let mut session = match attached() {
                Ok(s) => s,
                Err(e) => return fail(e),
            };
            if session.data.vdm.is_some() {
                return fail(err::ERROR_ACCESS_DENIED);
            }
            if !video_state_length.is_null() {
                if let Err(e) = write_guest(video_state_length, &[state_len]) {
                    return fail(e);
                }
            }
            if !video_state.is_null() {
                if let Err(e) = write_guest(video_state, &[reg.state_ptr]) {
                    return fail(e);
                }
            }
            if !vdm_buffer.is_null() {
                if let Err(e) = write_guest(vdm_buffer, &[reg.vdm_ptr]) {
                    return fail(e);
                }
            }
            session.data.vdm = Some(reg);
            drop(session);
            eudc369::invalidate(None);
            TRUE
        }
        _ => fail(err::ERROR_INVALID_PARAMETER),
    }
}

pub unsafe extern "win64" fn VDMConsoleOperation(
    function: u32,
    data: *mut std::ffi::c_void,
) -> BOOL {
    let mut session = match attached() {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    match function {
        VDM_HIDE_WINDOW => {
            session.data.vdm_hidden = true;
            TRUE
        }
        VDM_IS_ICONIC => {
            if data.is_null() {
                return fail(err::ERROR_INVALID_PARAMETER);
            }
            drop(session);
            write_guest(data.cast::<BOOL>(), &[FALSE])
                .map(|_| TRUE)
                .unwrap_or_else(fail)
        }
        VDM_CLIENT_RECT => {
            if data.is_null() {
                return fail(err::ERROR_INVALID_PARAMETER);
            }
            let (cols, rows, font_idx) = {
                let active = session.data.active();
                let screen = active.lock().unwrap();
                let [c, r] = screen.window_size();
                (c, r, screen.font)
            };
            drop(session);
            let [cw, ch] = console_fonts()
                .ok()
                .and_then(|fonts| fonts.get(font_idx))
                .map(|f| f.cell)
                .unwrap_or([8, 16]);
            let rect = [0i32, 0i32, cols.saturating_mul(cw), rows.saturating_mul(ch)];
            write_guest(data.cast::<i32>(), &rect)
                .map(|_| TRUE)
                .unwrap_or_else(fail)
        }
        VDM_CLIENT_TO_SCREEN | VDM_SCREEN_TO_CLIENT => {
            if data.is_null() {
                return fail(err::ERROR_INVALID_PARAMETER);
            }
            drop(session);
            let pt = match read_value::<[i32; 2]>(data.cast()) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            write_guest(data.cast::<i32>(), &pt)
                .map(|_| TRUE)
                .unwrap_or_else(fail)
        }
        VDM_IS_HIDDEN => {
            if data.is_null() {
                return fail(err::ERROR_INVALID_PARAMETER);
            }
            let hidden = session.data.vdm_hidden as BOOL;
            drop(session);
            write_guest(data.cast::<BOOL>(), &[hidden])
                .map(|_| TRUE)
                .unwrap_or_else(fail)
        }
        VDM_FULLSCREEN_NOPAINT | VDM_SET_VIDEO_MODE => fail(err::ERROR_NOT_SUPPORTED),
        _ => fail(err::ERROR_INVALID_PARAMETER),
    }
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

    #[test]
    fn console_menu_hardware_ime_and_vdm() {
        unsafe {
            // Compile-time ABI signature assertions for all 7 retained exports.
            let _: unsafe extern "win64" fn(HANDLE, u32, u32) -> usize = ConsoleMenuControl;
            let _: unsafe extern "win64" fn(BOOL) -> BOOL = SetConsoleMenuClose;
            let _: unsafe extern "win64" fn(HANDLE, *mut u32, *mut u32) -> BOOL =
                GetConsoleHardwareState;
            let _: unsafe extern "win64" fn(HANDLE, u32, u32) -> BOOL = SetConsoleHardwareState;
            let _: unsafe extern "win64" fn(HWND, *mut u32) -> BOOL = RegisterConsoleIME;
            let _: unsafe extern "win64" fn(
                u32,
                HANDLE,
                HANDLE,
                HANDLE,
                u32,
                *mut u32,
                *mut usize,
                *mut std::ffi::c_void,
                usize,
                usize,
                *mut usize,
            ) -> BOOL = RegisterConsoleVDM;
            let _: unsafe extern "win64" fn(u32, *mut std::ffi::c_void) -> BOOL =
                VDMConsoleOperation;

            let _session = super::super::tests::Session::new();
            let buf = CreateConsoleScreenBuffer(0xC000_0000, 3, ptr::null(), 1, ptr::null_mut());
            let ro = CreateConsoleScreenBuffer(0x8000_0000, 3, ptr::null(), 1, ptr::null_mut());
            assert_ne!(buf, INVALID_HANDLE_VALUE);
            assert_ne!(ro, INVALID_HANDLE_VALUE);

            // 1. ConsoleMenuControl + SetConsoleMenuClose with real user32 HMENU.
            assert_eq!(ConsoleMenuControl(ro, 100, 200), 0);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(SetConsoleMenuClose(FALSE), TRUE);
            let hmenu = ConsoleMenuControl(buf, 0x100, 0x1FF);
            assert_ne!(hmenu, 0);
            assert_eq!(crate::user32::misc::IsMenu(hmenu), TRUE);
            assert_ne!(crate::user32::misc::GetMenuState(hmenu, SC_CLOSE, 0) & 3, 0);
            assert_eq!(SetConsoleMenuClose(TRUE), TRUE);
            assert_eq!(crate::user32::misc::GetMenuState(hmenu, SC_CLOSE, 0) & 3, 0);
            let label = crate::strings::to_wide_z("Custom");
            assert_eq!(
                crate::user32::misc::AppendMenuW(hmenu, MF_STRING, 0x142, label.as_ptr()),
                TRUE
            );
            assert_eq!(ConsoleMenuControl(buf, 0x100, 0x150), hmenu);
            assert_eq!(crate::user32::misc::GetMenuState(hmenu, 0x142, 0), 0);

            // 2. GetConsoleHardwareState / SetConsoleHardwareState with unaligned outputs.
            let mut hw_raw = [0xCCu8; 10];
            let odd_flags = hw_raw.as_mut_ptr().add(1).cast::<u32>();
            let odd_state = hw_raw.as_mut_ptr().add(5).cast::<u32>();
            assert_eq!(GetConsoleHardwareState(ro, odd_flags, odd_state), TRUE);
            assert_eq!(odd_flags.read_unaligned(), 0);
            assert_eq!(odd_state.read_unaligned(), CONSOLE_HARDWARE_STATE_GDI_MANAGED);
            assert_eq!(SetConsoleHardwareState(ro, 7, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(SetConsoleHardwareState(buf, 0x12, CONSOLE_HARDWARE_STATE_DIRECT), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(SetConsoleHardwareState(buf, 0x12, 9), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetConsoleHardwareState(buf, 0x1234, CONSOLE_HARDWARE_STATE_GDI_MANAGED),
                TRUE
            );
            assert_eq!(GetConsoleHardwareState(buf, odd_flags, odd_state), TRUE);
            assert_eq!(odd_flags.read_unaligned(), 0x1234);
            assert_eq!(odd_state.read_unaligned(), CONSOLE_HARDWARE_STATE_GDI_MANAGED);
            assert_eq!((hw_raw[0], hw_raw[9]), (0xCC, 0xCC));

            // 3. RegisterConsoleIME validates HWND, prevents duplicate live registration,
            //    writes unaligned owner thread id, and allows re-registration after DestroyWindow.
            assert_eq!(RegisterConsoleIME(ptr::null_mut(), ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            let cls = crate::strings::to_wide_z("Static");
            let hwnd1 = crate::user32::window::CreateWindowExW(
                0,
                cls.as_ptr(),
                ptr::null(),
                0x8000_0000, // WS_POPUP (hidden)
                0,
                0,
                16,
                16,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            let hwnd2 = crate::user32::window::CreateWindowExW(
                0,
                cls.as_ptr(),
                ptr::null(),
                0x8000_0000,
                0,
                0,
                16,
                16,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            assert!(!hwnd1.is_null() && !hwnd2.is_null());
            let mut tid_raw = [0xBBu8; 6];
            let odd_tid = tid_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(RegisterConsoleIME(hwnd1, odd_tid), TRUE);
            assert_ne!(odd_tid.read_unaligned(), 0);
            assert_eq!((tid_raw[0], tid_raw[5]), (0xBB, 0xBB));
            assert_eq!(RegisterConsoleIME(hwnd2, ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(crate::user32::window::DestroyWindow(hwnd1), TRUE);
            assert_eq!(RegisterConsoleIME(hwnd2, ptr::null_mut()), TRUE);
            assert_eq!(crate::user32::window::DestroyWindow(hwnd2), TRUE);

            // 4. RegisterConsoleVDM + VDMConsoleOperation.
            let ev_start = threads::CreateEventW(ptr::null_mut(), TRUE, FALSE, ptr::null());
            let ev_end = threads::CreateEventW(ptr::null_mut(), TRUE, FALSE, ptr::null());
            assert!(!ev_start.is_null() && !ev_end.is_null());
            let mut vlen_raw = [0xDDu8; 6];
            let odd_vlen = vlen_raw.as_mut_ptr().add(1).cast::<u32>();
            let mut vstate_raw = [0xEEu8; 10];
            let odd_vstate = vstate_raw.as_mut_ptr().add(1).cast::<usize>();
            let mut vbuf_raw = [0xFFu8; 10];
            let odd_vbuf = vbuf_raw.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(
                RegisterConsoleVDM(
                    CONSOLE_REGISTER_VDM,
                    ev_start,
                    ev_end,
                    ptr::null_mut(),
                    0,
                    odd_vlen,
                    odd_vstate,
                    ptr::null_mut(),
                    0,
                    pack([80, 25]) as usize,
                    odd_vbuf,
                ),
                TRUE
            );
            assert_eq!(odd_vlen.read_unaligned(), VDM_VIDEO_STATE_BYTES);
            let state_addr = odd_vstate.read_unaligned();
            let vbuf_addr = odd_vbuf.read_unaligned();
            assert_ne!(state_addr, 0);
            assert_ne!(vbuf_addr, 0);
            *(vbuf_addr as *mut u32) = 0x0007_0041;
            assert_eq!(*(vbuf_addr as *const u32), 0x0007_0041);
            // Second registration while active is rejected.
            assert_eq!(
                RegisterConsoleVDM(
                    CONSOLE_REGISTER_VDM,
                    ev_start,
                    ev_end,
                    ptr::null_mut(),
                    0,
                    odd_vlen,
                    odd_vstate,
                    ptr::null_mut(),
                    0,
                    pack([80, 25]) as usize,
                    odd_vbuf,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            let mut flag_val: BOOL = 99;
            assert_eq!(
                VDMConsoleOperation(VDM_IS_ICONIC, (&mut flag_val as *mut BOOL).cast()),
                TRUE
            );
            assert_eq!(flag_val, FALSE);
            assert_eq!(
                VDMConsoleOperation(VDM_IS_HIDDEN, (&mut flag_val as *mut BOOL).cast()),
                TRUE
            );
            assert_eq!(flag_val, FALSE);
            assert_eq!(VDMConsoleOperation(VDM_HIDE_WINDOW, ptr::null_mut()), TRUE);
            assert_eq!(
                VDMConsoleOperation(VDM_IS_HIDDEN, (&mut flag_val as *mut BOOL).cast()),
                TRUE
            );
            assert_eq!(flag_val, TRUE);
            let mut rect = [0i32; 4];
            assert_eq!(VDMConsoleOperation(VDM_CLIENT_RECT, rect.as_mut_ptr().cast()), TRUE);
            assert_eq!((rect[0], rect[1]), (0, 0));
            assert!(rect[2] > 0 && rect[3] > 0);
            let mut pt = [12i32, 34i32];
            assert_eq!(VDMConsoleOperation(VDM_CLIENT_TO_SCREEN, pt.as_mut_ptr().cast()), TRUE);
            assert_eq!(VDMConsoleOperation(VDM_SCREEN_TO_CLIENT, pt.as_mut_ptr().cast()), TRUE);
            assert_eq!(pt, [12, 34]);
            assert_eq!(VDMConsoleOperation(VDM_FULLSCREEN_NOPAINT, ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(VDMConsoleOperation(VDM_SET_VIDEO_MODE, ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(VDMConsoleOperation(99, ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                RegisterConsoleVDM(
                    CONSOLE_UNREGISTER_VDM,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(threads::CloseHandle(ev_start), TRUE);
            assert_eq!(threads::CloseHandle(ev_end), TRUE);
            assert_eq!(CloseConsoleHandle(ro), TRUE);
            assert_eq!(CloseConsoleHandle(buf), TRUE);
            drop(_session);
            assert_eq!(crate::user32::misc::IsMenu(hmenu), FALSE);
        }
    }
}
