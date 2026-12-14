//! SHLWAPI fixed-size arrays, counters and worker APIs adapted from Wine 12.0-rc2.
//! dlls/shlwapi/ordinal.c, Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied,
//! 2001-2003 Jon Griffiths.
//! dlls/shlwapi/thread.c, Copyright 2002 Juergen Schmied and Jon Griffiths.
//! dlls/shlwapi/stopwatch.c, Copyright 2004 Jon Griffiths.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_com::valid_buffer;
use crate::com::Guid;
use crate::kernel32::{
    memory::{inaccessible, IsBadStringPtrA, IsBadStringPtrW},
    string::MultiByteToWideChar,
    threads,
};
use crate::types::{err, BOOL, FALSE, HANDLE, LPCSTR, LPCVOID, LPCWSTR, LPVOID, TRUE};
use crate::{advapi32, heap, teb};
use std::ptr::{self, addr_of_mut, null, null_mut};

const OWNED: u8 = 1;

// Win64 FDSA_info. Wine only updates fields, leaving the bytes between
// count and data, and the final alignment byte, under caller control.
#[repr(C)]
struct Array {
    count: u32,
    data: *mut u8,
    capacity: u32,
    increment: u8,
    width: u8,
    flags: u8,
}
const _: () = assert!(size_of::<Array>() == 24);

// An inline initial buffer can follow the header. It cannot overlay it.
// For owned storage even the unused tail is invalidated by a realloc.
unsafe fn valid_storage(info: LPVOID, data: LPVOID, bytes: usize, owned: bool) -> bool {
    let extent = if owned {
        let Some(size) = heap::size_in(heap::process_heap(), 0, data) else {
            return false;
        };
        size
    } else {
        heap::size(data).unwrap_or(bytes)
    };
    let start = data as usize;
    let header = info as usize;
    let len = if owned { extent } else { bytes };
    bytes <= extent
        && (len == 0
            || header.saturating_add(size_of::<Array>()) <= start
            || start.saturating_add(len) <= header)
        && inaccessible(start, bytes, true).is_none()
}

unsafe fn array(info: LPVOID) -> Option<Array> {
    if !valid_buffer(info, size_of::<Array>(), true) {
        return None;
    }
    let a = info.cast::<Array>().read_unaligned();
    let bytes = a.capacity.checked_mul(u32::from(a.width))? as usize;
    if a.count > a.capacity
        || a.width == 0
        || a.increment == 0
        || !valid_storage(info, a.data.cast(), bytes, a.flags & OWNED != 0)
    {
        return None;
    }
    Some(a)
}

pub(super) unsafe extern "win64" fn FDSA_Initialize(
    width: u32,
    increment: u32,
    info: LPVOID,
    data: LPVOID,
    capacity: u32,
) -> BOOL {
    let Some(size) = width.checked_mul(capacity) else {
        return FALSE;
    };
    let increment = if increment == 0 { 1 } else { increment as u8 };
    if !valid_buffer(info, size_of::<Array>(), true) {
        return FALSE;
    }
    if !data.is_null() {
        if !valid_storage(info, data, size as usize, false) {
            return FALSE;
        }
        data.cast::<u8>().write_bytes(0, size as usize);
    }
    let header = info.cast::<Array>();
    addr_of_mut!((*header).count).write_unaligned(0);
    addr_of_mut!((*header).data).write_unaligned(data.cast());
    addr_of_mut!((*header).capacity).write_unaligned(capacity);
    addr_of_mut!((*header).increment).write(increment);
    addr_of_mut!((*header).width).write(width as u8);
    addr_of_mut!((*header).flags).write(0);
    TRUE
}

pub(super) unsafe extern "win64" fn FDSA_Destroy(info: LPVOID) -> BOOL {
    if !valid_buffer(info, size_of::<Array>(), false) {
        return FALSE;
    }
    let a = info.cast::<Array>().read_unaligned();
    if a.flags & OWNED == 0 {
        return TRUE;
    }
    // FALSE describes internally allocated storage, even after a successful
    // free. The external initial buffer always remains owned by its caller.
    if !a.data.is_null() {
        heap::free_in(heap::process_heap(), 0, a.data.cast());
    }
    FALSE
}

pub(super) unsafe extern "win64" fn FDSA_InsertItem(
    info: LPVOID,
    index: u32,
    block: LPCVOID,
) -> u32 {
    let Some(mut a) = array(info) else {
        return u32::MAX;
    };
    let width = a.width as usize;
    if !valid_buffer(block, width, false) {
        return u32::MAX;
    }
    // The input may point into the array. Preserve it across both the
    // move of the backing block and the shift that makes room for the item.
    let mut saved = [0u8; u8::MAX as usize];
    ptr::copy_nonoverlapping(block.cast::<u8>(), saved.as_mut_ptr(), width);
    let header = info.cast::<Array>();
    if a.count == a.capacity {
        let Some(capacity) = a.capacity.checked_add(u32::from(a.increment)) else {
            return u32::MAX;
        };
        let Some(size) = capacity.checked_mul(u32::from(a.width)) else {
            return u32::MAX;
        };
        let data = if a.flags & OWNED != 0 {
            heap::realloc(a.data.cast(), size as usize, true, false)
        } else {
            let new = heap::alloc(size as usize, true);
            if !new.is_null() && a.count != 0 {
                ptr::copy_nonoverlapping(a.data, new.cast(), a.count as usize * width);
            }
            new
        };
        if data.is_null() {
            return u32::MAX;
        }
        a.data = data.cast();
        addr_of_mut!((*header).data).write_unaligned(a.data);
        addr_of_mut!((*header).capacity).write_unaligned(capacity);
        addr_of_mut!((*header).flags).write(a.flags | OWNED);
    }
    let at = index.min(a.count);
    let dest = a.data.add(at as usize * width);
    if at < a.count {
        ptr::copy(dest, dest.add(width), (a.count - at) as usize * width);
    }
    ptr::copy_nonoverlapping(saved.as_ptr(), dest, width);
    addr_of_mut!((*header).count).write_unaligned(a.count + 1);
    at
}

