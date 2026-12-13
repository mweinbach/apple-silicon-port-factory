//! Pre-UCRT C++ allocation and Win64 allocation markers.
//! Operator-new behavior adapted from Wine 12.0-rc2 dlls/msvcrt/heap.c,
//! copyright 2000 Jon Griffiths, LGPL-2.1-or-later.

use crate::ucrt::runtime;
use std::ffi::c_void;

// The *global* ?set_new_handler@@YAP6AXXZP6AXXZ@Z export in the
// MSVCRT and VC8–12 Wine specs routes to dlls/msvcrt/heap.c's compatibility
// reset. A void(void) callback cannot serve as the sized int(size_t)
// handler. Clear the actual allocation callback and return NULL even when
// a non-null global callback was supplied.
pub(crate) unsafe extern "win64" fn reset_new_handler(handler: usize) -> usize {
    runtime::_set_new_handler(0);
    if handler != 0 {
        log::warn!(
            "legacy set_new_handler cleared _set_new_handler without installing the void callback"
        );
    }
    0
}

// The unversioned runtime returns NULL after the allocation handler
// declines a retry. Newer CRTs throw bad_alloc on that path. The C++ new
// handler is consulted even if malloc's _newmode flag is clear.
pub(crate) unsafe extern "win64" fn operator_new(size: usize) -> *mut c_void {
    loop {
        let ptr = crate::heap::alloc(size.max(1), false);
        if !ptr.is_null() || runtime::_callnewh(size) == 0 {
            return ptr;
        }
    }
}

pub(crate) unsafe extern "win64" fn operator_new_dbg(
    size: usize,
    _block: i32,
    _file: *const u8,
    _line: i32,
) -> *mut c_void {
    operator_new(size)
}

// Unlike the pre-80 allocator, VC8 and newer throw a typed bad_alloc
// after a declined retry. Keep this allocation path independent of malloc's
// _newmode setting, and do not invoke the handler twice per attempt.
pub(crate) unsafe extern "win64" fn vc_operator_new(size: usize) -> *mut c_void {
    let memory = operator_new(size);
    if memory.is_null() {
        crate::ucrt::cxx::throw_bad_alloc();
    }
    memory
}

pub(crate) unsafe extern "win64" fn vc_operator_new_dbg(
    size: usize,
    _block: i32,
    _file: *const u8,
    _line: i32,
) -> *mut c_void {
    vc_operator_new(size)
}

// Release CRT placement deletes paired with the debug-argument operator
// new/new[] entry points. The extra arguments are bookkeeping only and
// never refer to the allocation itself.
pub(crate) unsafe extern "win64" fn vc_operator_delete_dbg(
    memory: *mut c_void,
    _block: i32,
    _file: *const u8,
    _line: i32,
) {
    crate::ucrt::heap::free(memory);
}

// Win64 _malloca reserves 16 bytes, with the marker at the beginning of
// the prefix (MinGW-w64 malloc.h and Microsoft Learn _freea). The stack
// variant requires no deallocation and foreign markers are never freed.
pub(crate) unsafe extern "win64" fn _freea(memory: *mut c_void) {
    if memory.is_null() {
        return;
    }
    let prefix = memory.cast::<u8>().sub(16);
    match prefix.cast::<u32>().read_unaligned() {
        0xdddd => crate::ucrt::heap::free(prefix.cast()),
        0xcccc => {}
        _ => log::warn!("_freea called with an unrecognized _malloca marker"),
    }
}

// VC8 through VC12 store the maximum individual wait (milliseconds) per
// loaded CRT. Only internal *_crt allocations honor it. In the default
// configuration those functions preserve Wine's direct allocator behavior.
static MAX_WAIT: [std::sync::atomic::AtomicU32; 5] =
    [const { std::sync::atomic::AtomicU32::new(0) }; 5];

pub(crate) unsafe extern "win64" fn set_max_wait<const SLOT: usize>(wait: u32) -> u32 {
    MAX_WAIT[SLOT].swap(wait, std::sync::atomic::Ordering::AcqRel)
}

fn retry_crt(
    max_wait: &std::sync::atomic::AtomicU32,
    mut allocate: impl FnMut() -> *mut c_void,
    mut sleep: impl FnMut(u32),
) -> *mut c_void {
    use std::sync::atomic::Ordering;
    let mut delay = 0u32;
    loop {
        let result = allocate();
        if !result.is_null() || max_wait.load(Ordering::Acquire) == 0 {
            return result;
        }
        sleep(delay);
        let Some(next) = delay.checked_add(1000) else {
            return result;
        };
        if next > max_wait.load(Ordering::Acquire) {
            return result;
        }
        delay = next;
    }
}

fn crt_sleep(delay: u32) {
    unsafe { crate::kernel32::time::Sleep(delay) };
}

pub(crate) unsafe extern "win64" fn malloc_crt<const SLOT: usize>(size: usize) -> *mut c_void {
    retry_crt(
        &MAX_WAIT[SLOT],
        || crate::ucrt::heap::malloc(size),
        crt_sleep,
    )
}

