//! Guest process and DLL operations. All executable lookup and creation goes
//! through the Windows drive map and the runtime's PE-only CreateProcessW.
//!
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{process,misc,errno}.c and
//! include/msvcrt/{process,corecrt_wprocess}.h. Copyright 1996, 1998 Marcus
//! Meissner, 1996 Jukka Iivonen, 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths,
//! 2007 Hans Leidekker. SPDX-License-Identifier: LGPL-2.1-or-later
//! See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

use super::{errno, runtime};
use crate::kernel32::{file, memory, module, process, threads, time};
use crate::strings::to_wide_z;
use crate::types::{err, HANDLE, HMODULE, INFINITE, TRUE, WAIT_OBJECT_0};
use crate::va::win64_varargs_thunk;
use std::{ffi::c_void, ptr};

// Mirror the CRT's two independent thread-local error slots. The additional
// Windows loader errors for invalid PE images map to ENOEXEC for _spawn.
pub(crate) fn dosmaperr(code: u32) {
    use errno::*;
    let value = match code {
        5 | 12 | 16 | 32 | 33 | 65 | 82 | 83 | 108 | 132 | 158 | 167 => EACCES,
        2 | 3 | 15 | 18 | 53 | 67 | 161 | 206 => ENOENT,
        1117 => EIO,
        11 | 188..=202 | 216 => ENOEXEC,
        6 => EBADF,
        7..=9 | 14 | 1816 => ENOMEM,
        170 => EBUSY,
        80 | 183 => EEXIST,
        1200 => ENODEV,
        4 => EMFILE,
        112 => ENOSPC,
        109 => EPIPE,
        1131 => EDEADLK,
        145 => ENOTEMPTY,
        10 => E2BIG,
        128 | 129 => ECHILD,
        89 | 164 | 215 => EAGAIN,
        _ => EINVAL,
    };
    unsafe { _set_doserrno(code) };
    set(value);
}

pub unsafe extern "win64" fn _seterrormode(mode: i32) {
    // SetErrorMode is process-wide, distinct from the CRT's _set_error_mode.
    process::SetErrorMode(mode as u32);
}

pub unsafe extern "win64" fn _sleep(milliseconds: u32) {
    time::Sleep(milliseconds.max(1));
}

pub unsafe extern "win64" fn _loaddll(name: *const u8) -> isize {
    if crate::try_loader().is_none() && !name.is_null() {
        crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
        return 0;
    }
    module::LoadLibraryA(name) as isize
}

pub unsafe extern "win64" fn _unloaddll(dll: isize) -> i32 {
    if crate::try_loader().is_none() {
        crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
    } else if module::FreeLibrary(dll as HMODULE) != 0 {
        return 0;
    }
    let error = crate::teb::last_error();
    dosmaperr(error);
    error as i32
}

pub unsafe extern "win64" fn _getdllprocaddr(
    dll: isize,
    name: *const u8,
    ordinal: i32,
) -> *const c_void {
    let proc = if !name.is_null() {
        if ordinal != -1 {
            return ptr::null();
        }
        name
    } else if let Ok(id) = u16::try_from(ordinal) {
        id as usize as *const u8
    } else {
        return ptr::null();
    };
    if crate::try_loader().is_none() {
        crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
        return ptr::null();
    }
    // The loader returns a guest-callable PE thunk, not a raw host function.
    module::GetProcAddress(dll as HMODULE, proc)
}

const P_WAIT: i32 = 0;
const P_NOWAIT: i32 = 1;
const P_OVERLAY: i32 = 2;
const P_NOWAITO: i32 = 3;
const P_DETACH: i32 = 4;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x400;
const DETACHED_PROCESS: u32 = 0x8;
const STARTF_USESTDHANDLES: u32 = 0x100;
const MAX_UNITS: usize = 32_767;