pub(super) unsafe extern "win64" fn FDSA_DeleteItem(info: LPVOID, index: u32) -> BOOL {
    let Some(a) = array(info) else { return FALSE };
    if index >= a.count {
        return FALSE;
    }
    let last = a.count - 1;
    let width = a.width as usize;
    if index < last {
        let dest = a.data.add(index as usize * width);
        ptr::copy(dest.add(width), dest, (last - index) as usize * width);
    }
    a.data.add(last as usize * width).write_bytes(0, width);
    addr_of_mut!((*info.cast::<Array>()).count).write_unaligned(last);
    TRUE
}

// Win64 SECURITY_ATTRIBUTES and absolute SECURITY_DESCRIPTOR. This writes
// guest structures only. The runtime's named-object table is process-local.
#[repr(C)]
struct Attributes {
    length: u32,
    descriptor: *mut u8,
    inherit: BOOL,
}
const _: () = assert!(size_of::<Attributes>() == 24);
const DESCRIPTOR_SIZE: usize = 40;

pub(super) unsafe extern "win64" fn CreateAllAccessSecurityAttributes(
    attrs: LPVOID,
    descriptor: *mut u8,
    _reserved: u32,
) -> LPVOID {
    if !valid_buffer(attrs, size_of::<Attributes>(), true)
        || !valid_buffer(descriptor, DESCRIPTOR_SIZE, true)
        || advapi32::InitializeSecurityDescriptor(descriptor, 1) == FALSE
        || advapi32::SetSecurityDescriptorDacl(descriptor, TRUE, null(), FALSE) == FALSE
    {
        return null_mut();
    }
    let out = attrs.cast::<Attributes>();
    addr_of_mut!((*out).length).write_unaligned(size_of::<Attributes>() as u32);
    addr_of_mut!((*out).descriptor).write_unaligned(descriptor);
    addr_of_mut!((*out).inherit).write_unaligned(FALSE);
    attrs
}

const MAX_PATH: usize = 260;
const PREFIX: &[u8] = b"shell.";
const SYNC_MODIFY: u32 = 0x0010_0002;

pub(super) unsafe extern "win64" fn SHGlobalCounterCreateNamedW(
    name: LPCWSTR,
    initial: u32,
) -> HANDLE {
    let mut key = [0u16; MAX_PATH];
    for (dst, src) in key.iter_mut().zip(PREFIX) {
        *dst = u16::from(*src);
    }
    if !name.is_null() {
        let suffix = &mut key[PREFIX.len()..MAX_PATH - 1];
        if IsBadStringPtrW(name, suffix.len()) != FALSE {
            teb::set_last_error(err::ERROR_NOACCESS);
            return null_mut();
        }
        for (i, dst) in suffix.iter_mut().enumerate() {
            *dst = name.add(i).read_unaligned();
            if *dst == 0 {
                break;
            }
        }
    }
    let mut attrs = std::mem::MaybeUninit::<Attributes>::uninit();
    let mut descriptor = [0u64; DESCRIPTOR_SIZE / 8];
    let security = CreateAllAccessSecurityAttributes(
        attrs.as_mut_ptr().cast(),
        descriptor.as_mut_ptr().cast(),
        0,
    );
    let handle = threads::CreateSemaphoreW(security, initial as i32, i32::MAX, key.as_ptr());
    if handle.is_null() {
        threads::OpenSemaphoreW(SYNC_MODIFY, FALSE, key.as_ptr())
    } else {
        handle
    }
}

pub(super) unsafe extern "win64" fn SHGlobalCounterCreateNamedA(
    name: LPCSTR,
    initial: u32,
) -> HANDLE {
    if name.is_null() {
        return SHGlobalCounterCreateNamedW(null(), initial);
    }
    let mut wide = [0u16; MAX_PATH];
    // Four bytes per UTF-16 unit is sufficient even for a UTF-8 ACP.
    if IsBadStringPtrA(name, 4 * MAX_PATH) != FALSE {
        teb::set_last_error(err::ERROR_NOACCESS);
        return null_mut();
    }
    let mut count = 0;
    while count < 4 * MAX_PATH {
        count += 1;
        if name.add(count - 1).read() == 0 {
            break;
        }
    }
    if MultiByteToWideChar(0, 0, name, count as i32, wide.as_mut_ptr(), MAX_PATH as i32) == 0
        && teb::last_error() != err::ERROR_INSUFFICIENT_BUFFER
    {
        return null_mut();
    }
    SHGlobalCounterCreateNamedW(wide.as_ptr(), initial)
}