pub(crate) unsafe extern "win64" fn calloc_crt<const SLOT: usize>(
    count: usize,
    size: usize,
) -> *mut c_void {
    retry_crt(
        &MAX_WAIT[SLOT],
        || crate::ucrt::heap::calloc(count, size),
        crt_sleep,
    )
}

pub(crate) unsafe extern "win64" fn realloc_crt<const SLOT: usize>(
    p: *mut c_void,
    size: usize,
) -> *mut c_void {
    if size == 0 {
        // Freeing the block is a completed operation. Never retry on it.
        return crate::ucrt::heap::realloc(p, size);
    }
    retry_crt(
        &MAX_WAIT[SLOT],
        || crate::ucrt::heap::realloc(p, size),
        crt_sleep,
    )
}

pub(crate) unsafe extern "win64" fn recalloc_crt<const SLOT: usize>(
    p: *mut c_void,
    count: usize,
    size: usize,
) -> *mut c_void {
    if count == 0 || size == 0 {
        return crate::ucrt::heap::_recalloc(p, count, size);
    }
    retry_crt(
        &MAX_WAIT[SLOT],
        || crate::ucrt::heap::_recalloc(p, count, size),
        crt_sleep,
    )
}

// malloc.h declares size_t _heapused(size_t *, size_t *). The Win64 CRT
// uses the process heap and the retired heap walker returns ENOSYS with
// both outputs untouched (verified on the VC8–12 x64 release runtimes).
pub(crate) unsafe extern "win64" fn heapused(_used: *mut usize, _committed: *mut usize) -> usize {
    crate::ucrt::errno::set(crate::ucrt::errno::ENOSYS);
    0
}

