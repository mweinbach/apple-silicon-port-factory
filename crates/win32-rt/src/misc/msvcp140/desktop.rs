//! Binary compatibility entry points for the SRW-based MSVC 14 desktop STL.
//! The public ABI is documented in Microsoft STL stl/src/mutex.cpp,
//! xmtx.cpp, xmtx.hpp, cthread.cpp and winapisupp.cpp. Pre-14 C++ DLLs
//! have different thread and mutex implementations.

use super::{_Xtime_get_ticks, mtx_acquire, mtx_owner, MtxInternal, Xtime};
use crate::kernel32::threads::GetCurrentThreadId;
use crate::sync::{CriticalSection, InitializeCriticalSectionEx};

const TIMED_OUT: i32 = 2;
const BUSY: i32 = 3;

// Timed locks have an absolute UTC target and return _Timedout even when
// a zero-time try or a nonrecursive self-acquisition reports _Busy.
pub(in crate::misc) unsafe extern "win64" fn timed_lock(
    mtx: *mut MtxInternal,
    target: *const Xtime,
) -> i32 {
    if mtx.is_null() {
        return 4;
    }
    let ty = std::ptr::addr_of!((*mtx).ty).read_unaligned();
    let result = if target.is_null() || ty & !0x100 == 1 {
        mtx_acquire(mtx, false)
    } else {
        let time = target.read_unaligned();
        if (time.sec, time.nsec) <= (0, 0) {
            mtx_acquire(mtx, true)
        } else {
            let tid = GetCurrentThreadId();
            loop {
                let ticks = _Xtime_get_ticks();
                let now = (
                    ticks.div_euclid(10_000_000),
                    (ticks.rem_euclid(10_000_000) * 100) as i32,
                );
                if now >= (time.sec, time.nsec) {
                    break TIMED_OUT;
                }
                let result = mtx_acquire(mtx, true);
                if result != BUSY || mtx_owner(mtx, None) == tid {
                    break result;
                }
                std::thread::yield_now();
            }
        }
    };
    if result == BUSY {
        TIMED_OUT
    } else {
        result
    }
}

// _Rmtx is a CRITICAL_SECTION supplied in place by the caller. _Mtxinit
// and _Mtx_init take completely different storage and argument lists.
pub(in crate::misc) unsafe extern "win64" fn init_recursive(mtx: *mut CriticalSection) {
    InitializeCriticalSectionEx(mtx, 4000, 0);
}

// The old selector switched between XP, Vista and Windows 7 sync APIs.
// This ABI remains exported by the SRW-only STL and never changes mode.
pub(in crate::misc) unsafe extern "win64" fn set_sync_api_mode(_mode: i32) {}

// The desktop build checks neither the process token nor any package APIs.
pub(in crate::misc) unsafe extern "win64" fn is_packaged_app() -> i32 {
    0
}

pub(in crate::misc) unsafe extern "win64" fn thread_exit(result: i32) -> ! {
    crate::ucrt::runtime::_endthreadex(result as u32)
}

