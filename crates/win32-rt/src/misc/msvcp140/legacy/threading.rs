//! VC11 and VC12 thread support. Based on Wine 12.0-rc2
//! dlls/msvcp90/{misc.c,msvcp90.h,msvcp_main.c}, Copyright 2010 Piotr
//! Caban for CodeWeavers, LGPL-2.1-or-later. ABI and behavior checked
//! against dlls/msvcp120/tests/msvcp120.c.
//!
//! These releases pass the *address of a pointer*. The embedded ConcRT
//! objects must also work when a caller uses _Mtx_getconcrtcs and invokes
//! the critical_section methods directly. VC14 uses a different layout
//! and passes the object pointer itself.

use crate::kernel32::threads::GetCurrentThreadId;
use crate::misc::concrt140::{
    condvar_ctor, condvar_dtor, condvar_notify_all, condvar_notify_one, condvar_wait,
    condvar_wait_for, critical_section_ctor, critical_section_dtor, critical_section_lock,
    critical_section_try_lock, critical_section_try_lock_for, critical_section_unlock,
    ConcrtConditionVariable, ConcrtCriticalSection,
};
use crate::misc::msvcp140::{rtti::Table, ThrdT, Xtime};
use crate::misc::msvcp_win::{mpw_thrd_start, mpw_xtime_diff_to_millis};
use crate::Ptr;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};

const NO_MEMORY: i32 = 1;
const TIMED_OUT: i32 = 2;
const BUSY: i32 = 3;
const ERROR: i32 = 4;
const PLAIN: u32 = 1;
const RECURSIVE: u32 = 0x100;
const NO_OWNER: u32 = u32::MAX;

#[repr(C)]
pub(in crate::misc) struct Mtx {
    flags: u32,
    cs: [usize; 7],
    thread_id: u32,
    count: u32,
}

#[repr(C)]
pub(in crate::misc) struct Cnd {
    cv: [usize; 8],
}

const _: () = {
    assert!(size_of::<ConcrtCriticalSection>() <= 56);
    assert!(size_of::<ConcrtConditionVariable>() <= 64);
    assert!(size_of::<Mtx>() == 72);
    assert!(std::mem::offset_of!(Mtx, cs) == 8);
    assert!(std::mem::offset_of!(Mtx, thread_id) == 64);
    assert!(std::mem::offset_of!(Mtx, count) == 68);
    assert!(size_of::<Cnd>() == 64);
};

type MtxArg = *mut *mut Mtx;
type CndArg = *mut *mut Cnd;

unsafe fn object<T>(arg: *mut *mut T) -> *mut T {
    if arg.is_null() {
        null_mut()
    } else {
        arg.read_unaligned()
    }
}

unsafe fn critical_section(mtx: *mut Mtx) -> *mut ConcrtCriticalSection {
    addr_of_mut!((*mtx).cs).cast()
}

// Serialize unaligned accesses to the owner/count pair. In particular, an
// owner check by a contender must not race with the unlocking thread. This
// guard never spans entry to ConcRT or execution of any guest code.
fn owner_guard(mtx: *mut Mtx) -> MutexGuard<'static, ()> {
    static GATES: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
    GATES[(mtx as usize >> 4) % GATES.len()]
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(in crate::misc) unsafe extern "win64" fn mtx_init(out: MtxArg, flags: i32) -> i32 {
    if out.is_null() {
        return ERROR;
    }
    let mtx = crate::heap::alloc(size_of::<Mtx>(), true).cast::<Mtx>();
    if mtx.is_null() {
        return NO_MEMORY;
    }
    addr_of_mut!((*mtx).flags).write_unaligned(flags as u32);
    critical_section_ctor(critical_section(mtx));
    addr_of_mut!((*mtx).thread_id).write_unaligned(NO_OWNER);
    out.write_unaligned(mtx);
    0
}

pub(in crate::misc) unsafe extern "win64" fn mtx_destroy(arg: MtxArg) {
    let mtx = object(arg);
    if !mtx.is_null() {
        critical_section_dtor(critical_section(mtx));
        crate::heap::free(mtx.cast());
    }
}

pub(in crate::misc) unsafe extern "win64" fn mtx_getconcrtcs(
    arg: MtxArg,
) -> *mut ConcrtCriticalSection {
    let mtx = object(arg);
    if mtx.is_null() {
        null_mut()
    } else {
        critical_section(mtx)
    }
}

pub(in crate::misc) unsafe extern "win64" fn mtx_current_owns(arg: MtxArg) -> i32 {
    let mtx = object(arg);
    if mtx.is_null() {
        return 0;
    }
    let tid = GetCurrentThreadId();
    let _guard = owner_guard(mtx);
    i32::from(addr_of_mut!((*mtx).thread_id).read_unaligned() == tid)
}

enum Lock {
    Block,
    Try,
    Timed(*const Xtime),
}