pub(crate) fn set_amblksiz(slot: &std::sync::atomic::AtomicU32, size: usize) -> i32 {
    if size == 0 || size > u32::MAX as usize {
        crate::ucrt::errno::set(crate::ucrt::errno::EINVAL);
        super::compat::msvcr120_invalid_parameter("_set_amblksiz");
        return crate::ucrt::errno::EINVAL;
    }
    slot.store(size as u32, std::sync::atomic::Ordering::Release);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    unsafe fn lookup<T: Copy>(name: &str) -> T {
        let entry = crate::lookup("msvcrt.dll", name).unwrap();
        std::mem::transmute_copy(&entry)
    }

    #[test]
    fn internal_allocators_observe_dll_local_waits_and_do_not_retry_zero_resize() {
        use std::sync::atomic::AtomicU32;
        let delay = AtomicU32::new(2000);
        let mut sleeps = Vec::new();
        let mut attempts = 0;
        let result = retry_crt(
            &delay,
            || {
                attempts += 1;
                if attempts == 3 {
                    1usize as *mut c_void
                } else {
                    std::ptr::null_mut()
                }
            },
            |ms| sleeps.push(ms),
        );
        assert_eq!(result as usize, 1);
        assert_eq!(sleeps, [0, 1000]);
        sleeps.clear();
        assert!(retry_crt(&delay, std::ptr::null_mut, |ms| sleeps.push(ms)).is_null());
        assert_eq!(sleeps, [0, 1000, 2000]);
        sleeps.clear();
        delay.store(999, Ordering::Release);
        assert!(retry_crt(&delay, std::ptr::null_mut, |ms| sleeps.push(ms)).is_null());
        assert_eq!(sleeps, [0]);
        unsafe {
            let old = set_max_wait::<0>(1000);
            let other = set_max_wait::<1>(1);
            assert_eq!(set_max_wait::<1>(other), 1);
            let block = calloc_crt::<0>(4, 8);
            assert!(!block.is_null());
            assert_eq!(block.cast::<[u8; 32]>().read_unaligned(), [0; 32]);
            assert!(recalloc_crt::<0>(block, 0, 8).is_null());
            assert_eq!(set_max_wait::<0>(old), 1000);
        }
    }

    #[test]
    fn heapused_is_unavailable_on_win64_and_preserves_both_outputs() {
        unsafe {
            let old = crate::ucrt::errno::get();
            let mut used = 123;
            let mut commit = 456;
            assert_eq!(heapused(&mut used, &mut commit), 0);
            assert_eq!(
                (used, commit, crate::ucrt::errno::get()),
                (123, 456, crate::ucrt::errno::ENOSYS)
            );
            crate::ucrt::errno::set(old);
        }
    }

    #[test]
    fn operator_new_and_delete_share_the_process_heap() {
        unsafe {
            let new: unsafe extern "win64" fn(usize) -> *mut c_void = lookup("??2@YAPEAX_K@Z");
            let delete: unsafe extern "win64" fn(*mut c_void) = lookup("??3@YAXPEAX@Z");
            let array: unsafe extern "win64" fn(usize, i32, *const u8, i32) -> *mut c_void =
                lookup("??_U@YAPEAX_KHPEBDH@Z");
            let delete_array: unsafe extern "win64" fn(*mut c_void) = lookup("??_V@YAXPEAX@Z");
            let p = new(0);
            assert!(!p.is_null());
            assert!(crate::heap::size(p).is_some_and(|n| n >= 1));
            delete(p);
            delete(std::ptr::null_mut());
            let p = array(61, 1, std::ptr::null(), 91);
            assert!(crate::heap::size(p).is_some_and(|n| n >= 61));
            delete_array(p);
        }
    }

    #[test]
    fn global_set_new_handler_resets_actual_sized_handler_for_every_legacy_crt() {
        unsafe extern "win64" fn sized(_size: usize) -> i32 {
            0
        }
        unsafe extern "win64" fn unsized_handler() {}
        type Set = unsafe extern "win64" fn(usize) -> usize;
        type Get = unsafe extern "win64" fn() -> usize;
        unsafe {
            let sized_handler = sized as *const () as usize;
            for dll in [
                "msvcrt.dll",
                "msvcr80.dll",
                "msvcr90.dll",
                "msvcr100.dll",
                "msvcr110.dll",
                "msvcr120.dll",
            ] {
                let set: Set = std::mem::transmute(
                    crate::lookup(dll, "?_set_new_handler@@YAP6AH_K@ZP6AH0@Z@Z").unwrap(),
                );
                let query: Get = std::mem::transmute(
                    crate::lookup(dll, "?_query_new_handler@@YAP6AH_K@ZXZ").unwrap(),
                );
                let reset: Set = std::mem::transmute(
                    crate::lookup(dll, "?set_new_handler@@YAP6AXXZP6AXXZ@Z").unwrap(),
                );
                for proposed in [0, unsized_handler as *const () as usize] {
                    let previous = set(sized_handler);
                    let before = query();
                    let result = reset(proposed);
                    let after = query();
                    let restored = set(previous);
                    assert_eq!(
                        (before, result, after, restored),
                        (sized_handler, 0, 0, 0),
                        "{dll}"
                    );
                }
            }
        }
    }

    #[test]
    fn impossible_size_retries_the_guest_handler_without_malloc_newmode() {
        static CALLED: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn retry(
            size: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            if size != usize::MAX as u64 {
                return 0;
            }
            u64::from(CALLED.fetch_add(1, Ordering::Relaxed) == 0)
        }
        unsafe {
            type Set = unsafe extern "win64" fn(usize) -> usize;
            let set: Set = lookup("?_set_new_handler@@YAP6AH_K@ZP6AH0@Z@Z");
            let mode: unsafe extern "win64" fn(i32) -> i32 = lookup("?_set_new_mode@@YAHH@Z");
            let old_mode = mode(0);
            CALLED.store(0, Ordering::Relaxed);
            let old = set(retry as *const () as usize);
            let result = operator_new(usize::MAX);
            set(old);
            mode(old_mode);
            assert!(result.is_null());
            assert_eq!(CALLED.load(Ordering::Relaxed), 2);
        }
    }

    #[test]
    fn vc_placement_delete_matches_debug_allocators() {
        unsafe {
            type Allocate = unsafe extern "win64" fn(usize, i32, *const u8, i32) -> *mut c_void;
            type Delete = unsafe extern "win64" fn(*mut c_void, i32, *const u8, i32);
            for (create, destroy) in [
                ("??2@YAPEAX_KHPEBDH@Z", "??3@YAXPEAXHPEBDH@Z"),
                ("??_U@YAPEAX_KHPEBDH@Z", "??_V@YAXPEAXHPEBDH@Z"),
            ] {
                let new: Allocate =
                    std::mem::transmute(crate::lookup("msvcr120.dll", create).unwrap());
                let delete: Delete =
                    std::mem::transmute(crate::lookup("msvcr120.dll", destroy).unwrap());
                let filename = c"test.cpp".as_ptr().cast();
                for size in [0, 19, 257] {
                    let memory = new(size, 1, filename, 80);
                    assert!(!memory.is_null());
                    assert!(crate::heap::size(memory).unwrap() >= size.max(1));
                    memory.cast::<u8>().write_bytes(0x3c, size);
                    delete(memory, 1, filename, 80);
                }
                delete(std::ptr::null_mut(), 1, filename, 80);
            }
        }
    }

    #[test]
    fn freea_distinguishes_an_odd_stack_prefix_from_a_heap_block() {
        unsafe {
            let mut stack = [0xabu8; 26];
            let prefix = stack.as_mut_ptr().add(1);
            prefix.cast::<u32>().write_unaligned(0xcccc);
            let copy = stack;
            let freea: unsafe extern "win64" fn(*mut c_void) =
                std::mem::transmute(crate::lookup("msvcr120.dll", "_freea").unwrap());
            freea(prefix.add(16).cast());
            assert_eq!(copy, stack);
            freea(std::ptr::null_mut());
            let p = crate::heap::alloc(32, false);
            assert!(!p.is_null());
            p.cast::<u32>().write_unaligned(0xdddd);
            freea(p.cast::<u8>().add(16).cast());
        }
    }
}
