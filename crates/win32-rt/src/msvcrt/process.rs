//! Process calls for pre-140 runtimes.
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{process,errno}.c,
//! copyright 1996,1998 Marcus Meissner, 1996 Jukka Iivonen,
//! 1997,2000 Uwe Bonnes, 2000 Jon Griffiths, 2007 Hans Leidekker.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ucrt::process::{list_with_invalid, spawn_with_invalid};
use crate::va::win64_varargs_thunk;
use std::ptr;

const OVERLAY: i32 = 2;

// A pre-80 CRT must not use the UCRT's process-terminating default for bad
// parameters. Keep the actual path lookup, child handles and envp packing
// in one place. An exec variant is a spawn with _P_OVERLAY.
macro_rules! vectors {
    ($invalid:expr, $t:ty, $path:expr, $spawn:ident, $spawne:ident, $exec:ident, $exece:ident) => {
        pub(crate) unsafe extern "win64" fn $spawn(
            mode: i32,
            name: *const $t,
            argv: *const *const $t,
        ) -> isize {
            $spawne(mode, name, argv, ptr::null())
        }
        pub(crate) unsafe extern "win64" fn $spawne(
            mode: i32,
            name: *const $t,
            argv: *const *const $t,
            envp: *const *const $t,
        ) -> isize {
            spawn_with_invalid(mode, name, argv, usize::MAX, envp, false, $path, $invalid)
        }
        pub(crate) unsafe extern "win64" fn $exec(
            name: *const $t,
            argv: *const *const $t,
        ) -> isize {
            $spawn(OVERLAY, name, argv)
        }
        pub(crate) unsafe extern "win64" fn $exece(
            name: *const $t,
            argv: *const *const $t,
            envp: *const *const $t,
        ) -> isize {
            $spawne(OVERLAY, name, argv, envp)
        }
    };
}

// Win64 list arguments occupy full pointer slots. The original variadic
// stream is needed to find the envp slot after the terminating NULL.
macro_rules! list_pair {
    ($invalid:expr, $t:ty, $path:expr, $env:expr, $spawn:ident, $spawn_impl:ident, $exec:ident, $exec_impl:ident) => {
        pub(super) unsafe extern "win64" fn $spawn_impl(args: *const u64) -> isize {
            list_with_invalid::<$t>(args, false, $path, $env, $invalid)
        }
        pub(super) unsafe extern "win64" fn $exec_impl(args: *const u64) -> isize {
            list_with_invalid::<$t>(args, true, $path, $env, $invalid)
        }
        win64_varargs_thunk!($spawn => $spawn_impl, isize);
        win64_varargs_thunk!($exec => $exec_impl, isize);
    };
}

macro_rules! process_exports {
    ($invalid:expr) => {
        vectors!($invalid, u8, false, _spawnv, _spawnve, _execv, _execve);
        vectors!($invalid, u8, true, _spawnvp, _spawnvpe, _execvp, _execvpe);
        vectors!($invalid, u16, false, _wspawnv, _wspawnve, _wexecv, _wexecve);
        vectors!($invalid, u16, true, _wspawnvp, _wspawnvpe, _wexecvp, _wexecvpe);
        list_pair!($invalid, u8, false, false, _spawnl, spawnl, _execl, execl);
        list_pair!($invalid, u8, false, true, _spawnle, spawnle, _execle, execle);
        list_pair!($invalid, u8, true, false, _spawnlp, spawnlp, _execlp, execlp);
        list_pair!($invalid, u8, true, true, _spawnlpe, spawnlpe, _execlpe, execlpe);
        list_pair!($invalid, u16, false, false, _wspawnl, wspawnl, _wexecl, wexecl);
        list_pair!($invalid, u16, false, true, _wspawnle, wspawnle, _wexecle, wexecle);
        list_pair!($invalid, u16, true, false, _wspawnlp, wspawnlp, _wexeclp, wexeclp);
        list_pair!($invalid, u16, true, true, _wspawnlpe, wspawnlpe, _wexeclpe, wexeclpe);
    };
}

// The shared backend has already set EINVAL and will return -1. Before
// VC8 no invalid-parameter callback is dispatched by these APIs.
process_exports!(|_| {});

pub(crate) mod vc120 {
    use super::{list_with_invalid, ptr, spawn_with_invalid, win64_varargs_thunk, OVERLAY};
    use crate::msvcrt::compat::msvcr120_invalid_parameter;
    process_exports!(msvcr120_invalid_parameter);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::errno;