unsafe fn acquire(arg: MtxArg, mode: Lock) -> i32 {
    let mtx = object(arg);
    if mtx.is_null() {
        return ERROR;
    }
    let tid = GetCurrentThreadId();
    let owner = addr_of_mut!((*mtx).thread_id);
    let count = addr_of_mut!((*mtx).count);
    {
        let _guard = owner_guard(mtx);
        if owner.read_unaligned() == tid {
            let flags = addr_of_mut!((*mtx).flags).read_unaligned();
            // Wine MR 12270, WineTestBot jobs 164647/164648. A timed
            // refusal returns 2, even for the bare RECURSIVE flag alone.
            let timed = matches!(mode, Lock::Timed(_));
            if (flags != PLAIN && flags & RECURSIVE == 0) || (timed && flags == RECURSIVE) {
                return if timed { TIMED_OUT } else { BUSY };
            }
            let Some(next) = count.read_unaligned().checked_add(1) else {
                return ERROR;
            };
            count.write_unaligned(next);
            return 0;
        }
    }

    let cs = critical_section(mtx);
    match mode {
        Lock::Block => critical_section_lock(cs),
        Lock::Try => {
            if critical_section_try_lock(cs) == 0 {
                return BUSY;
            }
        }
        Lock::Timed(deadline) => {
            // Always try once, including at an expired deadline.
            let ms = mpw_xtime_diff_to_millis(deadline).max(0) as u32;
            if critical_section_try_lock_for(cs, ms) == 0 {
                return TIMED_OUT;
            }
        }
    }
    let _guard = owner_guard(mtx);
    owner.write_unaligned(tid);
    count.write_unaligned(count.read_unaligned().wrapping_add(1));
    0
}

pub(in crate::misc) unsafe extern "win64" fn mtx_lock(arg: MtxArg) -> i32 {
    acquire(arg, Lock::Block)
}

pub(in crate::misc) unsafe extern "win64" fn mtx_trylock(arg: MtxArg) -> i32 {
    acquire(arg, Lock::Try)
}

pub(in crate::misc) unsafe extern "win64" fn mtx_timedlock(
    arg: MtxArg,
    deadline: *const Xtime,
) -> i32 {
    if deadline.is_null() {
        return ERROR;
    }
    acquire(arg, Lock::Timed(deadline))
}

pub(in crate::misc) unsafe extern "win64" fn mtx_unlock(arg: MtxArg) -> i32 {
    let mtx = object(arg);
    if mtx.is_null() {
        return ERROR;
    }
    let tid = GetCurrentThreadId();
    {
        let _guard = owner_guard(mtx);
        let owner = addr_of_mut!((*mtx).thread_id);
        let count = addr_of_mut!((*mtx).count);
        let depth = count.read_unaligned();
        if depth == 0 || owner.read_unaligned() != tid {
            return ERROR;
        }
        count.write_unaligned(depth - 1);
        if depth != 1 {
            return 0;
        }
        owner.write_unaligned(NO_OWNER);
    }
    critical_section_unlock(critical_section(mtx));
    0
}

// The owner helpers only adjust bookkeeping. A condition wait atomically
// releases and reacquires the actual critical section inside ConcRT.
unsafe fn clear_owner(mtx: *mut Mtx) -> bool {
    let tid = GetCurrentThreadId();
    let _guard = owner_guard(mtx);
    let owner = addr_of_mut!((*mtx).thread_id);
    let count = addr_of_mut!((*mtx).count);
    let depth = count.read_unaligned();
    if depth == 0 || owner.read_unaligned() != tid {
        return false;
    }
    owner.write_unaligned(NO_OWNER);
    count.write_unaligned(depth - 1);
    true
}

unsafe fn reset_owner(mtx: *mut Mtx) {
    let tid = GetCurrentThreadId();
    let _guard = owner_guard(mtx);
    let count = addr_of_mut!((*mtx).count);
    addr_of_mut!((*mtx).thread_id).write_unaligned(tid);
    count.write_unaligned(count.read_unaligned().wrapping_add(1));
}

pub(in crate::misc) unsafe extern "win64" fn mtx_clear_owner(arg: MtxArg) {
    let mtx = object(arg);
    if !mtx.is_null() {
        clear_owner(mtx);
    }
}

pub(in crate::misc) unsafe extern "win64" fn mtx_reset_owner(arg: MtxArg) {
    let mtx = object(arg);
    if !mtx.is_null() {
        reset_owner(mtx);
    }
}

// _Cnd_destroy is required to wake existing waiters. A waiter still needs
// the condition's SRW word for reacquisition after a wake, so keep the
// storage alive until the very last such operation has completed.
struct OwnedCondition(usize);

impl OwnedCondition {
    fn cv(&self) -> *mut ConcrtConditionVariable {
        self.0 as *mut ConcrtConditionVariable
    }
}

impl Drop for OwnedCondition {
    fn drop(&mut self) {
        unsafe {
            condvar_dtor(self.cv());
            crate::heap::free(self.cv().cast());
        }
    }
}

static CONDITIONS: LazyLock<Mutex<HashMap<usize, Arc<OwnedCondition>>>> =
    LazyLock::new(Default::default);

unsafe fn condition(arg: CndArg) -> Option<Arc<OwnedCondition>> {
    let key = object(arg) as usize;
    CONDITIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
}

