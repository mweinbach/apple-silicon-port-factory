// Wine 12.0-rc2 dlls/msvcrt/concurrency.c, Copyright 2017 Piotr Caban
// (LGPL-2.1-or-later). The reader/writer ABI and writer preference follow
// MSVC 14.16.27023 include/concrt.h, details::_ReaderWriterLock.
// The inline _HasWriteLock method tests the first LONG directly. An SRWLOCK
// has the same size but a different bit pattern and cannot replace it.

use std::sync::{Condvar, Mutex, MutexGuard};

// Use address-striped gates for byte-packed objects. Only the state transition
// takes the metadata lock. No guard is held while the guest owns its lock.
struct Gate {
    lock: Mutex<()>,
    changed: Condvar,
}

impl Gate {
    fn enter(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn wait<'a>(&self, guard: MutexGuard<'a, ()>) -> MutexGuard<'a, ()> {
        self.changed.wait(guard).unwrap_or_else(|e| e.into_inner())
    }
}

fn gate<T>(addr: *mut T) -> &'static Gate {
    static GATES: [Gate; 64] = [const {
        Gate {
            lock: Mutex::new(()),
            changed: Condvar::new(),
        }
    }; 64];
    &GATES[(addr as usize >> 3) % GATES.len()]
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct DetailsReaderWriterLock {
    pub(super) state: i32,
    pub(super) writers: i32,
}

const _: () = assert!(size_of::<DetailsReaderWriterLock>() == 8);

pub(super) unsafe extern "win64" fn details_rwl_ctor(
    this: *mut DetailsReaderWriterLock,
) -> *mut DetailsReaderWriterLock {
    if !this.is_null() {
        this.write_unaligned(DetailsReaderWriterLock {
            state: 0,
            writers: 0,
        });
    }
    this
}

pub(super) unsafe extern "win64" fn details_rwl_acquire_read(this: *mut DetailsReaderWriterLock) {
    if this.is_null() {
        return;
    }
    let g = gate(this);
    let mut guard = g.enter();
    loop {
        let mut value = this.read_unaligned();
        if value.writers == 0 && (0..i32::MAX).contains(&value.state) {
            value.state += 1;
            this.write_unaligned(value);
            return;
        }
        guard = g.wait(guard);
    }
}

pub(super) unsafe extern "win64" fn details_rwl_acquire_write(this: *mut DetailsReaderWriterLock) {
    if this.is_null() {
        return;
    }
    let g = gate(this);
    let mut guard = g.enter();
    let mut value = this.read_unaligned();
    while value.writers == i32::MAX {
        guard = g.wait(guard);
        value = this.read_unaligned();
    }
    // Announce the writer before waiting for existing readers to drain.
    value.writers += 1;
    this.write_unaligned(value);
    while value.state != 0 {
        guard = g.wait(guard);
        value = this.read_unaligned();
    }
    value.state = -1;
    this.write_unaligned(value);
}

pub(super) unsafe extern "win64" fn details_rwl_try_acquire_write(
    this: *mut DetailsReaderWriterLock,
) -> u8 {
    if this.is_null() {
        return 0;
    }
    let _guard = gate(this).enter();
    let mut value = this.read_unaligned();
    if value.state != 0 || value.writers == i32::MAX {
        return 0;
    }
    value.writers += 1;
    value.state = -1;
    this.write_unaligned(value);
    1
}

pub(super) unsafe extern "win64" fn details_rwl_release_read(this: *mut DetailsReaderWriterLock) {
    if this.is_null() {
        return;
    }
    let g = gate(this);
    let _guard = g.enter();
    let mut value = this.read_unaligned();
    if value.state <= 0 {
        log::warn!("concrt140: releasing an unheld read lock");
        return;
    }
    value.state -= 1;
    this.write_unaligned(value);
    if value.state == 0 || value.state == i32::MAX - 1 {
        g.changed.notify_all();
    }
}