// The SRW-only implementation drops the obsolete diagnostic parameter.
// Use this wrapper's call site when the UCRT reports a terminal failure.
pub(in crate::misc) unsafe extern "win64" fn thread_abort(_message: *const u8) -> ! {
    crate::ucrt::runtime::abort_from(thread_abort as *const ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::{msvcp140, msvcp_win};
    use std::ptr::{addr_of, null};

    // Identical Rust functions may receive separate addresses in different
    // codegen units. Exercise the effects of each provider independently.
    fn lookup(exports: &[crate::Export], name: &str) -> *const () {
        let address = exports.iter().find(|e| e.name == name).unwrap().ptr.0;
        assert!(!address.is_null());
        address
    }

    #[test]
    fn lock_deadlines_recursion_and_mode_compatibility() {
        for exports in [msvcp140::EXTRA_EXPORTS, msvcp_win::EXTRA_EXPORTS] {
            let get = |name| lookup(exports, name);
            let mut object = [0xe5u8; 82];
            let mut clock = [0xdeu8; 18];
            unsafe {
                let set: unsafe extern "win64" fn(i32) =
                    std::mem::transmute(get("__set_stl_sync_api_mode"));
                let lock: unsafe extern "win64" fn(*mut MtxInternal, *const Xtime) -> i32 =
                    std::mem::transmute(get("_Mtx_timedlock"));
                let mtx = object.as_mut_ptr().add(1).cast::<MtxInternal>();
                let deadline = clock.as_mut_ptr().add(1).cast::<Xtime>();
                msvcp140::_Mtx_init_in_situ(mtx, 4);
                // An expired positive deadline does not attempt acquisition.
                deadline.write_unaligned(Xtime { sec: 1, nsec: 0 });
                assert_eq!(lock(mtx, deadline), TIMED_OUT);
                assert_eq!(msvcp140::_Mtx_current_owns(mtx), 0);
                deadline.write_unaligned(Xtime { sec: 0, nsec: 0 });
                assert_eq!(lock(mtx, deadline), 0);
                assert_eq!(lock(mtx, deadline), TIMED_OUT);
                assert_eq!(lock(mtx, null()), TIMED_OUT);
                deadline.write_unaligned(Xtime {
                    sec: i64::MAX,
                    nsec: 1,
                });
                assert_eq!(lock(mtx, deadline), TIMED_OUT);
                assert_eq!(addr_of!((*mtx).count).read_unaligned(), 1);
                let held = object;
                for mode in [1, 2, 3, -1, 0] {
                    set(mode);
                    assert_eq!(held, object);
                    assert_eq!(msvcp140::_Mtx_current_owns(mtx), 1);
                    assert_eq!(msvcp140::_Mtx_trylock(mtx), BUSY);
                }
                assert_eq!(msvcp140::_Mtx_unlock(mtx), 0);
                msvcp140::_Mtx_destroy_in_situ(mtx);
                msvcp140::_Mtx_init_in_situ(mtx, 0x104);
                assert_eq!(lock(mtx, deadline), 0);
                assert_eq!(lock(mtx, deadline), 0);
                assert_eq!(addr_of!((*mtx).count).read_unaligned(), 2);
                assert_eq!(msvcp140::_Mtx_unlock(mtx), 0);
                assert_eq!(msvcp140::_Mtx_current_owns(mtx), 1);
                assert_eq!(msvcp140::_Mtx_unlock(mtx), 0);
                assert_eq!(msvcp140::_Mtx_current_owns(mtx), 0);
                msvcp140::_Mtx_destroy_in_situ(mtx);
            }
            assert_eq!([object[0], object[81]], [0xe5; 2]);
            assert_eq!([clock[0], clock[17]], [0xde; 2]);
        }
    }

    #[test]
    fn old_recursive_interface_uses_in_place_critical_section() {
        for exports in [msvcp140::EXTRA_EXPORTS, msvcp_win::EXTRA_EXPORTS] {
            let get = |name| lookup(exports, name);
            let mut storage = [0x95u8; 42];
            unsafe {
                type Action = unsafe extern "win64" fn(*mut CriticalSection);
                let init: Action = std::mem::transmute(get("_Mtxinit"));
                let enter: Action = std::mem::transmute(get("_Mtxlock"));
                let leave: Action = std::mem::transmute(get("_Mtxunlock"));
                let destroy: Action = std::mem::transmute(get("_Mtxdst"));
                let mtx = storage.as_mut_ptr().add(1).cast::<CriticalSection>();
                init(mtx);
                let spin = addr_of!((*mtx).spin_count).read_unaligned();
                assert_eq!(spin, 4000);
                let count = addr_of!((*mtx).recursion_count).cast::<i32>();
                enter(mtx);
                enter(mtx);
                assert_eq!(count.read_unaligned(), 2);
                leave(mtx);
                assert_eq!(count.read_unaligned(), 1);
                leave(mtx);
                assert_eq!(count.read_unaligned(), 0);
                destroy(mtx);
            }
            assert_eq!([storage[0], storage[41]], [0x95; 2]);
        }
    }

    #[test]
    fn desktop_nls_signatures_have_no_reserved_arguments() {
        // The desktop VC14 library owns these CRT thunks. The inbox
        // provider has no corresponding declarations in its export list.
        let get = |name| {
            assert!(!msvcp_win::EXTRA_EXPORTS
                .iter()
                .any(|entry| entry.name == name));
            lookup(msvcp140::EXTRA_EXPORTS, name)
        };
        let english: Vec<u16> = "en-US\0".encode_utf16().collect();
        let first: Vec<u16> = "abcz\0".encode_utf16().collect();
        let second: Vec<u16> = "ABC\0".encode_utf16().collect();
        let mut bytes = [0xacu8; 8];
        unsafe {
            let compare: unsafe extern "win64" fn(
                *const u16,
                u32,
                *const u16,
                i32,
                *const u16,
                i32,
            ) -> i32 = std::mem::transmute(get("__crtCompareStringEx"));
            let map: unsafe extern "win64" fn(
                *const u16,
                u32,
                *const u16,
                i32,
                *mut u16,
                i32,
            ) -> i32 = std::mem::transmute(get("__crtLCMapStringEx"));
            let info: unsafe extern "win64" fn(*const u16, u32, *mut u16, i32) -> i32 =
                std::mem::transmute(get("__crtGetLocaleInfoEx"));
            assert_eq!(
                compare(english.as_ptr(), 1, first.as_ptr(), 3, second.as_ptr(), 3),
                2
            );
            let out = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(map(english.as_ptr(), 0x200, first.as_ptr(), 3, out, 3), 3);
            assert_eq!(&bytes[1..7], b"A\0B\0C\0");
            assert_eq!(info(english.as_ptr(), 0xe, out, 1), 0);
            assert_eq!(info(english.as_ptr(), 0xe, out, 2), 2);
            assert_eq!(&bytes[1..5], b".\0\0\0");
            assert_eq!([bytes[0], bytes[7]], [0xac; 2]);
        }
    }
}