    #[test]
    fn process_vectors_and_lists_keep_ucrt_thread_handlers_separate() {
        use crate::ucrt::runtime;
        use std::sync::atomic::{AtomicU32, Ordering};
        static GLOBAL: AtomicU32 = AtomicU32::new(0);
        static TLS: AtomicU32 = AtomicU32::new(0);
        unsafe extern "win64" fn global(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            GLOBAL.fetch_add(1, Ordering::Relaxed);
            0
        }
        unsafe extern "win64" fn thread(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            TLS.fetch_add(1, Ordering::Relaxed);
            0
        }
        unsafe {
            type Spawn = unsafe extern "win64" fn(i32, *const u16, *const *const u16) -> isize;
            let spawn: Spawn =
                std::mem::transmute(crate::lookup("msvcr120.dll", "_wspawnvp").unwrap());
            GLOBAL.store(0, Ordering::Relaxed);
            TLS.store(0, Ordering::Relaxed);
            let prev_errno = errno::get();
            let prev = runtime::_set_invalid_parameter_handler(global as *const () as usize);
            let prev_tls =
                runtime::_set_thread_local_invalid_parameter_handler(thread as *const () as usize);
            let slots = [0u64; 12];
            let list_exec = vc120::execle(slots.as_ptr());
            let list_spawn = vc120::wspawnlpe(slots.as_ptr());
            let values = [
                spawn(1, ptr::null(), ptr::null()),
                list_exec,
                list_spawn,
                _spawnv(0, ptr::null(), ptr::null()),
                wexecle(slots.as_ptr()),
            ];
            let err = errno::get();
            runtime::_set_thread_local_invalid_parameter_handler(prev_tls);
            runtime::_set_invalid_parameter_handler(prev);
            errno::set(prev_errno);
            assert_eq!(values, [-1; 5]);
            assert_eq!(err, errno::EINVAL);
            assert_eq!(GLOBAL.load(Ordering::Relaxed), 3);
            assert_eq!(TLS.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn bad_legacy_input_returns_einval_without_a_default_abort() {
        unsafe {
            let saved = errno::get();
            for dll in ["msvcrt.dll", "crtdll.dll"] {
                type Spawn = unsafe extern "win64" fn(i32, *const u8, *const *const u8) -> isize;
                let spawn: Spawn = std::mem::transmute(crate::lookup(dll, "_spawnv").unwrap());
                assert_eq!(spawn(0, ptr::null(), ptr::null()), -1);
                assert_eq!(errno::get(), errno::EINVAL);
                type Exec = unsafe extern "win64" fn(
                    *const u8,
                    *const *const u8,
                    *const *const u8,
                ) -> isize;
                let exec: Exec = std::mem::transmute(crate::lookup(dll, "_execvpe").unwrap());
                errno::set(0);
                assert_eq!(exec(b"\0".as_ptr(), ptr::null(), ptr::null()), -1);
                assert_eq!(errno::get(), errno::EINVAL);
            }
            let no_name = [0u64; 12];
            assert_eq!(wexecle(no_name.as_ptr()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            errno::set(saved);
        }
    }

    #[test]
    fn checked_legacy_process_lists_and_odd_vectors_report_missing_guest_image() {
        unsafe {
            let saved = errno::get();
            let mut dos_saved = 0;
            errno::_get_doserrno(&mut dos_saved);
            let file = b"C:\\.\0".as_ptr();
            let mut odd = [0xccu8; 18];
            let argv = odd.as_mut_ptr().add(1).cast::<*const u8>();
            argv.write_unaligned(file);
            argv.add(1).write_unaligned(ptr::null());
            assert_eq!(_spawnve(0, file, argv, ptr::null()), -1);
            assert_eq!(errno::get(), errno::ENOENT);
            assert_eq!((odd[0], odd[17]), (0xcc, 0xcc));
            let wide = file_name();
            let env = [ptr::null::<u16>()];
            let mut slots = [0u64; 12];
            slots[0] = 1u64 << 32; // _P_WAIT in the low DWORD
            slots[1] = wide.as_ptr() as u64;
            slots[2] = slots[1];
            slots[4] = env.as_ptr() as u64;
            errno::set(0);
            assert_eq!(wspawnlpe(slots.as_ptr()), -1);
            assert_eq!(errno::get(), errno::ENOENT);
            errno::_set_doserrno(dos_saved);
            errno::set(saved);
        }
    }

    fn file_name() -> Vec<u16> {
        "C:\\.\0".encode_utf16().collect()
    }
}