pub(super) unsafe extern "win64" fn details_rwl_release_write(this: *mut DetailsReaderWriterLock) {
    if this.is_null() {
        return;
    }
    let g = gate(this);
    let _guard = g.enter();
    let mut value = this.read_unaligned();
    if value.state != -1 || value.writers <= 0 {
        log::warn!("concrt140: releasing an unheld write lock");
        return;
    }
    value.state = 0;
    value.writers -= 1;
    this.write_unaligned(value);
    g.changed.notify_all();
}

// MSVC 14.16 include/concrt.h declares _SpinLock (lines 525–539) as
// an RAII guard borrowing a volatile LONG and _ReentrantLock (808–852)
// as a thread-recursive spin lock containing two LONGs. An external caller
// can also release the borrowed flag directly, so a wait cannot rely on an
// internal condition-variable notification.
use crate::kernel32::threads::GetCurrentThreadId;
use std::ptr::addr_of_mut;
use std::sync::atomic::{AtomicU32, Ordering};

unsafe fn claim(word: *mut u32, free: u32, value: u32) -> u32 {
    if word.is_aligned() {
        return AtomicU32::from_ptr(word)
            .compare_exchange(free, value, Ordering::Acquire, Ordering::Relaxed)
            .unwrap_or_else(|prior| prior);
    }
    let _guard = gate(word).enter();
    let prior = word.read_unaligned();
    if prior == free {
        word.write_unaligned(value);
    }
    prior
}

unsafe fn release_word(word: *mut u32, value: u32) {
    if word.is_aligned() {
        AtomicU32::from_ptr(word).store(value, Ordering::Release);
    } else {
        let _guard = gate(word).enter();
        word.write_unaligned(value);
    }
}

fn spin_until(mut ready: impl FnMut() -> bool) {
    let mut spins = 0u32;
    while !ready() {
        if spins < 64 {
            std::hint::spin_loop();
            spins += 1;
        } else {
            std::thread::yield_now();
            spins = 0;
        }
    }
}

pub(super) unsafe extern "win64" fn spin_lock_ctor(
    this: *mut *mut u32,
    flag: *mut u32,
) -> *mut *mut u32 {
    if this.is_null() || flag.is_null() {
        return std::ptr::null_mut();
    }
    this.write_unaligned(flag);
    spin_until(|| claim(flag, 0, 1) == 0);
    this
}

pub(super) unsafe extern "win64" fn spin_lock_dtor(this: *mut *mut u32) {
    if !this.is_null() {
        let flag = this.read_unaligned();
        if !flag.is_null() {
            this.write_unaligned(std::ptr::null_mut());
            release_word(flag, 0);
        }
    }
}

#[repr(C)]
pub(super) struct ReentrantLock {
    count: u32,
    owner: u32,
}
const _: () = assert!(size_of::<ReentrantLock>() == 8);

// The owner is private to these methods. Use the same unowned sentinel
// as Wine's _ReentrantPPLLock.
const UNOWNED: u32 = u32::MAX;

pub(super) unsafe extern "win64" fn reentrant_ctor(this: *mut ReentrantLock) -> *mut ReentrantLock {
    if !this.is_null() {
        this.write_unaligned(ReentrantLock {
            count: 0,
            owner: UNOWNED,
        });
    }
    this
}

unsafe fn take_reentrant(this: *mut ReentrantLock, tid: u32) -> bool {
    let prior = claim(addr_of_mut!((*this).owner), UNOWNED, tid);
    if prior != UNOWNED && prior != tid {
        return false;
    }
    // The recursion count is touched only while this thread owns the lock.
    let count = addr_of_mut!((*this).count);
    count.write_unaligned(count.read_unaligned().wrapping_add(1));
    true
}

pub(super) unsafe extern "win64" fn reentrant_acquire(this: *mut ReentrantLock) {
    if !this.is_null() {
        let tid = GetCurrentThreadId();
        spin_until(|| take_reentrant(this, tid));
    }
}

pub(super) unsafe extern "win64" fn reentrant_try_acquire(this: *mut ReentrantLock) -> u8 {
    u8::from(!this.is_null() && take_reentrant(this, GetCurrentThreadId()))
}