pub(super) unsafe extern "win64" fn SHGlobalCounterCreate(id: *const Guid) -> HANDLE {
    if !valid_buffer(id, size_of::<Guid>(), false) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let mut name = [0u8; 39];
    if super::SHStringFromGUIDA(id.cast(), name.as_mut_ptr(), 39) == 0 {
        return null_mut();
    }
    SHGlobalCounterCreateNamedA(name.as_ptr(), 0)
}

// The runtime exposes the semaphore's actual available count. Reading
// it directly preserves a saturated counter and never grants a waiting
// thread a temporary unit during a read-only query.
pub(super) unsafe extern "win64" fn SHGlobalCounterGetValue(handle: HANDLE) -> i32 {
    crate::handles::with_semaphore(handle, |sem| sem.current_count()).unwrap_or_else(|| {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        0
    })
}

pub(super) unsafe extern "win64" fn SHGlobalCounterIncrement(handle: HANDLE) -> i32 {
    let mut previous = 0;
    if threads::ReleaseSemaphore(handle, 1, &mut previous) == FALSE {
        0
    } else {
        previous + 1
    }
}

pub(super) unsafe extern "win64" fn SHGlobalCounterDecrement(handle: HANDLE) -> u32 {
    crate::handles::with_semaphore(handle, |sem| {
        if sem.try_take() {
            sem.current_count() as u32
        } else {
            u32::MAX
        }
    })
    .unwrap_or_else(|| {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        u32::MAX
    })
}

// Match the millisecond time base of the guest QPC. Widen before
// multiplying so a long-running counter loses only the final high DWORD.
fn performance_millis(ticks: i64, frequency: i64) -> u32 {
    ((i128::from(ticks) * 1000) / i128::from(frequency)) as u32
}

pub(super) unsafe extern "win64" fn GetPerfTime() -> u32 {
    use crate::kernel32::time::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let mut frequency = 0;
    let mut ticks = 0;
    if QueryPerformanceFrequency(&mut frequency) == FALSE
        || frequency <= 0
        || QueryPerformanceCounter(&mut ticks) == FALSE
    {
        return 0;
    }
    performance_millis(ticks, frequency)
}

// InterlockedCompareExchangePointer requires natural alignment on
// Win64. Use a native atomic there. For packed guest slots use
// the same serialization as SHCore's IUnknown_Set and AtomicRelease.
pub(super) unsafe extern "win64" fn SHInterlockedCompareExchange(
    dest: *mut LPVOID,
    exchange: LPVOID,
    compare: LPVOID,
) -> LPVOID {
    use std::sync::atomic::{fence, AtomicPtr, Ordering::SeqCst};
    if !valid_buffer(dest, size_of::<LPVOID>(), true) {
        teb::set_last_error(err::ERROR_NOACCESS);
        return null_mut();
    }
    if dest.cast::<AtomicPtr<std::ffi::c_void>>().is_aligned() {
        return match AtomicPtr::from_ptr(dest).compare_exchange(compare, exchange, SeqCst, SeqCst) {
            Ok(value) | Err(value) => value,
        };
    }
    let _guard = crate::thread::defer_lock(&crate::misc::shcore::UNALIGNED);
    fence(SeqCst);
    let previous = dest.read_unaligned();
    if previous == compare {
        dest.write_unaligned(exchange);
    }
    fence(SeqCst);
    previous
}

// The C definitions in dlls/shlwapi/ordinal.c and Microsoft's "SHLWAPI
// Wrapper Functions" agree on pointer-sized parameters, including dwTag
// and pdwId, despite the legacy "long" entries in shlwapi.spec.
type WorkRoutine = unsafe extern "win64" fn(LPVOID) -> u32;
type TimerRoutine = unsafe extern "win64" fn(LPVOID, u8);

fn pool_flags(flags: u32) -> Option<u32> {
    const TPS_EXECUTEIO: u32 = 1;
    const TPS_LONGEXECTIME: u32 = 8;
    const WT_EXECUTELONGFUNCTION: u32 = 0x10;
    if flags & !(TPS_EXECUTEIO | TPS_LONGEXECTIME) != 0 {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return None;
    }
    // WT_EXECUTEINIOTHREAD has the same bit value and is expressly
    // unused on post-XP Windows. The long-work hint uses a different bit.
    let mut worker = flags & TPS_EXECUTEIO;
    if flags & TPS_LONGEXECTIME != 0 {
        worker |= WT_EXECUTELONGFUNCTION;
    }
    Some(worker)
}

// A scheduled job owns the loader reference, independent of the lifetime
// of the ANSI module-name buffer. Submission failures drop it immediately.
struct WorkModule(usize);
impl Drop for WorkModule {
    fn drop(&mut self) {
        let error = teb::last_error();
        unsafe { crate::kernel32::module::FreeLibrary(self.0 as HANDLE) };
        teb::set_last_error(error);
    }
}

