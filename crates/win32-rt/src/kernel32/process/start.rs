//! Guest process creation adapters and Toolhelp reads.
//! Wine 12.0-rc2 dlls/kernel32/process.c and dlls/kernelbase/process.c,
//! Copyright 1996, 1998 Alexandre Julliard. dlls/kernel32/toolhelp.c,
//! Copyright 1996 Marcus Meissner, 2005 Eric Pouech.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{CreateProcessA, CreateProcessW, ExitProcess, GetCurrentProcess, OpenProcess};
use crate::kernel32::{file, guest, memory, threadpool, threads};
use crate::types::{err, BOOL, FALSE, HANDLE, LPCSTR, LPCVOID, LPCWSTR, LPSTR, LPVOID, LPWSTR};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};

unsafe fn check_creation(
    token: HANDLE,
    new_token: *mut HANDLE,
    startup: LPVOID,
    info: LPVOID,
    flags: u32,
) -> Result<(), u32> {
    if startup.is_null() || info.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !token.is_null() {
        let mut kind = 0u32;
        let mut required = 0;
        if crate::advapi32::GetTokenInformation(
            token,
            8,
            (&mut kind as *mut u32).cast(),
            4,
            &mut required,
        ) == FALSE
        {
            return Err(crate::teb::last_error());
        }
        if kind != 1 {
            return Err(1349); // ERROR_BAD_TOKEN_TYPE
        }
        // Never silently substitute this process's identity for an explicit token.
        log::warn!("CreateProcessAsUser: explicit primary token unavailable in guest child");
        return Err(err::ERROR_PRIVILEGE_NOT_HELD);
    }
    if !new_token.is_null() {
        log::warn!("CreateProcessInternal: child token output is unsupported");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let required = if flags & 0x80000 == 0 { 104 } else { 112 };
    if memory::inaccessible(startup as usize, required, false).is_some()
        || memory::inaccessible(info as usize, 24, true).is_some()
    {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(())
}

pub unsafe extern "win64" fn CreateProcessInternalW(
    token: HANDLE,
    app: LPCWSTR,
    cmd: LPWSTR,
    pa: LPVOID,
    ta: LPVOID,
    inherit: BOOL,
    flags: u32,
    env: LPVOID,
    cwd: LPCWSTR,
    startup: LPVOID,
    info: LPVOID,
    new_token: *mut HANDLE,
) -> BOOL {
    if let Err(e) = check_creation(token, new_token, startup, info, flags) {
        return guest::fail(e);
    }
    CreateProcessW(app, cmd, pa, ta, inherit, flags, env, cwd, startup, info)
}

pub unsafe extern "win64" fn CreateProcessInternalA(
    token: HANDLE,
    app: LPCSTR,
    cmd: LPSTR,
    pa: LPVOID,
    ta: LPVOID,
    inherit: BOOL,
    flags: u32,
    env: LPVOID,
    cwd: LPCSTR,
    startup: LPVOID,
    info: LPVOID,
    new_token: *mut HANDLE,
) -> BOOL {
    if let Err(e) = check_creation(token, new_token, startup, info, flags) {
        return guest::fail(e);
    }
    CreateProcessA(app, cmd, pa, ta, inherit, flags, env, cwd, startup, info)
}

pub unsafe extern "win64" fn CreateProcessAsUserW(
    token: HANDLE,
    app: LPCWSTR,
    cmd: LPWSTR,
    pa: LPVOID,
    ta: LPVOID,
    inherit: BOOL,
    flags: u32,
    env: LPVOID,
    cwd: LPCWSTR,
    startup: LPVOID,
    info: LPVOID,
) -> BOOL {
    CreateProcessInternalW(
        token,
        app,
        cmd,
        pa,
        ta,
        inherit,
        flags,
        env,
        cwd,
        startup,
        info,
        null_mut(),
    )
}

pub unsafe extern "win64" fn CreateProcessAsUserA(
    token: HANDLE,
    app: LPCSTR,
    cmd: LPSTR,
    pa: LPVOID,
    ta: LPVOID,
    inherit: BOOL,
    flags: u32,
    env: LPVOID,
    cwd: LPCSTR,
    startup: LPVOID,
    info: LPVOID,
) -> BOOL {
    CreateProcessInternalA(
        token,
        app,
        cmd,
        pa,
        ta,
        inherit,
        flags,
        env,
        cwd,
        startup,
        info,
        null_mut(),
    )
}

pub unsafe extern "win64" fn FatalExit(code: i32) -> ! {
    ExitProcess(code as u32)
}

static WAIT_INPUT_IDLE: AtomicUsize = AtomicUsize::new(0);

pub unsafe extern "win64" fn RegisterWaitForInputIdle(callback: LPCVOID) {
    if callback.is_null() || threadpool::valid_callback(callback as usize) {
        WAIT_INPUT_IDLE.store(callback as usize, Ordering::Release);
    } else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    }
}

// Use CreateProcessA's guest image checks and trusted runner path. Do not
// fall back to a host shell even for command lines containing metacharacters.
unsafe fn legacy_start(app: LPCSTR, mut cmd: Vec<u8>, env: LPVOID, show: Option<u16>) -> u32 {
    let mut startup = [0u8; 104];
    let mut info = [0u8; 24];
    startup[..4].copy_from_slice(&104u32.to_le_bytes());
    if let Some(mode) = show {
        startup[60..64].copy_from_slice(&1u32.to_le_bytes()); // STARTF_USESHOWWINDOW
        startup[64..66].copy_from_slice(&mode.to_le_bytes());
    }
    cmd.push(0);
    if CreateProcessA(
        app,
        cmd.as_mut_ptr(),
        null_mut(),
        null_mut(),
        FALSE,
        0,
        env,
        null(),
        startup.as_mut_ptr().cast(),
        info.as_mut_ptr().cast(),
    ) == FALSE
    {
        let error = crate::teb::last_error();
        return if error >= 32 { 11 } else { error };
    }
    let child = info.as_ptr().cast::<HANDLE>().read_unaligned();
    let thread = info.as_ptr().add(8).cast::<HANDLE>().read_unaligned();
    let callback = WAIT_INPUT_IDLE.load(Ordering::Acquire);
    if threadpool::valid_callback(callback) {
        crate::call_guest8(callback, child as u64, 30_000, 0, 0, 0, 0, 0, 0);
    }
    threads::CloseHandle(thread);
    threads::CloseHandle(child);
    33
}

pub unsafe extern "win64" fn WinExec(cmd: LPCSTR, show: u32) -> u32 {
    let Ok(cmd) = guest::ansi(cmd, 32768) else {
        return 11; // ERROR_BAD_FORMAT
    };
    if cmd.is_empty() {
        return err::ERROR_FILE_NOT_FOUND;
    }
    legacy_start(null(), cmd, null_mut(), Some(show as u16))
}

pub unsafe extern "win64" fn LoadModule(name: LPCSTR, params: LPVOID) -> u32 {
    if name.is_null() {
        return err::ERROR_FILE_NOT_FOUND;
    }
    let Ok(mut name) = guest::ansi(name, 32768) else {
        return 11;
    };
    name.push(0);
    let mut file = [0u8; 260];
    let mut len = 0;
    for ext in [b".exe\0".as_ptr(), null()] {
        len = file::SearchPathA(
            null(),
            name.as_ptr(),
            ext,
            file.len() as u32,
            file.as_mut_ptr(),
            null_mut(),
        );
        if len != 0 {
            break;
        }
    }
    if len == 0 {
        return crate::teb::last_error();
    }
    if len as usize >= file.len() {
        return 11;
    }
    // LOADPARMS32 on Win64 contains three pointers and a reserved DWORD.
    let Ok(block) = guest::read::<28>(params.cast()) else {
        return 11;
    };
    let env = block.as_ptr().cast::<LPVOID>().read_unaligned();
    let args = block.as_ptr().add(8).cast::<LPCSTR>().read_unaligned();
    let show = block.as_ptr().add(16).cast::<LPCSTR>().read_unaligned();
    if block[24..] != [0; 4] {
        return 11;
    }
    let mode = if show.is_null() {
        None
    } else {
        let Ok(raw) = guest::read::<4>(show) else {
            return 11;
        };
        Some(u16::from_le_bytes([raw[2], raw[3]]))
    };
    let Ok([n]) = guest::read::<1>(args) else {
        return 11;
    };
    let tail = args.wrapping_add(1);
    let mut cmd = file[..len as usize].to_vec();
    cmd.push(b' ');
    let offset = cmd.len();
    cmd.resize(offset + n as usize, 0);
    if !memory::guest_io_accessible(tail as usize, n as usize, false)
        || memory::read_guest_io_bytes(tail, &mut cmd[offset..]).is_err()
    {
        return 11;
    }
    legacy_start(file.as_ptr(), cmd, env, mode)
}

pub unsafe extern "win64" fn Toolhelp32ReadProcessMemory(
    pid: u32,
    base: LPCVOID,
    buf: LPVOID,
    size: usize,
    bytes_read: *mut usize,
) -> BOOL {
    let process = if pid == 0 {
        GetCurrentProcess()
    } else {
        OpenProcess(0x10, FALSE, pid)
    };
    if process.is_null() {
        return FALSE;
    }
    let result = if (!bytes_read.is_null()
        && memory::inaccessible(bytes_read as usize, 8, true).is_some())
        || (size != 0 && memory::inaccessible(buf as usize, size, true).is_some())
    {
        guest::fail(err::ERROR_NOACCESS)
    } else {
        memory::ReadProcessMemory(process, base, buf, size, bytes_read)
    };
    if pid != 0 {
        let last = crate::teb::last_error();
        threads::CloseHandle(process);
        crate::teb::set_last_error(last);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TRUE;

    #[test]
    fn toolhelp_reads_only_the_guest_and_preserves_count_for_unknown_pid() {
        unsafe {
            let mut out = [0x77u8; 14];
            let count = out.as_mut_ptr().add(5).cast();
            let data = [3u8, 4, 5];
            for pid in [0, super::super::GetCurrentProcessId()] {
                assert_eq!(
                    Toolhelp32ReadProcessMemory(
                        pid,
                        data.as_ptr().cast(),
                        out.as_mut_ptr().add(1).cast(),
                        3,
                        count
                    ),
                    TRUE
                );
                assert_eq!(count.read_unaligned(), 3);
                assert_eq!(&out[..5], &[0x77, 3, 4, 5, 0x77]);
            }
            assert_eq!(
                Toolhelp32ReadProcessMemory(u32::MAX, null(), null_mut(), 1, count),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(count.read_unaligned(), 3);
            assert_eq!(out[13], 0x77);
        }
    }

    #[test]
    fn creation_rejects_foreign_identity_and_unsupported_token_output_before_launch() {
        unsafe {
            let mut info = [0x55u8; 24];
            let mut startup = [0u8; 104];
            let si = startup.as_mut_ptr().cast();
            let pi = info.as_mut_ptr().cast();
            let mut output = 23usize as HANDLE;
            assert_eq!(
                CreateProcessAsUserA(
                    5usize as HANDLE,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    FALSE,
                    0,
                    null_mut(),
                    null(),
                    si,
                    pi
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                CreateProcessInternalW(
                    null_mut(),
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    FALSE,
                    0,
                    null_mut(),
                    null(),
                    si,
                    pi,
                    &mut output
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(output as usize, 23);
            assert_eq!(info, [0x55; 24]);
            assert_eq!(LoadModule(null(), null_mut()), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(WinExec(b"\0".as_ptr(), 0), err::ERROR_FILE_NOT_FOUND);
        }
    }
}