pub(super) unsafe extern "win64" fn reentrant_release(this: *mut ReentrantLock) {
    if this.is_null() {
        return;
    }
    let tid = GetCurrentThreadId();
    let word = addr_of_mut!((*this).owner);
    if claim(word, tid, tid) != tid {
        log::warn!("concrt140: releasing a spin lock owned by another thread");
        return;
    }
    let count = addr_of_mut!((*this).count);
    let remaining = count.read_unaligned().wrapping_sub(1);
    count.write_unaligned(remaining);
    if remaining == 0 {
        release_word(word, UNOWNED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    macro_rules! api {
        ($name:literal, $ty:ty) => {
            std::mem::transmute::<*const (), $ty>(crate::lookup("concrt140.dll", $name).unwrap())
        };
    }

    #[test]
    fn reentrant_spin_lock_tracks_owner_and_releases_only_at_final_depth() {
        unsafe {
            let ctor = api!(
                "??0_ReentrantLock@details@Concurrency@@QEAA@XZ",
                unsafe extern "win64" fn(*mut ReentrantLock) -> *mut ReentrantLock
            );
            let acquire = api!(
                "?_Acquire@_ReentrantLock@details@Concurrency@@QEAAXXZ",
                unsafe extern "win64" fn(*mut ReentrantLock)
            );
            let attempt = api!(
                "?_TryAcquire@_ReentrantLock@details@Concurrency@@QEAA_NXZ",
                unsafe extern "win64" fn(*mut ReentrantLock) -> u8
            );
            let release = api!(
                "?_Release@_ReentrantLock@details@Concurrency@@QEAAXXZ",
                unsafe extern "win64" fn(*mut ReentrantLock)
            );
            assert_eq!(attempt(null_mut()), 0);
            let mut bytes = [0xabu8; 13];
            for shift in [0, 1] {
                let ptr = bytes.as_mut_ptr();
                let start = ptr.align_offset(4) + shift;
                let lock = ptr.add(start).cast::<ReentrantLock>();
                assert_eq!(ctor(lock), lock);
                assert_eq!(attempt(lock), 1);
                acquire(lock);
                assert_eq!(addr_of_mut!((*lock).count).read_unaligned(), 2);
                release(lock);
                let addr = lock as usize;
                let (send, recv) = std::sync::mpsc::channel();
                let worker = std::thread::spawn(move || {
                    let p = addr as *mut ReentrantLock;
                    send.send(attempt(p)).unwrap();
                    acquire(p);
                    assert_eq!(attempt(p), 1);
                    release(p);
                    release(p);
                });
                assert_eq!(recv.recv().unwrap(), 0);
                release(lock);
                worker.join().unwrap();
                assert_eq!(addr_of_mut!((*lock).count).read_unaligned(), 0);
                assert_eq!(attempt(lock), 1);
                release(lock);
                assert_eq!(bytes[start + 8], 0xab);
            }
        }
    }

    #[test]
    fn scoped_spin_lock_uses_the_borrowed_flag() {
        unsafe {
            let ctor = api!(
                "??0_SpinLock@details@Concurrency@@QEAA@AECJ@Z",
                unsafe extern "win64" fn(*mut *mut u32, *mut u32) -> *mut *mut u32
            );
            let dtor = api!(
                "??1_SpinLock@details@Concurrency@@QEAA@XZ",
                unsafe extern "win64" fn(*mut *mut u32)
            );
            let mut flag_bytes = [0xa5u8; 6];
            let flag = flag_bytes.as_mut_ptr().add(1).cast::<u32>();
            flag.write_unaligned(0);
            let mut guard = [0x5au8; 10];
            let this = guard.as_mut_ptr().add(1).cast::<*mut u32>();
            assert!(ctor(this, null_mut()).is_null());
            assert_eq!(ctor(this, flag), this);
            assert_eq!(this.read_unaligned(), flag);
            assert_ne!(flag.read_unaligned(), 0);
            dtor(this);
            assert_eq!(flag.read_unaligned(), 0);
            assert_eq!((guard[0], guard[9]), (0x5a, 0x5a));
            assert_eq!((flag_bytes[0], flag_bytes[5]), (0xa5, 0xa5));
        }
    }
}