pub(in crate::misc) unsafe extern "win64" fn SHQueueUserWorkItem(
    callback: Option<WorkRoutine>,
    context: LPVOID,
    priority: i32,
    tag: usize,
    id: *mut usize,
    module: LPCSTR,
    flags: u32,
) -> BOOL {
    use crate::kernel32::threadpool;
    let Some(callback) = callback else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if tag != 0 || !id.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if priority != 0 {
        log::warn!("SHQueueUserWorkItem: unsupported work priority {priority}");
        teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let Some(flags) = pool_flags(flags) else {
        return FALSE;
    };
    if module.is_null() {
        return threadpool::QueueUserWorkItem(callback, context, flags);
    }
    if !threadpool::valid_callback(callback as usize) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if crate::try_loader().is_none() {
        teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
        return FALSE;
    }
    let loaded = crate::kernel32::module::LoadLibraryA(module);
    if loaded.is_null() {
        return FALSE;
    }
    let held = WorkModule(loaded as usize);
    let context = context as usize;
    threadpool::queue_user_work(flags, move || {
        let _held = held;
        crate::call_guest8(callback as usize, context as u64, 0, 0, 0, 0, 0, 0, 0);
    })
}

// Microsoft's "SHLWAPI Wrapper Functions" maps #261/#262/#264 to kernel32's
// CreateTimerQueue, DeleteTimerQueue, and ChangeTimerQueueTimer.
pub(super) unsafe extern "win64" fn SHCreateTimerQueue() -> HANDLE {
    crate::kernel32::threadpool::CreateTimerQueue()
}

pub(super) unsafe extern "win64" fn SHDeleteTimerQueue(queue: HANDLE) -> BOOL {
    crate::kernel32::threadpool::DeleteTimerQueue(queue)
}

pub(super) unsafe extern "win64" fn SHChangeTimerQueueTimer(
    queue: HANDLE,
    timer: HANDLE,
    due: u32,
    period: u32,
) -> BOOL {
    crate::kernel32::threadpool::ChangeTimerQueueTimer(queue, timer, due, period)
}

pub(super) unsafe extern "win64" fn SHSetTimerQueueTimer(
    queue: HANDLE,
    callback: Option<TimerRoutine>,
    context: LPVOID,
    due: u32,
    period: u32,
    library: LPCSTR,
    flags: u32,
) -> HANDLE {
    use crate::kernel32::threadpool;
    // This SHLWAPI wrapper specifies the default timer queue and reserves
    // the library parameter. A timer's context belongs to the caller.
    if !queue.is_null() || !library.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some(flags) = pool_flags(flags) else {
        return null_mut();
    };
    let mut timer = null_mut();
    if threadpool::CreateTimerQueueTimer(&mut timer, queue, callback, context, due, period, flags)
        == FALSE
    {
        null_mut()
    } else {
        timer
    }
}

// Wine reserves this slot without a body. Microsoft's "SHLWAPI Wrapper
// Functions" maps #265 to DeleteTimerQueueTimer, with only the default
// queue restriction (h). Keep its third argument for wait/event completion.
pub(super) unsafe extern "win64" fn SHCancelTimerQueueTimer(
    queue: HANDLE,
    timer: HANDLE,
    completion: HANDLE,
) -> BOOL {
    if !queue.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    crate::kernel32::threadpool::DeleteTimerQueueTimer(queue, timer, completion)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::WAIT_OBJECT_0;

    #[test]
    fn private_array_and_counter_entries_use_only_pinned_ordinals() {
        macro_rules! ordinal {
            ($($slot:literal => $entry:ident),+ $(,)?) => {$(
                assert_eq!(crate::lookup_ordinal("shlwapi.dll", $slot),Some($entry as *const ()),stringify!($entry));
                assert!(crate::lookup("shlwapi.dll", stringify!($entry)).is_none());
            )+}
        }
        ordinal!(
            208 => FDSA_Initialize, 209 => FDSA_Destroy, 210 => FDSA_InsertItem, 211 => FDSA_DeleteItem,
            222 => SHGlobalCounterCreate, 223 => SHGlobalCounterGetValue, 224 => SHGlobalCounterIncrement,
            250 => GetPerfTime, 260 => SHQueueUserWorkItem, 261 => SHCreateTimerQueue,
            262 => SHDeleteTimerQueue, 263 => SHSetTimerQueueTimer, 264 => SHChangeTimerQueueTimer,
            265 => SHCancelTimerQueueTimer, 342 => SHInterlockedCompareExchange,
            356 => CreateAllAccessSecurityAttributes,
            422 => SHGlobalCounterCreateNamedA, 423 => SHGlobalCounterCreateNamedW, 424 => SHGlobalCounterDecrement,
        );
    }

    #[test]
    fn shell_performance_time_tracks_guest_milliseconds_and_wraps_at_32_bits() {
        use crate::kernel32::time::GetTickCount;
        assert_eq!(performance_millis(9999, 10_000_000), 0);
        assert_eq!(
            performance_millis(((1i64 << 32) + 11) * 10_000, 10_000_000),
            11
        );
        assert_eq!(performance_millis(i64::MAX, i64::MAX), 1000);
        unsafe {
            let start = GetTickCount();
            let sample = GetPerfTime();
            let end = GetTickCount();
            assert!(sample.wrapping_sub(start) <= end.wrapping_sub(start));
        }
    }

    #[test]
    fn shell_compare_exchange_preserves_pointer_width_and_serializes_contending_writers() {
        unsafe {
            let call: unsafe extern "win64" fn(*mut LPVOID, LPVOID, LPVOID) -> LPVOID =
                SHInterlockedCompareExchange;
            for offset in [8usize, 9] {
                let mut bytes = [0xa5a5_a5a5_a5a5_a5a5u64; 3];
                let raw = bytes.as_mut_ptr().cast::<u8>();
                let target = raw.add(offset).cast::<LPVOID>();
                let base = 0x1234_5678_9000usize;
                target.write_unaligned(base as LPVOID);
                assert_eq!(
                    call(target, null_mut(), (base as u32) as usize as LPVOID) as usize,
                    base
                );
                assert_eq!(target.read_unaligned() as usize, base);
                let addr = target as usize;
                std::thread::scope(|scope| {
                    for _ in 0..4 {
                        scope.spawn(move || {
                            let slot = addr as *mut LPVOID;
                            let mut expected = base;
                            for _ in 0..64 {
                                loop {
                                    let old =
                                        call(slot, (expected + 1) as LPVOID, expected as LPVOID)
                                            as usize;
                                    if old == expected {
                                        expected += 1;
                                        break;
                                    }
                                    expected = old;
                                }
                            }
                        });
                    }
                });
                assert_eq!(target.read_unaligned() as usize, base + 4 * 64);
                assert_eq!(
                    [raw.add(offset - 1).read(), raw.add(offset + 8).read()],
                    [0xa5; 2]
                );
            }
            assert!(call(null_mut(), null_mut(), null_mut()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            let short = crate::heap::alloc(7, true);
            assert!(!short.is_null());
            assert!(call(short.cast(), 1usize as LPVOID, null_mut()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(short.cast::<[u8; 7]>().read_unaligned(), [0; 7]);
            assert!(crate::heap::free(short));
        }
    }

    #[test]
    fn shell_work_item_can_finish_after_submission_returns() {
        use crate::types::WAIT_TIMEOUT;
        unsafe extern "win64" fn work(context: LPVOID) -> u32 {
            let [gate, done] = *Box::from_raw(context.cast::<[HANDLE; 2]>());
            if threads::WaitForSingleObject(gate, 5_000) == WAIT_OBJECT_0 {
                threads::SetEvent(done);
            }
            0
        }
        unsafe {
            let gate = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            let done = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!gate.is_null() && !done.is_null());
            let context = Box::into_raw(Box::new([gate, done]));
            let queued =
                SHQueueUserWorkItem(Some(work), context.cast(), 0, 0, null_mut(), null(), 9);
            if queued == FALSE {
                drop(Box::from_raw(context));
            }
            assert_eq!(queued, TRUE);
            assert_eq!(threads::WaitForSingleObject(done, 0), WAIT_TIMEOUT);
            assert_eq!(threads::SetEvent(gate), TRUE);
            assert_eq!(threads::WaitForSingleObject(done, 5_000), WAIT_OBJECT_0);
            assert_eq!(threads::CloseHandle(gate), TRUE);
            assert_eq!(threads::CloseHandle(done), TRUE);
        }
    }

    #[test]
    fn shell_timer_has_a_real_default_queue_handle_and_cancellable_period() {
        use crate::kernel32::threadpool::{ChangeTimerQueueTimer, DeleteTimerQueueTimer};
        use crate::types::{INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
        unsafe extern "win64" fn tick(context: LPVOID, timed_out: u8) {
            if timed_out == 1 {
                threads::SetEvent(context);
            }
        }
        unsafe {
            let done = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!done.is_null());
            let timer = SHSetTimerQueueTimer(null_mut(), Some(tick), done, 60_000, 0, null(), 8);
            assert!(!timer.is_null());
            assert_eq!(threads::WaitForSingleObject(done, 0), WAIT_TIMEOUT);
            assert_eq!(ChangeTimerQueueTimer(null_mut(), timer, 0, 15), TRUE);
            let first = threads::WaitForSingleObject(done, 5_000);
            let second = threads::WaitForSingleObject(done, 5_000);
            assert_eq!(
                SHCancelTimerQueueTimer(null_mut(), timer, INVALID_HANDLE_VALUE),
                TRUE
            );
            assert_eq!((first, second), (WAIT_OBJECT_0, WAIT_OBJECT_0));
            assert_eq!(
                DeleteTimerQueueTimer(null_mut(), timer, INVALID_HANDLE_VALUE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(threads::CloseHandle(done), TRUE);
        }
    }

    #[test]
    fn shell_timer_cancellation_signals_completion_after_inflight_callback() {
        use crate::types::WAIT_TIMEOUT;
        unsafe extern "win64" fn blocked(context: LPVOID, timed_out: u8) {
            let [entered, release] = *Box::from_raw(context.cast::<[HANDLE; 2]>());
            if timed_out != 0 {
                threads::SetEvent(entered);
                threads::WaitForSingleObject(release, 5_000);
            }
        }
        unsafe {
            let cancel: unsafe extern "win64" fn(HANDLE, HANDLE, HANDLE) -> BOOL =
                SHCancelTimerQueueTimer;
            let entered = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            let release = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            let complete = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!entered.is_null() && !release.is_null() && !complete.is_null());
            let context = Box::into_raw(Box::new([entered, release]));
            let timer =
                SHSetTimerQueueTimer(null_mut(), Some(blocked), context.cast(), 0, 0, null(), 0);
            if timer.is_null() {
                drop(Box::from_raw(context));
            }
            assert!(!timer.is_null());
            assert_eq!(threads::WaitForSingleObject(entered, 5_000), WAIT_OBJECT_0);
            assert_eq!(cancel(1usize as HANDLE, timer, complete), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(cancel(null_mut(), timer, complete), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(threads::WaitForSingleObject(complete, 0), WAIT_TIMEOUT);
            assert_eq!(threads::SetEvent(release), TRUE);
            assert_eq!(threads::WaitForSingleObject(complete, 5_000), WAIT_OBJECT_0);
            for h in [entered, release, complete] {
                assert_eq!(threads::CloseHandle(h), TRUE);
            }
        }
    }

    #[test]
    fn shell_pool_validates_reserved_fields_flags_and_callback_signatures() {
        unsafe extern "win64" fn work(_: LPVOID) -> u32 {
            0
        }
        unsafe extern "win64" fn tick(_: LPVOID, _: u8) {}
        unsafe {
            let queue: unsafe extern "win64" fn(
                Option<WorkRoutine>,
                LPVOID,
                i32,
                usize,
                *mut usize,
                LPCSTR,
                u32,
            ) -> BOOL = SHQueueUserWorkItem;
            let timer: unsafe extern "win64" fn(
                HANDLE,
                Option<TimerRoutine>,
                LPVOID,
                u32,
                u32,
                LPCSTR,
                u32,
            ) -> HANDLE = SHSetTimerQueueTimer;
            assert_eq!(pool_flags(0), Some(0));
            assert_eq!(pool_flags(1), Some(1));
            assert_eq!(pool_flags(8), Some(0x10));
            assert_eq!(pool_flags(9), Some(0x11));
            let mut id = 0x1234_5678_90ab_cdefusize;
            for (callback, tag, output, flags) in [
                (None, 0, null_mut(), 0),
                (Some(work as WorkRoutine), 1usize << 40, null_mut(), 0),
                (Some(work), 0, &mut id, 0),
                (Some(work), 0, null_mut(), 0x10),
            ] {
                assert_eq!(
                    queue(callback, null_mut(), 0, tag, output, null(), flags),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(id, 0x1234_5678_90ab_cdef);
            assert_eq!(
                queue(Some(work), null_mut(), -1, 0, null_mut(), null(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let empty = c"".as_ptr().cast();
            assert_eq!(
                queue(Some(work), null_mut(), 0, 0, null_mut(), empty, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_MOD_NOT_FOUND);
            for (q, cb, library, flags) in [
                (null_mut(), None, null(), 0),
                (1usize as HANDLE, Some(tick as TimerRoutine), null(), 0),
                (null_mut(), Some(tick), empty, 0),
                (null_mut(), Some(tick), null(), 0x10),
            ] {
                assert!(timer(q, cb, null_mut(), 0, 0, library, flags).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
        }
    }

    #[test]
    fn fixed_array_uses_caller_storage_then_grows_in_zeroed_increments() {
        unsafe {
            let mut raw = [0xccu8; 26];
            let info = raw.as_mut_ptr().add(1).cast();
            let mut initial = [0xabu8; 8];
            let buffer = initial.as_mut_ptr().add(1);
            assert_eq!(FDSA_Initialize(3, 2, info, buffer.cast(), 2), TRUE);
            assert_eq!(initial, [0xab, 0, 0, 0, 0, 0, 0, 0xab]);
            assert_eq!(FDSA_InsertItem(info, u32::MAX, b"abc".as_ptr().cast()), 0);
            assert_eq!(FDSA_InsertItem(info, 0, b"def".as_ptr().cast()), 0);
            assert_eq!(&initial[1..7], b"defabc");
            let a = info.cast::<Array>().read_unaligned();
            assert_eq!((a.count, a.data, a.capacity, a.flags), (2, buffer, 2, 0));
            assert_eq!(FDSA_InsertItem(info, 1, b"ghi".as_ptr().cast()), 1);
            let a = info.cast::<Array>().read_unaligned();
            assert_eq!((a.count, a.capacity, a.flags), (3, 4, OWNED));
            assert_ne!(a.data, buffer);
            assert_eq!(
                a.data.cast::<[u8; 12]>().read_unaligned(),
                *b"defghiabc\0\0\0"
            );
            assert_eq!(FDSA_InsertItem(info, 0, a.data.add(6).cast()), 0);
            assert_eq!(FDSA_InsertItem(info, 1, a.data.add(9).cast()), 1);
            let a = info.cast::<Array>().read_unaligned();
            assert_eq!((a.count, a.capacity), (5, 6));
            assert_eq!(
                a.data.cast::<[u8; 18]>().read_unaligned(),
                *b"abcabcdefghiabc\0\0\0"
            );
            assert_eq!(FDSA_DeleteItem(info, 2), TRUE);
            assert_eq!(FDSA_DeleteItem(info, 4), FALSE);
            assert_eq!(FDSA_DeleteItem(info, 3), TRUE);
            assert_eq!(
                a.data.cast::<[u8; 18]>().read_unaligned(),
                *b"abcabcghi\0\0\0\0\0\0\0\0\0"
            );
            assert_eq!(FDSA_Destroy(info), FALSE);
            assert!(!heap::is_ours(a.data.cast()));
            assert_eq!(&initial[1..7], b"defabc");
            assert_eq!(FDSA_Initialize(3, 0, info, buffer.cast(), 2), TRUE);
            assert_eq!(info.cast::<Array>().read_unaligned().increment, 1);
            assert_eq!(FDSA_Destroy(info), TRUE);
            assert_eq!([raw[0], raw[5], raw[8], raw[24], raw[25]], [0xcc; 5]);
        }
    }

    #[test]
    fn empty_array_allocates_on_first_insert_and_rejects_invalid_extents() {
        unsafe {
            let mut raw = [0u64; 3];
            let info = raw.as_mut_ptr().cast();
            assert_eq!(FDSA_Initialize(4, 0, info, null_mut(), 0), TRUE);
            assert_eq!(FDSA_DeleteItem(info, 0), FALSE);
            assert_eq!(FDSA_InsertItem(info, 0, null()), u32::MAX);
            assert_eq!(FDSA_InsertItem(info, 7, b"item".as_ptr().cast()), 0);
            let a = info.cast::<Array>().read_unaligned();
            assert_eq!((a.count, a.capacity, a.flags), (1, 1, OWNED));
            assert_eq!(a.data.cast::<[u8; 4]>().read_unaligned(), *b"item");
            assert_eq!(FDSA_Destroy(info), FALSE);
            assert_eq!(FDSA_Initialize(4, 1, info, null_mut(), u32::MAX), FALSE);
            assert_eq!(FDSA_Initialize(1, 1, null_mut(), null_mut(), 0), FALSE);
        }
    }

    #[test]
    fn fixed_array_keeps_inline_storage_separate_from_its_header() {
        unsafe {
            let mut raw = [0xccu8; 32];
            let info = raw.as_mut_ptr().cast();
            let data = raw.as_mut_ptr().add(size_of::<Array>());
            assert_eq!(FDSA_Initialize(4, 1, info, data.sub(1).cast(), 2), FALSE);
            assert_eq!(raw, [0xcc; 32]);
            assert_eq!(FDSA_Initialize(4, 1, info, data.cast(), 2), TRUE);
            assert_eq!(FDSA_InsertItem(info, 0, b"item".as_ptr().cast()), 0);
            assert_eq!(&raw[24..28], b"item");
            assert_eq!(FDSA_Destroy(info), TRUE);
            let short = heap::alloc(3, false);
            assert!(!short.is_null());
            assert_eq!(FDSA_Initialize(4, 1, info, short, 1), FALSE);
            assert_eq!(FDSA_Initialize(4, 1, short, null_mut(), 0), FALSE);
            assert_eq!(FDSA_InsertItem(info, 0, short), u32::MAX);
            assert_eq!(FDSA_DeleteItem(short, 0), FALSE);
            assert_eq!(FDSA_Destroy(short), FALSE);
            assert!(heap::free(short));
        }
    }

    #[test]
    fn descriptor_and_attributes_use_win64_offsets_without_touching_padding() {
        unsafe {
            let mut attrs = [0xccu8; 26];
            let mut descriptor = [0xa5u8; 42];
            let out = attrs.as_mut_ptr().add(1).cast();
            let sd = descriptor.as_mut_ptr().add(1);
            assert!(CreateAllAccessSecurityAttributes(out, null_mut(), 0).is_null());
            assert!(CreateAllAccessSecurityAttributes(null_mut(), sd, 0).is_null());
            let short = heap::alloc(7, true);
            assert!(!short.is_null());
            assert!(CreateAllAccessSecurityAttributes(short, sd, 0).is_null());
            assert!(CreateAllAccessSecurityAttributes(out, short.cast(), 0).is_null());
            assert_eq!(attrs, [0xcc; 26]);
            assert_eq!(descriptor, [0xa5; 42]);
            assert!(heap::free(short));
            assert_eq!(CreateAllAccessSecurityAttributes(out, sd, 0), out);
            let result = out.cast::<Attributes>().read_unaligned();
            assert_eq!(
                (result.length, result.descriptor, result.inherit),
                (24, sd, FALSE)
            );
            assert_eq!(
                [attrs[0], attrs[5], attrs[8], attrs[21], attrs[25]],
                [0xcc; 5]
            );
            assert_eq!([descriptor[0], descriptor[41]], [0xa5; 2]);
            assert_eq!(sd.read(), 1);
            let mut present = FALSE;
            let mut dacl = sd;
            let mut defaulted = TRUE;
            assert_eq!(
                advapi32::GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted),
                TRUE
            );
            assert_eq!((present, dacl, defaulted), (TRUE, null_mut(), FALSE));
        }
    }

    #[test]
    fn named_counters_share_the_real_semaphore_and_close_with_normal_handles() {
        unsafe {
            let short = b"fdsa-counter-test\0";
            let name = crate::strings::to_wide_z("fdsa-counter-test");
            let full = crate::strings::to_wide_z("shell.fdsa-counter-test");
            let a = SHGlobalCounterCreateNamedA(short.as_ptr(), 2);
            assert!(!a.is_null());
            let b = SHGlobalCounterCreateNamedW(name.as_ptr(), 9);
            assert!(!b.is_null() && a != b);
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            let sem = threads::OpenSemaphoreW(SYNC_MODIFY, FALSE, full.as_ptr());
            assert!(!sem.is_null());
            assert_eq!(SHGlobalCounterGetValue(a), 2);
            assert_eq!(SHGlobalCounterIncrement(b), 3);
            assert_eq!(threads::WaitForSingleObject(sem, 0), WAIT_OBJECT_0);
            assert_eq!(SHGlobalCounterDecrement(a), 1);
            assert_eq!(SHGlobalCounterDecrement(b), 0);
            assert_eq!(SHGlobalCounterDecrement(a), u32::MAX);
            assert_eq!(SHGlobalCounterGetValue(sem), 0);
            for h in [a, b, sem] {
                assert_eq!(threads::CloseHandle(h), TRUE);
            }
            assert!(threads::OpenSemaphoreW(SYNC_MODIFY, FALSE, full.as_ptr()).is_null());
            assert_eq!(SHGlobalCounterIncrement(a), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn counter_queries_do_not_signal_or_consume_a_saturated_semaphore() {
        unsafe {
            let sem = threads::CreateSemaphoreW(null_mut(), 1, 1, null());
            assert!(!sem.is_null());
            assert_eq!(SHGlobalCounterGetValue(sem), 1);
            assert_eq!(SHGlobalCounterIncrement(sem), 0);
            assert_eq!(teb::last_error(), err::ERROR_TOO_MANY_POSTS);
            assert_eq!(SHGlobalCounterGetValue(sem), 1);
            assert_eq!(SHGlobalCounterDecrement(sem), 0);
            assert_eq!(SHGlobalCounterGetValue(sem), 0);
            assert_eq!(threads::CloseHandle(sem), TRUE);
            let event = threads::CreateEventW(null_mut(), FALSE, TRUE, null());
            assert!(!event.is_null());
            assert_eq!(SHGlobalCounterGetValue(event), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SHGlobalCounterDecrement(event), u32::MAX);
            assert_eq!(threads::WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            assert_eq!(threads::CloseHandle(event), TRUE);
            assert!(SHGlobalCounterCreateNamedA(1usize as LPCSTR, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert!(SHGlobalCounterCreateNamedW(1usize as LPCWSTR, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        }
    }

    #[test]
    fn guid_and_truncated_names_resolve_to_the_same_semaphore_objects() {
        unsafe {
            let id = crate::com::guid("97aa2114-c450-431b-aee2-33734039faf7");
            let mut raw = [0u8; 17];
            let ptr = raw.as_mut_ptr().add(1).cast::<Guid>();
            ptr.write_unaligned(id);
            let a = SHGlobalCounterCreate(ptr);
            assert!(!a.is_null());
            let mut name = [0u8; 39];
            assert_eq!(
                super::super::SHStringFromGUIDA(ptr.cast(), name.as_mut_ptr(), 39),
                39
            );
            let b = SHGlobalCounterCreateNamedA(name.as_ptr(), 7);
            assert_eq!(SHGlobalCounterGetValue(b), 0);
            assert_eq!(SHGlobalCounterIncrement(a), 1);
            assert_eq!(SHGlobalCounterGetValue(b), 1);
            assert_eq!(threads::CloseHandle(a), TRUE);
            assert_eq!(threads::CloseHandle(b), TRUE);
            assert!(SHGlobalCounterCreate(null()).is_null());
            let mut name = [b'x' as u16; 264];
            name[263] = 0;
            let a = SHGlobalCounterCreateNamedW(name.as_ptr(), 5);
            name[253] = b'y' as u16;
            let b = SHGlobalCounterCreateNamedW(name.as_ptr(), 7);
            assert_eq!(SHGlobalCounterGetValue(b), 5);
            assert_eq!(threads::CloseHandle(a), TRUE);
            assert_eq!(threads::CloseHandle(b), TRUE);
        }
    }

    #[test]
    fn timer_queue_wrapper_ordinals_create_reschedule_and_delete_queues() {
        unsafe extern "win64" fn mark_fired(ctx: LPVOID, fired: u8) {
            if fired != 0 && !ctx.is_null() {
                threads::SetEvent(ctx as HANDLE);
            }
        }
        unsafe {
            // Invalid queue/timer handles fail cleanly.
            assert_eq!(SHDeleteTimerQueue(null_mut()), FALSE);
            assert_eq!(SHChangeTimerQueueTimer(null_mut(), null_mut(), 10, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Explicit queue lifecycle through SHCreateTimerQueue / SHDeleteTimerQueue.
            let queue = SHCreateTimerQueue();
            assert!(!queue.is_null());
            let done = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!done.is_null());
            let mut timer = null_mut();
            assert_eq!(
                crate::kernel32::threadpool::CreateTimerQueueTimer(
                    &mut timer,
                    queue,
                    Some(mark_fired),
                    done,
                    5_000,
                    0,
                    0,
                ),
                TRUE
            );
            assert!(!timer.is_null());
            // Reschedule to fire promptly via SHChangeTimerQueueTimer.
            assert_eq!(SHChangeTimerQueueTimer(queue, timer, 5, 0), TRUE);
            assert_eq!(threads::WaitForSingleObject(done, 5_000), WAIT_OBJECT_0);
            let deleted = SHDeleteTimerQueue(queue);
            assert!(deleted != FALSE || teb::last_error() == err::ERROR_IO_PENDING);
            assert_eq!(SHChangeTimerQueueTimer(queue, timer, 5, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SHDeleteTimerQueue(queue), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(threads::CloseHandle(done), TRUE);
        }
    }
}