// Microsoft Learn, _cwait: consume the process handle even when no output
// is requested. Never wait on the caller's pseudo process/thread handles.
unsafe fn wait_for_exit(handle: HANDLE) -> Result<u32, u32> {
    if handle == crate::handles::CURRENT_PROCESS || handle == crate::handles::CURRENT_THREAD {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if crate::handles::get_as::<process::ChildProcessObj>(handle).is_none() {
        // Avoid consuming an unrelated event or waiting on self.
        if crate::handles::get_as::<process::ProcessObj>(handle).is_some() {
            threads::CloseHandle(handle);
        }
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let mut code = 0u32;
    let result = if threads::WaitForSingleObject(handle, INFINITE) == WAIT_OBJECT_0
        && process::GetExitCodeProcess(handle, &mut code) != 0
    {
        Ok(code)
    } else {
        Err(crate::teb::last_error())
    };
    threads::CloseHandle(handle);
    result
}

pub unsafe extern "win64" fn _cwait(status: *mut i32, handle: isize, _action: i32) -> isize {
    let result = wait_for_exit(handle as HANDLE);
    if !status.is_null() {
        status.write_unaligned(result.map_or(-1, |code| code as i32));
    }
    match result {
        Ok(_) => handle,
        Err(error) => {
            errno::_set_doserrno(error);
            errno::set(errno::ECHILD);
            -1
        }
    }
}

fn fail(error: i32) -> isize {
    errno::set(error);
    -1
}

fn bad_argument(invalid: fn(&str)) -> isize {
    errno::set(errno::EINVAL);
    invalid("_spawn: invalid name or argument vector");
    -1
}

// Snapshot the exact bytes on both sides of a guest page boundary. A
// neighboring 4 KiB guard can make host dereferences of valid strings fault.
fn argument_bytes<const WIDTH: usize>(addr: usize, capacity: usize) -> Result<Vec<u8>, i32> {
    memory::read_terminated_bytes::<WIDTH>(addr, capacity).map_err(|code| match code {
        err::ERROR_INSUFFICIENT_BUFFER => errno::E2BIG,
        err::ERROR_NOT_ENOUGH_MEMORY => errno::ENOMEM,
        _ => errno::EFAULT,
    })
}

// Bounds include the terminating NUL. The runtime uses UTF-8 as its narrow
// Windows code page. Reject malformed input rather than running a command
// after a lossy character substitution.
fn units<T>(value: *const T, capacity: usize) -> Result<Vec<u16>, i32> {
    if capacity == 0 {
        return Err(errno::E2BIG);
    }
    let text: Vec<u16> = if std::mem::size_of::<T>() == 1 {
        let bytes = argument_bytes::<1>(value as usize, capacity * 3)?;
        std::str::from_utf8(&bytes)
            .map_err(|_| errno::EILSEQ)?
            .encode_utf16()
            .collect()
    } else {
        let bytes = argument_bytes::<2>(value as usize, capacity)?;
        let text: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        if char::decode_utf16(text.iter().copied()).any(|unit| unit.is_err()) {
            return Err(errno::EILSEQ);
        }
        text
    };
    if text.len() >= capacity {
        return Err(errno::E2BIG);
    }
    Ok(text)
}

pub(super) fn path_string<T>(value: *const T) -> Result<String, i32> {
    String::from_utf16(&units(value, MAX_UNITS)?).map_err(|_| errno::EILSEQ)
}

// A vector slot can itself be unaligned or span two differently protected
// pages. Snapshot the pointer, including the final NULL, before following it.
fn vector_slot<T>(entries: *const *const T, index: usize) -> Result<*const T, i32> {
    let mut bytes = [0u8; std::mem::size_of::<usize>()];
    let offset = index.checked_mul(bytes.len()).ok_or(errno::EFAULT)?;
    let addr = (entries as usize)
        .checked_add(offset)
        .ok_or(errno::EFAULT)?;
    let mut used = 0;
    while used < bytes.len() {
        let start = addr.checked_add(used).ok_or(errno::EFAULT)?;
        let copied = memory::string_page_prefix(start, &mut bytes[used..]);
        if copied == 0 {
            return Err(errno::EFAULT);
        }
        used += copied;
    }
    Ok(usize::from_le_bytes(bytes) as *const T)
}

// _spawn concatenates the strings literally. Quoting an argument with
// embedded spaces is the caller's responsibility. An environment is a
// sequence of NUL-terminated strings followed by an additional NUL.
fn pack<T>(
    entries: *const *const T,
    available: usize,
    environment: bool,
) -> Result<(Vec<u16>, usize), i32> {
    if entries.is_null() {
        return Err(errno::EINVAL);
    }
    let mut packed = Vec::new();
    for index in 0..available.min(MAX_UNITS + 1) {
        let item = vector_slot(entries, index)?;
        if item.is_null() {
            if environment {
                if packed.is_empty() {
                    packed.push(0);
                }
                packed.push(0);
            } else if let Some(last) = packed.last_mut() {
                *last = 0;
            } else {
                return Err(errno::EINVAL);
            }
            return Ok((packed, index + 1));
        }
        let cap = MAX_UNITS - packed.len() - usize::from(environment);
        let part = units(item, cap)?;
        if index == 0 && !environment && part.is_empty() {
            return Err(errno::EINVAL);
        }
        packed.extend_from_slice(&part);
        packed.push(if environment { 0 } else { b' ' as u16 });
    }
    Err(errno::E2BIG)
}

// Probe the requested path first. A dot on the last component suppresses
// extension search; a trailing dot explicitly requests no extension.
// PATH applies only to unqualified names and only to the 'p' entry points.
fn resolve_image(name: &str, use_path: bool) -> Result<String, u32> {
    let leaf = name.rsplit(['\\', '/', ':']).next().unwrap_or("");
    if leaf.is_empty() || matches!(leaf, "." | "..") {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    let extension = leaf.contains('.');
    let bare = name.strip_suffix('.').unwrap_or(name);
    let probe = |candidate: &str| -> Result<Option<String>, u32> {
        let absolute = crate::path::absolute(candidate);
        if let Some(host) = crate::path::to_host(&absolute) {
            if host.is_file() {
                if crate::path::is_protected_host_write(&host) {
                    return Err(err::ERROR_ACCESS_DENIED);
                }
                return Ok(Some(absolute));
            }
        }
        Ok(None)
    };
    let try_dir = |base: &str| -> Result<Option<String>, u32> {
        if let Some(hit) = probe(base)? {
            return Ok(Some(hit));
        }
        if !extension {
            for suffix in [".com", ".exe", ".bat", ".cmd"] {
                if let Some(hit) = probe(&format!("{base}{suffix}"))? {
                    return Ok(Some(hit));
                }
            }
        }
        Ok(None)
    };
    if let Some(hit) = try_dir(bare)? {
        return Ok(hit);
    }
    if use_path && !name.contains(['\\', '/', ':']) {
        if let Some(paths) = runtime::getenv_string("PATH") {
            for directory in super::env::search_directories(&paths) {
                if let Some(hit) = try_dir(&format!("{directory}{bare}"))? {
                    return Ok(hit);
                }
            }
        }
    }
    Err(err::ERROR_FILE_NOT_FOUND)
}

unsafe fn launch(
    mode: i32,
    image: &str,
    command: &mut [u16],
    environment: Option<&mut [u16]>,
) -> isize {
    let mut startup = [0u8; 104]; // STARTUPINFOW, x64
    let mut info = [0u8; 24]; // PROCESS_INFORMATION, x64
    startup[..4].copy_from_slice(&104u32.to_le_bytes());
    let mut flags = CREATE_UNICODE_ENVIRONMENT;
    if mode == P_DETACH {
        // Null standard handles select the runtime's DevNull child targets.
        flags |= DETACHED_PROCESS;
        startup[60..64].copy_from_slice(&STARTF_USESTDHANDLES.to_le_bytes());
    } else {
        let std_handles = [
            file::std_handle(0),
            file::std_handle(1),
            file::std_handle(2),
        ];
        if std_handles.iter().enumerate().any(|(fd, &handle)| {
            file::file_fd_and_kind(handle).map(|(raw_fd, _)| raw_fd) != Some(fd as i32)
        }) {
            startup[60..64].copy_from_slice(&STARTF_USESTDHANDLES.to_le_bytes());
            startup[80..]
                .as_mut_ptr()
                .cast::<[HANDLE; 3]>()
                .write_unaligned(std_handles);
        }
    }
    let application = to_wide_z(image);
    let ok = process::CreateProcessW(
        application.as_ptr(),
        command.as_mut_ptr(),
        ptr::null_mut(),
        ptr::null_mut(),
        TRUE,
        flags,
        environment.map_or(ptr::null_mut(), |rows| rows.as_mut_ptr().cast()),
        ptr::null(),
        startup.as_mut_ptr().cast(),
        info.as_mut_ptr().cast(),
    );
    if ok == 0 {
        dosmaperr(crate::teb::last_error());
        return -1;
    }
    let child = info.as_ptr().cast::<HANDLE>().read_unaligned();
    let thread = info.as_ptr().add(8).cast::<HANDLE>().read_unaligned();
    threads::CloseHandle(thread);
    match mode {
        P_WAIT => match wait_for_exit(child) {
            Ok(code) => code as isize,
            Err(error) => {
                dosmaperr(error);
                -1
            }
        },
        P_NOWAIT | P_NOWAITO => child as isize,
        P_DETACH => {
            threads::CloseHandle(child);
            0
        }
        P_OVERLAY => {
            threads::CloseHandle(child);
            runtime::_exit(0)
        }
        _ => unreachable!("mode is validated before CreateProcessW"),
    }
}

// Both the vector and variadic forms marshal to one checked representation.
// In an 'le' / 'lpe' call envp occupies the slot AFTER the null arg terminator.
pub(crate) unsafe fn spawn_with_invalid<T>(
    mode: i32,
    name: *const T,
    argv: *const *const T,
    available: usize,
    mut envp: *const *const T,
    env_after_argv: bool,
    use_path: bool,
    invalid: fn(&str),
) -> isize {
    if !(P_WAIT..=P_DETACH).contains(&mode) {
        return fail(errno::EINVAL);
    }
    if name.is_null() || argv.is_null() {
        return bad_argument(invalid);
    }
    let file = match path_string(name) {
        Ok(s) if s.is_empty() => return bad_argument(invalid),
        Ok(file) => file,
        Err(e) => return fail(e),
    };
    let (mut command, slots) = match pack(argv, available, false) {
        Ok(c) => c,
        Err(errno::EINVAL) => return bad_argument(invalid),
        Err(e) => return fail(e),
    };
    if env_after_argv {
        if slots >= available {
            return fail(errno::E2BIG);
        }
        envp = match vector_slot(argv, slots) {
            Ok(p) => p.cast(),
            Err(e) => return fail(e),
        };
    }
    let mut environment = if envp.is_null() {
        None
    } else {
        match pack(envp, MAX_UNITS + 1, true) {
            Ok((rows, _)) => Some(rows),
            Err(e) => return fail(e),
        }
    };
    match resolve_image(&file, use_path) {
        Ok(image) => launch(mode, &image, &mut command, environment.as_deref_mut()),
        Err(error) => {
            dosmaperr(error);
            -1
        }
    }
}

macro_rules! vector_pair {
    ($unit:ty, $search:expr, $spawn:ident, $spawne:ident, $exec:ident, $exece:ident) => {
        pub unsafe extern "win64" fn $spawn(
            mode: i32,
            name: *const $unit,
            argv: *const *const $unit,
        ) -> isize {
            $spawne(mode, name, argv, ptr::null())
        }
        pub unsafe extern "win64" fn $spawne(
            mode: i32,
            name: *const $unit,
            argv: *const *const $unit,
            envp: *const *const $unit,
        ) -> isize {
            spawn_with_invalid(
                mode,
                name,
                argv,
                MAX_UNITS + 1,
                envp,
                false,
                $search,
                runtime::invalid_parameter,
            )
        }
        pub unsafe extern "win64" fn $exec(name: *const $unit, argv: *const *const $unit) -> isize {
            $spawn(P_OVERLAY, name, argv)
        }
        pub unsafe extern "win64" fn $exece(
            name: *const $unit,
            argv: *const *const $unit,
            envp: *const *const $unit,
        ) -> isize {
            $spawne(P_OVERLAY, name, argv, envp)
        }
    };
}

// @exports _spawnv _spawnve _spawnvp _spawnvpe _wspawnv _wspawnve _wspawnvp _wspawnvpe
// @exports _execv _execve _execvp _execvpe _wexecv _wexecve _wexecvp _wexecvpe
vector_pair!(u8, false, _spawnv, _spawnve, _execv, _execve);
vector_pair!(u8, true, _spawnvp, _spawnvpe, _execvp, _execvpe);
vector_pair!(u16, false, _wspawnv, _wspawnve, _wexecv, _wexecve);
vector_pair!(u16, true, _wspawnvp, _wspawnvpe, _wexecvp, _wexecvpe);

pub(crate) unsafe fn list_with_invalid<T>(
    args: *const u64,
    overlay: bool,
    search: bool,
    env: bool,
    invalid: fn(&str),
) -> isize {
    // x64 runs the native naked thunk. The translated arm64 thunk either
    // homes the register arguments into guest shadow space or provides a
    // 12-slot local array for direct native callers.
    #[cfg(target_arch = "x86_64")]
    let slots = MAX_UNITS + 4;
    #[cfg(not(target_arch = "x86_64"))]
    let slots = {
        let (lo, hi) = crate::incoming_rsp();
        if lo != 0 && lo == args as u64 {
            (hi.saturating_sub(lo) / 8) as usize
        } else {
            12
        }
    };
    let start = if overlay { 1 } else { 2 };
    if slots <= start {
        return fail(errno::E2BIG);
    }
    let mode = if overlay {
        P_OVERLAY
    } else {
        args.read_unaligned() as i32
    };
    let name = args.add(start - 1).read_unaligned() as *const T;
    spawn_with_invalid(
        mode,
        name,
        args.add(start).cast(),
        slots - start,
        ptr::null(),
        env,
        search,
        invalid,
    )
}

macro_rules! list_impl {
    ($name:ident, $unit:ty, $overlay:expr, $search:expr, $env:expr) => {
        unsafe extern "win64" fn $name(args: *const u64) -> isize {
            list_with_invalid::<$unit>(args, $overlay, $search, $env, runtime::invalid_parameter)
        }
    };
}
list_impl!(spawnl, u8, false, false, false);
list_impl!(spawnle, u8, false, false, true);
list_impl!(spawnlp, u8, false, true, false);
list_impl!(spawnlpe, u8, false, true, true);
list_impl!(wspawnl, u16, false, false, false);
list_impl!(wspawnle, u16, false, false, true);
list_impl!(wspawnlp, u16, false, true, false);
list_impl!(wspawnlpe, u16, false, true, true);
list_impl!(execl, u8, true, false, false);
list_impl!(execle, u8, true, false, true);
list_impl!(execlp, u8, true, true, false);
list_impl!(execlpe, u8, true, true, true);
list_impl!(wexecl, u16, true, false, false);
list_impl!(wexecle, u16, true, false, true);
list_impl!(wexeclp, u16, true, true, false);
list_impl!(wexeclpe, u16, true, true, true);

win64_varargs_thunk!(_spawnl => spawnl, isize);
win64_varargs_thunk!(_spawnle => spawnle, isize);
win64_varargs_thunk!(_spawnlp => spawnlp, isize);
win64_varargs_thunk!(_spawnlpe => spawnlpe, isize);
win64_varargs_thunk!(_wspawnl => wspawnl, isize);
win64_varargs_thunk!(_wspawnle => wspawnle, isize);
win64_varargs_thunk!(_wspawnlp => wspawnlp, isize);
win64_varargs_thunk!(_wspawnlpe => wspawnlpe, isize);
win64_varargs_thunk!(_execl => execl, isize);
win64_varargs_thunk!(_execle => execle, isize);
win64_varargs_thunk!(_execlp => execlp, isize);
win64_varargs_thunk!(_execlpe => execlpe, isize);
win64_varargs_thunk!(_wexecl => wexecl, isize);
win64_varargs_thunk!(_wexecle => wexecle, isize);
win64_varargs_thunk!(_wexeclp => wexeclp, isize);
win64_varargs_thunk!(_wexeclpe => wexeclpe, isize);

pub unsafe extern "win64" fn _wsystem(command: *const u16) -> i32 {
    run_system(command)
}

pub(super) unsafe fn run_system<T>(command: *const T) -> i32 {
    super::stdio::flush_all();
    let interpreter = runtime::resolve_comspec();
    if command.is_null() {
        return i32::from(interpreter.is_some());
    }
    let text = match units(command, MAX_UNITS) {
        Ok(t) => t,
        Err(e) => return fail(e) as i32,
    };
    let Some(interpreter) = interpreter else {
        return fail(errno::ENOENT) as i32;
    };
    let mut cmdline: Vec<u16> = format!("\"{interpreter}\" /c ").encode_utf16().collect();
    if cmdline.len() + text.len() >= MAX_UNITS {
        return fail(errno::E2BIG) as i32;
    }
    cmdline.extend_from_slice(&text);
    cmdline.push(0);
    launch(P_WAIT, &interpreter, &mut cmdline, None) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SavedErrors(i32, u32, u32);
    impl SavedErrors {
        unsafe fn save() -> Self {
            Self(
                errno::get(),
                errno::__doserrno().read(),
                crate::teb::last_error(),
            )
        }
    }
    impl Drop for SavedErrors {
        fn drop(&mut self) {
            errno::set(self.0);
            unsafe {
                errno::_set_doserrno(self.1);
            }
            crate::teb::set_last_error(self.2);
        }
    }

    #[test]
    fn pack_preserves_quotes_and_distinguishes_empty_environment() {
        unsafe {
            let mut raw = [0xa5; 1 + 4 * 8];
            let argv = raw.as_mut_ptr().add(1).cast::<*const u8>();
            argv.write_unaligned(b"tool\0".as_ptr());
            argv.add(1).write_unaligned(b"\"a b\"\0".as_ptr());
            argv.add(2).write_unaligned("€\0".as_ptr());
            argv.add(3).write_unaligned(ptr::null());
            assert_eq!(pack(argv, 4, false), Ok((to_wide_z("tool \"a b\" €"), 4)));
            assert_eq!(pack(argv, 3, false), Err(errno::E2BIG));
            assert_eq!(pack(argv.add(3), 1, false), Err(errno::EINVAL));
            assert_eq!(pack(argv.add(3), 1, true), Ok((vec![0, 0], 1)));
            assert_eq!(pack::<u16>(ptr::null(), 0, true), Err(errno::EINVAL));
            let mut unaligned = [0u8; 9];
            let wide = unaligned.as_mut_ptr().add(1).cast::<u16>();
            for (i, unit) in "k=€\0".encode_utf16().enumerate() {
                wide.add(i).write_unaligned(unit);
            }
            let env = [wide as *const u16, ptr::null()];
            assert_eq!(pack(env.as_ptr(), 2, true), Ok((to_wide_z("k=€\0"), 2)));
            assert_eq!(units(wide, 3), Err(errno::E2BIG));
            assert_eq!(units(wide, 4), Ok(vec![107, 61, 0x20ac]));
            assert_eq!(units(b"\xff\0".as_ptr(), 8), Err(errno::EILSEQ));
            let max = vec![b'a' as u16; MAX_UNITS];
            let long = [max.as_ptr(), ptr::null()];
            assert_eq!(pack(long.as_ptr(), 2, false), Err(errno::E2BIG));
        }
    }

    #[test]
    fn process_vectors_observe_guest_guards_without_consuming_them() {
        use memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_GUARD, PAGE_READWRITE};
        let damaged = [0xd800u16, 0];
        assert_eq!(units(damaged.as_ptr(), 2), Err(errno::EILSEQ));
        assert_eq!(
            vector_slot::<u8>(usize::MAX as *const _, 1),
            Err(errno::EFAULT)
        );
        unsafe {
            let _saved = SavedErrors::save();
            let base = memory::VirtualAlloc(
                ptr::null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!base.is_null());
            let edge = base.add(0x2000);
            let arg = edge.sub(4);
            arg.copy_from_nonoverlapping(b"app\0".as_ptr(), 4);
            let raw = base.add(0xffd).cast::<*const u8>();
            raw.write_unaligned(arg);
            raw.add(1).write_unaligned(ptr::null());
            let wide = edge.sub(9).cast::<u16>();
            wide.write_unaligned(0x03a9);
            wide.add(1).write_unaligned(0);
            let mut old = 0;
            let guard = PAGE_READWRITE | PAGE_GUARD;
            assert_eq!(
                memory::VirtualProtect(edge.cast(), 0x1000, guard, &mut old),
                TRUE
            );
            assert_eq!(pack(raw, 2, false), Ok((to_wide_z("app"), 2)));
            assert_eq!(units(wide, 2), Ok(vec![0x03a9]));
            assert_eq!(units(edge.sub(1).cast::<u16>(), 1), Err(errno::EFAULT));
            assert_eq!(vector_slot::<u8>(edge.sub(3).cast(), 0), Err(errno::EFAULT));
            assert_eq!(units(edge, 4), Err(errno::EFAULT));
            assert_eq!(memory::query(edge as usize).unwrap().protect, guard);
            assert_eq!(memory::VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn cwait_consumes_child_handle_and_reports_invalid_processes() {
        unsafe {
            let _saved = SavedErrors::save();
            let wait: unsafe extern "win64" fn(*mut i32, isize, i32) -> isize =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_cwait").unwrap());
            let child = process::tests::make_test_child_handle(0xc123, r"Q:\crt-child.exe");
            {
                let process = crate::handles::get_as::<process::ChildProcessObj>(child).unwrap();
                let lock = crate::handles::wait_lock();
                *process.exit_code.get(&lock) = Some(0xa123_4567);
            }
            let mut bytes = [0xcc; 6];
            let out = bytes.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(wait(out, child as isize, 1), child as isize);
            assert_eq!(out.read_unaligned() as u32, 0xa123_4567);
            assert!(crate::handles::get_as::<process::ChildProcessObj>(child).is_none());
            for handle in [child as isize, -1, -2, 0] {
                assert_eq!(wait(out, handle, 0), -1);
                assert_eq!(out.read_unaligned(), -1);
                assert_eq!(errno::get(), errno::ECHILD);
                assert_eq!(errno::__doserrno().read(), err::ERROR_INVALID_HANDLE);
            }
            assert_eq!(bytes[0], 0xcc);
            assert_eq!(bytes[5], 0xcc);
        }
    }

    #[test]
    fn loader_and_spawn_reject_bad_inputs_before_dispatch() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static INVALID: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn invalid(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            INVALID.fetch_add(1, Ordering::Relaxed);
            0
        }
        unsafe {
            let _saved = SavedErrors::save();
            let saved = process::GetErrorMode();
            _seterrormode(0x8001);
            let effective = process::GetErrorMode();
            _seterrormode(saved as i32);
            assert_eq!(effective, 0x8001);
            crate::teb::set_last_error(0xfeed);
            assert!(_getdllprocaddr(1, b"name\0".as_ptr(), 1).is_null());
            assert!(_getdllprocaddr(1, ptr::null(), -1).is_null());
            assert!(_getdllprocaddr(1, ptr::null(), 65536).is_null());
            assert_eq!(crate::teb::last_error(), 0xfeed);
            assert_eq!(_loaddll(ptr::null()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let vector: unsafe extern "win64" fn(i32, *const u8, *const *const u8) -> isize =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_spawnvp").unwrap());
            INVALID.store(0, Ordering::Relaxed);
            let saved =
                runtime::_set_thread_local_invalid_parameter_handler(invalid as *const () as usize);
            let argv = [b"\0".as_ptr(), ptr::null()];
            let empty = vector(P_WAIT, b"file\0".as_ptr(), argv.as_ptr());
            let invalid_name = vector(P_WAIT, ptr::null(), argv.as_ptr());
            let legacy = spawn_with_invalid::<u8>(
                P_WAIT,
                ptr::null(),
                argv.as_ptr(),
                2,
                ptr::null(),
                false,
                true,
                |_| {},
            );
            runtime::_set_thread_local_invalid_parameter_handler(saved);
            assert_eq!((empty, invalid_name, legacy), (-1, -1, -1));
            assert_eq!(INVALID.load(Ordering::Relaxed), 2);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(vector(38, ptr::null(), ptr::null()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            for (code, expected) in [
                (193, errno::ENOEXEC),
                (5, errno::EACCES),
                (2, errno::ENOENT),
                (87, errno::EINVAL),
            ] {
                dosmaperr(code);
                assert_eq!(errno::get(), expected);
                assert_eq!(errno::__doserrno().read(), code);
            }
        }
    }

    #[test]
    fn search_uses_quoted_guest_path_and_explicit_extension_rules() {
        struct Directory(std::path::PathBuf, Option<String>, Option<String>);
        impl Drop for Directory {
            fn drop(&mut self) {
                runtime::update_env("PATH", self.2.as_deref());
                crate::process::set_env("PATH", self.1.as_deref());
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        const DIR: &str = r"T:\crt-spawn;bin";
        let host =
            std::env::temp_dir().join(format!("crt-spawn-{}-{}", std::process::id(), unsafe {
                libc::arc4random()
            },));
        std::fs::create_dir(&host).unwrap();
        let dir = Directory(
            host,
            crate::process::get_env("PATH"),
            runtime::getenv_string("PATH"),
        );
        let _mount = crate::path::tests::scoped_mount_for_test(DIR, &dir.0);
        runtime::update_env("PATH", Some(&format!(";;\"{DIR}\";;")));
        // A change via SetEnvironmentVariable does not update _wgetenv.
        crate::process::set_env("PATH", None);
        let name = format!("probe-{}", unsafe { libc::arc4random() });
        for ext in [".com", ".exe", ".abc.exe"] {
            std::fs::write(dir.0.join(format!("{name}{ext}")), b"fixture").unwrap();
        }
        assert_eq!(resolve_image(&name, true), Ok(format!("{DIR}\\{name}.com")));
        assert_eq!(
            resolve_image(&format!("{name}.exe"), true),
            Ok(format!("{DIR}\\{name}.exe"))
        );
        for missing in [
            format!("{name}."),
            format!("{name}.abc"),
            format!(".\\{name}"),
        ] {
            assert_eq!(
                resolve_image(&missing, true),
                Err(err::ERROR_FILE_NOT_FOUND)
            );
        }
        assert_eq!(resolve_image(&name, false), Err(err::ERROR_FILE_NOT_FOUND));
        std::fs::write(dir.0.join(&name), b"fixture").unwrap();
        assert_eq!(
            resolve_image(&format!("{name}."), true),
            Ok(format!("{DIR}\\{name}"))
        );
        let missing = to_wide_z(&format!("{DIR}\\missing.none"));
        let argv = [missing.as_ptr(), ptr::null()];
        unsafe {
            let _saved = SavedErrors::save();
            assert_eq!(_wexecv(missing.as_ptr(), argv.as_ptr()), -1);
            assert_eq!(errno::get(), errno::ENOENT);
            let args = [
                0,
                missing.as_ptr() as u64,
                missing.as_ptr() as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
            ];
            assert_eq!(wspawnlpe(args.as_ptr()), -1);
            assert_eq!(errno::__doserrno().read(), err::ERROR_FILE_NOT_FOUND);
        }
    }
}