pub(in crate::misc) unsafe extern "win64" fn cnd_init(out: CndArg) -> i32 {
    if out.is_null() {
        return ERROR;
    }
    let storage = crate::heap::alloc(size_of::<Cnd>(), true).cast::<Cnd>();
    if storage.is_null() {
        return NO_MEMORY;
    }
    let cnd = Arc::new(OwnedCondition(storage as usize));
    condvar_ctor(cnd.cv());
    CONDITIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(storage as usize, cnd);
    out.write_unaligned(storage);
    0
}

pub(in crate::misc) unsafe extern "win64" fn cnd_destroy(arg: CndArg) {
    let key = object(arg) as usize;
    let cnd = CONDITIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    if let Some(cnd) = cnd {
        condvar_notify_all(cnd.cv());
    }
}

pub(in crate::misc) unsafe extern "win64" fn cnd_signal(arg: CndArg) -> i32 {
    let Some(cnd) = condition(arg) else {
        return ERROR;
    };
    condvar_notify_one(cnd.cv());
    0
}

pub(in crate::misc) unsafe extern "win64" fn cnd_broadcast(arg: CndArg) -> i32 {
    let Some(cnd) = condition(arg) else {
        return ERROR;
    };
    condvar_notify_all(cnd.cv());
    0
}

unsafe fn wait(cnd: CndArg, mtx: MtxArg, deadline: Option<*const Xtime>) -> i32 {
    let Some(cnd) = condition(cnd) else {
        return ERROR;
    };
    let mtx = object(mtx);
    if mtx.is_null() || !clear_owner(mtx) {
        return ERROR;
    }
    let cs = critical_section(mtx);
    let result = if let Some(deadline) = deadline {
        let ms = mpw_xtime_diff_to_millis(deadline) as u32;
        if condvar_wait_for(cnd.cv(), cs, ms) == 0 {
            TIMED_OUT
        } else {
            0
        }
    } else {
        condvar_wait(cnd.cv(), cs);
        0
    };
    reset_owner(mtx);
    result
}

pub(in crate::misc) unsafe extern "win64" fn cnd_wait(cnd: CndArg, mtx: MtxArg) -> i32 {
    wait(cnd, mtx, None)
}

pub(in crate::misc) unsafe extern "win64" fn cnd_timedwait(
    cnd: CndArg,
    mtx: MtxArg,
    deadline: *const Xtime,
) -> i32 {
    if deadline.is_null() {
        return ERROR;
    }
    wait(cnd, mtx, Some(deadline))
}

struct Broadcast {
    version: u16,
    tid: u32,
    cnd: usize,
    mtx: usize,
    ready: usize,
}

static AT_EXIT: Mutex<Vec<Broadcast>> = Mutex::new(Vec::new());

// Registrations retain the *argument* addresses, not the underlying handles.
// Do not dereference them until the explicit do_broadcast call. Cancellation
// removes all matches, even registrations made by another thread.
pub(in crate::misc) unsafe extern "win64" fn cnd_register<const VC: u16>(
    cnd: CndArg,
    mtx: MtxArg,
    ready: *mut i32,
) {
    let registration = Broadcast {
        version: VC,
        tid: GetCurrentThreadId(),
        cnd: cnd as usize,
        mtx: mtx as usize,
        ready: ready as usize,
    };
    AT_EXIT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(registration);
}

pub(in crate::misc) unsafe extern "win64" fn cnd_unregister<const VC: u16>(mtx: MtxArg) {
    AT_EXIT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|e| e.version != VC || e.mtx != mtx as usize);
}

pub(in crate::misc) unsafe extern "win64" fn cnd_do_broadcast<const VC: u16>() {
    let tid = GetCurrentThreadId();
    let mut pending = AT_EXIT.lock().unwrap_or_else(|e| e.into_inner());
    // Serialize against unregister while using the caller's storage. These
    // operations do not invoke guest code or wait to acquire a guest mutex.
    for entry in pending.extract_if(.., |e| e.version == VC && e.tid == tid) {
        if entry.ready != 0 {
            (entry.ready as *mut i32).write_unaligned(1);
        }
        mtx_unlock(entry.mtx as MtxArg);
        cnd_broadcast(entry.cnd as CndArg);
    }
}

pub(in crate::misc) unsafe extern "win64" fn call_once_ex(
    flag: *mut i32,
    proc: usize,
    arg: *mut c_void,
) {
    if flag.is_null() || proc == 0 {
        return;
    }
    // The callback observes zero until it returns. A side table permits a
    // byte-packed flag and nested calls without keeping a Rust lock through
    // the guest invocation. A nonzero user value is never normalized.
    static ACTIVE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    static FINISHED: Condvar = Condvar::new();
    let key = flag as usize;
    let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    while active.contains(&key) {
        active = FINISHED.wait(active).unwrap_or_else(|e| e.into_inner());
    }
    if flag.read_unaligned() != 0 {
        return;
    }
    active.push(key);
    drop(active);
    crate::call_guest8(proc, arg as u64, 0, 0, 0, 0, 0, 0, 0);
    let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    flag.write_unaligned(1);
    active.retain(|v| *v != key);
    FINISHED.notify_all();
}

pub(in crate::misc) unsafe extern "win64" fn call_once(flag: *mut i32, proc: usize) {
    call_once_ex(flag, proc, null_mut());
}

unsafe fn first_method(this: *mut c_void) -> usize {
    if this.is_null() {
        return 0;
    }
    let table = this.cast::<*const usize>().read_unaligned();
    if table.is_null() {
        return 0;
    }
    table.read_unaligned()
}

pub(in crate::misc) unsafe extern "win64" fn do_call(this: *mut c_void) {
    let proc = first_method(this);
    if proc != 0 {
        crate::call_guest8(proc, this as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

// A std::_Pad hands its guest callable to a worker. The constructing thread
// owns the mutex until _Launch waits, and does not resume until the worker
// has finished using the launch record and calls _Release.
#[repr(C)]
pub(in crate::misc) struct Pad {
    vtable: *const Ptr,
    cnd: *mut Cnd,
    mtx: *mut Mtx,
    launched: u8,
}

const _: () = {
    assert!(size_of::<Pad>() == 32);
    assert!(std::mem::offset_of!(Pad, launched) == 24);
};

pub(in crate::misc) static PAD_TABLE: Table<1, 1> = Table::new(
    &raw const PAD_TABLE,
    [b".?AV_Pad@std@@"],
    [Ptr(crate::misc::vcruntime140::_purecall as *const ())],
);

unsafe fn set_pad_table(this: *mut Pad) {
    crate::com::register_static_ptr_slice(&PAD_TABLE.slots);
    addr_of_mut!((*this).vtable).write_unaligned(PAD_TABLE.slots.as_ptr());
}

pub(in crate::misc) unsafe extern "win64" fn pad_ctor(this: *mut Pad) -> *mut Pad {
    if this.is_null() {
        return null_mut();
    }
    let cnd = addr_of_mut!((*this).cnd);
    let mtx = addr_of_mut!((*this).mtx);
    set_pad_table(this);
    addr_of_mut!((*this).launched).write_unaligned(0);
    if cnd_init(cnd) != 0 {
        return null_mut();
    }
    if mtx_init(mtx, 0) != 0 {
        cnd_destroy(cnd);
        return null_mut();
    }
    if mtx_lock(mtx) != 0 {
        mtx_destroy(mtx);
        cnd_destroy(cnd);
        return null_mut();
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn pad_dtor(this: *mut Pad) {
    if !this.is_null() {
        let mtx = addr_of_mut!((*this).mtx);
        mtx_unlock(mtx);
        mtx_destroy(mtx);
        cnd_destroy(addr_of_mut!((*this).cnd));
    }
}

pub(in crate::misc) unsafe extern "win64" fn pad_assign(
    this: *mut Pad,
    src: *const Pad,
) -> *mut Pad {
    if this.is_null() || src.is_null() {
        return null_mut();
    }
    // Native copies are shallow. Assignment must retain a derived vptr.
    addr_of_mut!((*this).cnd).write_unaligned(std::ptr::addr_of!((*src).cnd).read_unaligned());
    addr_of_mut!((*this).mtx).write_unaligned(std::ptr::addr_of!((*src).mtx).read_unaligned());
    addr_of_mut!((*this).launched)
        .write_unaligned(std::ptr::addr_of!((*src).launched).read_unaligned());
    this
}

pub(in crate::misc) unsafe extern "win64" fn pad_copy_ctor(
    this: *mut Pad,
    src: *const Pad,
) -> *mut Pad {
    if this.is_null() || src.is_null() {
        return null_mut();
    }
    set_pad_table(this);
    pad_assign(this, src)
}

pub(in crate::misc) unsafe extern "win64" fn pad_launch(this: *mut Pad, thr: *mut ThrdT) {
    let entry = first_method(this.cast());
    if entry == 0 || thr.is_null() {
        return;
    }
    // On Win64 the virtual _Go(this) slot already has the _Thrd_start
    // callback ABI. The CRT thunk will invoke it through call_guest8 on
    // the new guest thread, after initializing its TLS.
    if mpw_thrd_start(thr, entry as *mut c_void, this.cast()) != 0 {
        log::error!("std::_Pad::_Launch could not start the guest thread");
        return;
    }
    let cnd = addr_of_mut!((*this).cnd);
    let mtx = addr_of_mut!((*this).mtx);
    while addr_of_mut!((*this).launched).read_unaligned() == 0 {
        if cnd_wait(cnd, mtx) != 0 {
            log::error!("std::_Pad::_Launch cannot wait for the guest handoff");
            return;
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn pad_release(this: *mut Pad) {
    if this.is_null() {
        return;
    }
    let mtx = addr_of_mut!((*this).mtx);
    if mtx_lock(mtx) == 0 {
        addr_of_mut!((*this).launched).write_unaligned(1);
        cnd_signal(addr_of_mut!((*this).cnd));
        mtx_unlock(mtx);
    }
}

// VC8-12 _Once predates _Call_once. A running initializer is visible
// as 1, and completion as 2. Protect unaligned caller flags without
// casting them to an AtomicI32 or keeping a lock over the callback.
pub(in crate::misc) unsafe extern "win64" fn once(flag: *mut i32, proc: usize) {
    if flag.is_null() || proc == 0 {
        return;
    }
    static LOCK: Mutex<()> = Mutex::new(());
    static FINISHED: Condvar = Condvar::new();
    let mut guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    while flag.read_unaligned() == 1 {
        guard = FINISHED.wait(guard).unwrap_or_else(|e| e.into_inner());
    }
    if flag.read_unaligned() != 0 {
        return;
    }
    flag.write_unaligned(1);
    drop(guard);
    crate::call_guest8(proc, 0, 0, 0, 0, 0, 0, 0, 0);
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    flag.write_unaligned(2);
    FINISHED.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::Duration;

    const DLLS: [&str; 2] = ["msvcp110.dll", "msvcp120.dll"];

    macro_rules! entry {
        ($dll:expr, $name:literal, $ty:ty) => {{
            let p = crate::lookup($dll, $name).expect($name);
            std::mem::transmute::<*const (), $ty>(p)
        }};
    }

    unsafe fn deadline() -> Xtime {
        let mut time = Xtime { sec: 0, nsec: 0 };
        assert_eq!(crate::misc::msvcp_win::mpw_xtime_get(&mut time, 1), 1);
        time.sec += 5;
        time
    }

    #[test]
    fn vc11_vc12_mutex_uses_legacy_offsets_and_external_critical_section() {
        unsafe {
            for dll in DLLS {
                let init = entry!(
                    dll,
                    "_Mtx_init",
                    unsafe extern "win64" fn(MtxArg, i32) -> i32
                );
                let destroy = entry!(dll, "_Mtx_destroy", unsafe extern "win64" fn(MtxArg));
                let lock = entry!(dll, "_Mtx_lock", unsafe extern "win64" fn(MtxArg) -> i32);
                let try_lock = entry!(dll, "_Mtx_trylock", unsafe extern "win64" fn(MtxArg) -> i32);
                let timed = entry!(
                    dll,
                    "_Mtx_timedlock",
                    unsafe extern "win64" fn(MtxArg, *const Xtime) -> i32
                );
                let unlock = entry!(dll, "_Mtx_unlock", unsafe extern "win64" fn(MtxArg) -> i32);
                let owns = entry!(
                    dll,
                    "_Mtx_current_owns",
                    unsafe extern "win64" fn(MtxArg) -> i32
                );
                let get = entry!(
                    dll,
                    "_Mtx_getconcrtcs",
                    unsafe extern "win64" fn(MtxArg) -> *mut ConcrtCriticalSection
                );
                let clear = entry!(dll, "_Mtx_clear_owner", unsafe extern "win64" fn(MtxArg));
                let reset = entry!(dll, "_Mtx_reset_owner", unsafe extern "win64" fn(MtxArg));
                assert_eq!(init(null_mut(), 0), ERROR);
                let mut boundary = [0xcdu8; 10];
                let arg: MtxArg = boundary.as_mut_ptr().add(1).cast();
                let past = Xtime { sec: 0, nsec: 0 };
                for flags in [0, 1, 2, 3, 4, 5, 0x100, 0x101, 0x104, 0xbeef] {
                    assert_eq!(init(arg, flags), 0);
                    let raw = arg.read_unaligned().cast::<u8>();
                    assert_eq!(raw.cast::<i32>().read_unaligned(), flags);
                    let owner = raw.add(64).cast::<u32>();
                    let depth = raw.add(68).cast::<u32>();
                    assert_eq!(owner.read_unaligned(), NO_OWNER);
                    assert_eq!(depth.read_unaligned(), 0);
                    assert_eq!(owns(arg), 0);
                    assert_eq!(unlock(arg), ERROR);
                    let cs = get(arg);
                    assert_eq!(cs.cast::<u8>(), raw.add(8));
                    assert_eq!(critical_section_try_lock(cs), 1);
                    assert_eq!(try_lock(arg), BUSY);
                    critical_section_unlock(cs);
                    assert_eq!(timed(arg, &past), 0);
                    assert_eq!(owner.read_unaligned(), GetCurrentThreadId());
                    assert_eq!(depth.read_unaligned(), 1);
                    assert_eq!(owns(arg), 1);
                    let recursive = flags == 1 || flags & 0x100 != 0;
                    for acquire in [try_lock, lock] {
                        assert_eq!(acquire(arg), if recursive { 0 } else { BUSY });
                        assert_eq!(depth.read_unaligned(), if recursive { 2 } else { 1 });
                        if recursive {
                            assert_eq!(unlock(arg), 0);
                        }
                    }
                    if recursive && flags != 0x100 {
                        assert_eq!(timed(arg, &past), 0);
                        assert_eq!(unlock(arg), 0);
                    } else {
                        assert_eq!(timed(arg, &past), TIMED_OUT);
                    }
                    clear(arg);
                    assert_eq!(owns(arg), 0);
                    assert_eq!(critical_section_try_lock(cs), 0);
                    reset(arg);
                    assert_eq!(owns(arg), 1);
                    assert_eq!(unlock(arg), 0);
                    assert_eq!(depth.read_unaligned(), 0);
                    destroy(arg);
                    assert_eq!((boundary[0], boundary[9]), (0xcd, 0xcd));
                }
            }
        }
    }

    #[test]
    fn condition_timeout_and_thread_exit_pending_lists_are_independent() {
        unsafe {
            for dll in DLLS {
                let init = entry!(dll, "_Cnd_init", unsafe extern "win64" fn(CndArg) -> i32);
                let destroy = entry!(dll, "_Cnd_destroy", unsafe extern "win64" fn(CndArg));
                let timed = entry!(
                    dll,
                    "_Cnd_timedwait",
                    unsafe extern "win64" fn(CndArg, MtxArg, *const Xtime) -> i32
                );
                let register = entry!(
                    dll,
                    "_Cnd_register_at_thread_exit",
                    unsafe extern "win64" fn(CndArg, MtxArg, *mut i32)
                );
                let unregister = entry!(
                    dll,
                    "_Cnd_unregister_at_thread_exit",
                    unsafe extern "win64" fn(MtxArg)
                );
                let flush = entry!(
                    dll,
                    "_Cnd_do_broadcast_at_thread_exit",
                    unsafe extern "win64" fn()
                );
                let other_dll = if dll == DLLS[0] { DLLS[1] } else { DLLS[0] };
                let other = entry!(
                    other_dll,
                    "_Cnd_do_broadcast_at_thread_exit",
                    unsafe extern "win64" fn()
                );
                let mut slot = [0xa5u8; 10];
                let cnd: CndArg = slot.as_mut_ptr().add(1).cast();
                let mut mtx = null_mut();
                let mut ready = [0x5au8; 6];
                let flag = ready.as_mut_ptr().add(1).cast::<i32>();
                let mut raw = [0u8; 17];
                let past = raw.as_mut_ptr().add(1).cast::<Xtime>();
                assert_eq!(init(null_mut()), ERROR);
                destroy(null_mut());
                assert_eq!(init(cnd), 0);
                assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
                assert_eq!(mtx_init(&mut mtx, 0), 0);
                assert_eq!(timed(cnd, &mut mtx, past), ERROR);
                assert_eq!(mtx_lock(&mut mtx), 0);
                assert_eq!(timed(cnd, &mut mtx, past), TIMED_OUT);
                assert_eq!(mtx_current_owns(&mut mtx), 1);
                assert_eq!(addr_of_mut!((*mtx).count).read_unaligned(), 1);
                register(cnd, &mut mtx, flag);
                register(cnd, &mut mtx, flag);
                unregister(&mut mtx);
                flush();
                assert_eq!(mtx_current_owns(&mut mtx), 1);
                register(cnd, &mut mtx, flag);
                std::thread::spawn(move || flush()).join().unwrap();
                other();
                assert_eq!(flag.read_unaligned(), 0x5a5a5a5a);
                assert_eq!(mtx_current_owns(&mut mtx), 1);
                flush();
                assert_eq!(flag.read_unaligned(), 1);
                assert_eq!((ready[0], ready[5]), (0x5a, 0x5a));
                assert_eq!(mtx_current_owns(&mut mtx), 0);
                destroy(cnd);
                mtx_destroy(&mut mtx);
            }
        }
    }

    #[test]
    fn contenders_time_out_and_condition_waiters_survive_destroy() {
        unsafe {
            for dll in DLLS {
                let signal = entry!(dll, "_Cnd_signal", unsafe extern "win64" fn(CndArg) -> i32);
                let broadcast = entry!(
                    dll,
                    "_Cnd_broadcast",
                    unsafe extern "win64" fn(CndArg) -> i32
                );
                let wait = entry!(
                    dll,
                    "_Cnd_wait",
                    unsafe extern "win64" fn(CndArg, MtxArg) -> i32
                );
                let mut cnd = null_mut();
                let mut mtx = null_mut();
                assert_eq!(cnd_init(&mut cnd), 0);
                assert_eq!(mtx_init(&mut mtx, 5), 0);
                let (c, m) = (cnd as usize, mtx as usize);
                assert_eq!(mtx_lock(&mut mtx), 0);
                std::thread::spawn(move || {
                    let mut mtx = m as *mut Mtx;
                    assert_eq!(mtx_trylock(&mut mtx), BUSY);
                    assert_eq!(mtx_current_owns(&mut mtx), 0);
                    assert_eq!(mtx_unlock(&mut mtx), ERROR);
                    let mut t = Xtime { sec: 0, nsec: 0 };
                    crate::misc::msvcp_win::mpw_xtime_get(&mut t, 1);
                    t.nsec += 3_000_000;
                    assert_eq!(mtx_timedlock(&mut mtx, &t), TIMED_OUT);
                })
                .join()
                .unwrap();
                assert_eq!(mtx_unlock(&mut mtx), 0);
                for phase in 0..3 {
                    let mut workers = Vec::new();
                    for _ in 0..if phase == 0 { 1 } else { 3 } {
                        let (send, recv) = std::sync::mpsc::sync_channel(1);
                        workers.push(std::thread::spawn(move || {
                            let mut mtx = m as *mut Mtx;
                            let mut cnd = c as *mut Cnd;
                            assert_eq!(mtx_timedlock(&mut mtx, &deadline()), 0);
                            send.send(()).unwrap();
                            let status = if phase == 0 {
                                wait(&mut cnd, &mut mtx)
                            } else {
                                cnd_timedwait(&mut cnd, &mut mtx, &deadline())
                            };
                            let owned = mtx_current_owns(&mut mtx);
                            assert_eq!(mtx_unlock(&mut mtx), 0);
                            (status, owned)
                        }));
                        recv.recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                    // Each worker must release the mutex as part of its wait
                    // before the main thread can acquire it here.
                    assert_eq!(mtx_timedlock(&mut mtx, &deadline()), 0);
                    match phase {
                        0 => assert_eq!(signal(&mut cnd), 0),
                        1 => assert_eq!(broadcast(&mut cnd), 0),
                        _ => cnd_destroy(&mut cnd),
                    }
                    assert_eq!(mtx_unlock(&mut mtx), 0);
                    for worker in workers {
                        assert_eq!(worker.join().unwrap(), (0, 1));
                    }
                }
                mtx_destroy(&mut mtx);
            }
        }
    }

    static PLAIN_CALLS: AtomicI32 = AtomicI32::new(0);

    unsafe extern "win64" fn plain_callback() {
        PLAIN_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    #[repr(C)]
    struct OnceContext {
        flag: *mut i32,
        calls: AtomicI32,
        observed: AtomicI32,
        nested: i32,
    }

    unsafe extern "win64" fn once_callback(ctx: *mut OnceContext) {
        (*ctx).calls.fetch_add(1, Ordering::Relaxed);
        (*ctx)
            .observed
            .store((*ctx).flag.read_unaligned(), Ordering::Relaxed);
        call_once(
            addr_of_mut!((*ctx).nested),
            plain_callback as *const () as usize,
        );
        std::thread::yield_now();
    }

    unsafe extern "win64" fn method(this: *mut u8) {
        this.add(8).cast::<usize>().write_unaligned(this as usize);
    }

    #[test]
    fn call_once_preserves_zero_during_callback_and_do_call_dispatches_slot_zero() {
        unsafe {
            for dll in DLLS {
                let once = entry!(dll, "_Call_once", unsafe extern "win64" fn(*mut i32, usize));
                let once_ex = entry!(
                    dll,
                    "_Call_onceEx",
                    unsafe extern "win64" fn(*mut i32, usize, *mut c_void)
                );
                let invoke = entry!(dll, "_Do_call", unsafe extern "win64" fn(*mut c_void));
                let mut storage = [0x5au8; 6];
                let flag = storage.as_mut_ptr().add(1).cast::<i32>();
                let mut context = OnceContext {
                    flag,
                    calls: AtomicI32::new(0),
                    observed: AtomicI32::new(-1),
                    nested: 0,
                };
                PLAIN_CALLS.store(0, Ordering::Relaxed);
                flag.write_unaligned(0);
                let key = flag as usize;
                let ptr = (&mut context as *mut OnceContext) as usize;
                let workers: Vec<_> = (0..8)
                    .map(|_| {
                        std::thread::spawn(move || {
                            once_ex(
                                key as *mut i32,
                                once_callback as *const () as usize,
                                ptr as *mut c_void,
                            );
                        })
                    })
                    .collect();
                for worker in workers {
                    worker.join().unwrap();
                }
                assert_eq!(flag.read_unaligned(), 1);
                assert_eq!(context.calls.load(Ordering::Relaxed), 1);
                assert_eq!(context.observed.load(Ordering::Relaxed), 0);
                assert_eq!(context.nested, 1);
                flag.write_unaligned(-7);
                once(flag, plain_callback as *const () as usize);
                assert_eq!(flag.read_unaligned(), -7);
                assert_eq!(PLAIN_CALLS.load(Ordering::Relaxed), 1);
                flag.write_unaligned(0);
                once(flag, plain_callback as *const () as usize);
                assert_eq!(PLAIN_CALLS.load(Ordering::Relaxed), 2);
                assert_eq!((storage[0], storage[5]), (0x5a, 0x5a));

                let mut table = [0u8; 9];
                let vptr = table.as_mut_ptr().add(1).cast::<usize>();
                vptr.write_unaligned(method as *const () as usize);
                let mut storage = [0xcdu8; 18];
                let this = storage.as_mut_ptr().add(1);
                this.cast::<*mut usize>().write_unaligned(vptr);
                invoke(this.cast());
                assert_eq!(this.add(8).cast::<usize>().read_unaligned(), this as usize);
                assert_eq!((storage[0], storage[17]), (0xcd, 0xcd));
            }
        }
    }

    unsafe extern "win64" fn pad_worker(this: *mut Pad) -> u32 {
        let release = this
            .cast::<u8>()
            .add(size_of::<Pad>())
            .cast::<unsafe extern "win64" fn(*mut Pad)>()
            .read_unaligned();
        release(this);
        0x2a
    }

    #[test]
    fn pad_vptr_copy_assignment_and_worker_handoff() {
        unsafe {
            for dll in DLLS {
                let ctor = entry!(
                    dll,
                    "??0_Pad@std@@QEAA@XZ",
                    unsafe extern "win64" fn(*mut Pad) -> *mut Pad
                );
                let copy = entry!(
                    dll,
                    "??0_Pad@std@@QEAA@AEBV01@@Z",
                    unsafe extern "win64" fn(*mut Pad, *const Pad) -> *mut Pad
                );
                let assign = entry!(
                    dll,
                    "??4_Pad@std@@QEAAAEAV01@AEBV01@@Z",
                    unsafe extern "win64" fn(*mut Pad, *const Pad) -> *mut Pad
                );
                let dtor = entry!(
                    dll,
                    "??1_Pad@std@@QEAA@XZ",
                    unsafe extern "win64" fn(*mut Pad)
                );
                let launch = entry!(
                    dll,
                    "?_Launch@_Pad@std@@QEAAXPEAU_Thrd_imp_t@@@Z",
                    unsafe extern "win64" fn(*mut Pad, *mut ThrdT)
                );
                let release = entry!(
                    dll,
                    "?_Release@_Pad@std@@QEAAXXZ",
                    unsafe extern "win64" fn(*mut Pad)
                );
                let vptr = crate::lookup(dll, "??_7_Pad@std@@6B@")
                    .unwrap()
                    .cast::<Ptr>();
                let mut storage = [0xa5u8; 42];
                let this = storage.as_mut_ptr().add(1).cast::<Pad>();
                assert_eq!(ctor(this), this);
                assert_eq!(addr_of_mut!((*this).vtable).read_unaligned(), vptr);
                let mtx = addr_of_mut!((*this).mtx);
                assert_eq!(mtx_current_owns(mtx), 1);
                assert_eq!(addr_of_mut!((*this).launched).read_unaligned(), 0);

                let mut second = [0u8; 33];
                let other = second.as_mut_ptr().add(1).cast::<Pad>();
                assert_eq!(copy(other, this), other);
                assert_eq!(addr_of_mut!((*other).vtable).read_unaligned(), vptr);
                assert_eq!(
                    addr_of_mut!((*other).mtx).read_unaligned(),
                    mtx.read_unaligned()
                );
                assert_eq!(
                    addr_of_mut!((*other).cnd).read_unaligned(),
                    addr_of_mut!((*this).cnd).read_unaligned()
                );
                let custom = [Ptr(pad_worker as *const ())];
                addr_of_mut!((*other).vtable).write_unaligned(custom.as_ptr());
                assert_eq!(assign(other, this), other);
                assert_eq!(
                    addr_of_mut!((*other).vtable).read_unaligned(),
                    custom.as_ptr()
                );

                addr_of_mut!((*this).vtable).write_unaligned(custom.as_ptr());
                this.cast::<u8>()
                    .add(size_of::<Pad>())
                    .cast::<unsafe extern "win64" fn(*mut Pad)>()
                    .write_unaligned(release);
                let mut thread = ThrdT {
                    hnd: null_mut(),
                    id: 0,
                };
                launch(this, &mut thread);
                assert!(!thread.hnd.is_null());
                assert_eq!(addr_of_mut!((*this).launched).read_unaligned(), 1);
                assert_eq!(mtx_current_owns(mtx), 1);
                let mut result = -1;
                assert_eq!(crate::misc::msvcp140::_Thrd_join(&thread, &mut result), 0);
                assert_eq!(result, 0x2a);
                // As on Windows the shallow copy is not a second owner.
                dtor(this);
                assert_eq!((storage[0], storage[41]), (0xa5, 0xa5));
            }
        }
    }
    #[test]
    fn once_uses_three_states_on_unaligned_flags() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static FLAG_ADDR: AtomicUsize = AtomicUsize::new(0);
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn initialize() {
            let flag = FLAG_ADDR.load(Ordering::SeqCst) as *const i32;
            CALLS.fetch_add(flag.read_unaligned() as usize, Ordering::SeqCst);
        }
        let mut raw = [0xbdu8; 6];
        let callback = initialize as *const () as usize;
        unsafe {
            let flag = raw.as_mut_ptr().add(1).cast::<i32>();
            crate::register_native_va(callback as u64, callback);
            FLAG_ADDR.store(flag as usize, Ordering::SeqCst);
            CALLS.store(0, Ordering::SeqCst);
            flag.write_unaligned(0);
            once(flag, 0);
            once(std::ptr::null_mut(), callback);
            assert_eq!(flag.read_unaligned(), 0);
            once(flag, callback);
            assert_eq!(flag.read_unaligned(), 2);
            once(flag, callback);
            assert_eq!(CALLS.load(Ordering::SeqCst), 1);
            assert_eq!([raw[0], raw[5]], [0xbd; 2]);
        }
    }
}
