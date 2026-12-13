//! NT multiple-reader/single-writer resources (RTL_RWLOCK).
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/sync.c, dlls/ntdll/tests/sync.c
//! and include/{winternl,winnt}.h. Copyright 1996-1998 Marcus Meissner,
//! 1997-1999 Alexandre Julliard, 1999-2000 Juergen Schmied,
//! 2003 Eric Pouech, 2020 Zebediah Figura.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    RtlDeleteCriticalSection, RtlEnterCriticalSection, RtlInitializeCriticalSectionEx,
    RtlLeaveCriticalSection,
};
use crate::handles::{self, Semaphore, WaitResult};
use crate::{heap, sync::CriticalSection, teb, thread, types::HANDLE};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of, addr_of_mut};
use std::sync::{Arc, RwLock};

const MAX_WAITERS: u32 = 65535;
const FORCE_DEBUG_INFO: u32 = 0x1000_0000;

// Win64 ABI. This is caller storage and can be unaligned. The leading
// critical section is shared with RtlEnterCriticalSection, including its
// existing unaligned path. Do not create a Rust reference to this struct.
#[repr(C)]
struct Resource {
    cs: CriticalSection,
    shared: HANDLE,
    readers: u32,
    exclusive: HANDLE,
    writers: u32,
    active: i32,
    owner: usize,
    timeout_boost: u32,
    debug_info: *mut c_void,
}

const _: () = {
    assert!(size_of::<Resource>() == 96);
    assert!(offset_of!(Resource, cs) == 0);
    assert!(offset_of!(Resource, shared) == 40);
    assert!(offset_of!(Resource, readers) == 48);
    assert!(offset_of!(Resource, exclusive) == 56);
    assert!(offset_of!(Resource, writers) == 64);
    assert!(offset_of!(Resource, active) == 68);
    assert!(offset_of!(Resource, owner) == 72);
    assert!(offset_of!(Resource, timeout_boost) == 80);
    assert!(offset_of!(Resource, debug_info) == 88);
};

// Keep the actual objects and their original handles alive until deletion.
// Guest-writable handle or debug fields must never select what we free.
// Each operation borrows the registration across its entire call, including
// waits. No table lock is held during a wait or a guest CS acquisition.
struct Owned {
    shared: Arc<Semaphore>,
    exclusive: Arc<Semaphore>,
    shared_handle: usize,
    exclusive_handle: usize,
    cs_debug: usize,
}

static LIVE: RwLock<BTreeMap<usize, Arc<Owned>>> = RwLock::new(BTreeMap::new());

fn registered(p: *mut c_void) -> Option<Arc<Owned>> {
    thread::defer_read(&LIVE).get(&(p as usize)).cloned()
}

// Negative active counts are recursive exclusive holds. Positive counts
// include all readers already admitted by the last exclusive release.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    readers: u32,
    writers: u32,
    active: i32,
    owner: usize,
}

impl Counts {
    unsafe fn read(p: *mut Resource) -> Self {
        Self {
            readers: addr_of!((*p).readers).read_unaligned(),
            writers: addr_of!((*p).writers).read_unaligned(),
            active: addr_of!((*p).active).read_unaligned(),
            owner: addr_of!((*p).owner).read_unaligned(),
        }
    }

    unsafe fn write(self, p: *mut Resource) {
        addr_of_mut!((*p).readers).write_unaligned(self.readers);
        addr_of_mut!((*p).writers).write_unaligned(self.writers);
        addr_of_mut!((*p).active).write_unaligned(self.active);
        addr_of_mut!((*p).owner).write_unaligned(self.owner);
    }

    fn waiters(&mut self, exclusive: bool) -> &mut u32 {
        if exclusive {
            &mut self.writers
        } else {
            &mut self.readers
        }
    }

    // Signal while holding the CS, as in Wine. A returning waiter reenters
    // the same CS before it can observe or change the new counts.
    fn grant_waiters(&mut self, owned: &Owned, allow_readers: bool) -> bool {
        if self.active < 0 {
            return true;
        }
        if self.writers > 0 {
            if self.active != 0 {
                return true;
            }
            if owned.exclusive.release(1).is_none() {
                return false;
            }
            self.writers -= 1;
        } else if allow_readers {
            return self.admit_readers(owned);
        }
        true
    }

    fn admit_readers(&mut self, owned: &Owned) -> bool {
        if self.readers == 0 {
            return true;
        }
        if self.readers > MAX_WAITERS {
            return false;
        }
        // Keep the downgrading owner's share or a competing reader's share
        // if an interrupted writer returned its token. Reserve one additional
        // share for each awakened reader before another writer can enter.
        let Some(active) = self.active.checked_add(self.readers as i32) else {
            return false;
        };
        if owned.shared.release(self.readers as i32).is_none() {
            return false;
        }
        self.active = active;
        self.readers = 0;
        true
    }

    fn cancel_wait(&mut self, owned: &Owned, exclusive: bool) -> bool {
        let waiting = self.waiters(exclusive);
        if *waiting > 0 {
            *waiting -= 1;
            return true;
        }
        // A release may have won the race with an interrupted wait. Reclaim
        // the unconsumed token and undo any corresponding reader credit.
        if exclusive {
            if !owned.exclusive.try_take() {
                return true;
            }
        } else if self.active > 0 && owned.shared.try_take() {
            self.active -= 1;
        } else {
            return true;
        }
        self.grant_waiters(owned, exclusive)
    }
}

unsafe fn locked<T>(p: *mut c_void, update: impl FnOnce(&mut Counts) -> T) -> T {
    let _defer = thread::TerminateDeferGuard::enter();
    RtlEnterCriticalSection(p.cast());
    let before = Counts::read(p.cast());
    let mut counts = before;
    let result = update(&mut counts);
    if before != counts {
        counts.write(p.cast());
    }
    RtlLeaveCriticalSection(p.cast());
    result
}

pub unsafe extern "win64" fn RtlInitializeResource(resource: *mut c_void) {
    if resource.is_null() {
        return;
    }
    let mut live = thread::defer_write(&LIVE);
    if live.contains_key(&(resource as usize)) {
        drop(live);
        log::warn!("RtlInitializeResource: resource {resource:p} is already initialized");
        return;
    }

    let p = resource.cast::<Resource>();
    RtlInitializeCriticalSectionEx(resource.cast(), 0, FORCE_DEBUG_INFO);
    // This runtime normally uses the no-debug marker on a CS. Resources
    // request a Win64 RTL_CRITICAL_SECTION_DEBUG (48 bytes) with a back
    // pointer and an empty, circular ProcessLocksList. No host name escapes.
    let debug = heap::alloc(48, true).cast::<u8>();
    if !debug.is_null() {
        debug
            .add(8)
            .cast::<usize>()
            .write_unaligned(resource as usize);
        let list = debug.add(16) as usize;
        debug.add(16).cast::<usize>().write_unaligned(list);
        debug.add(24).cast::<usize>().write_unaligned(list);
        resource.cast::<usize>().write_unaligned(debug as usize);
    }

    let exclusive = Arc::new(Semaphore::new(0, MAX_WAITERS as i32, None));
    let shared = Arc::new(Semaphore::new(0, MAX_WAITERS as i32, None));
    let exclusive_handle = handles::insert(exclusive.clone());
    let shared_handle = handles::insert(shared.clone());
    addr_of_mut!((*p).shared).write_unaligned(shared_handle);
    addr_of_mut!((*p).exclusive).write_unaligned(exclusive_handle);
    addr_of_mut!((*p).timeout_boost).write_unaligned(0);
    addr_of_mut!((*p).debug_info).write_unaligned(std::ptr::null_mut());
    Counts::default().write(p);
    live.insert(
        resource as usize,
        Arc::new(Owned {
            shared,
            exclusive,
            shared_handle: shared_handle as usize,
            exclusive_handle: exclusive_handle as usize,
            cs_debug: debug as usize,
        }),
    );
}

pub unsafe extern "win64" fn RtlDeleteResource(resource: *mut c_void) {
    let _defer = thread::TerminateDeferGuard::enter();
    let mut live = thread::defer_write(&LIVE);
    let key = resource as usize;
    let Some(entry) = live.get_mut(&key) else {
        return;
    };
    // Deleting a busy resource is invalid. Never close a semaphore under a
    // sleeping thread, including a woken writer about to reacquire the CS.
    if Arc::get_mut(entry).is_none()
        || crate::sync::is_cs_locked(resource.cast())
        || Counts::read(resource.cast()) != Counts::default()
    {
        drop(live);
        log::warn!("RtlDeleteResource: resource {resource:p} is still in use");
        return;
    }
    let p = resource.cast::<Resource>();
    addr_of_mut!((*p).shared).write_unaligned(std::ptr::null_mut());
    addr_of_mut!((*p).exclusive).write_unaligned(std::ptr::null_mut());
    RtlDeleteCriticalSection(resource.cast());
    let Some(owned) = live.remove(&key) else {
        return;
    };
    drop(live);
    handles::close(owned.exclusive_handle as HANDLE);
    handles::close(owned.shared_handle as HANDLE);
    if owned.cs_debug != 0 {
        heap::free(owned.cs_debug as *mut c_void);
    }
}

enum Access {
    Shared,
    Exclusive,
    Upgrade,
}

unsafe fn acquire(p: *mut c_void, access: Access, wait: u8) -> u8 {
    // A semaphore wait can return early on a termination request. Defer
    // actual thread exit until we have fixed the queue and dropped the Arc.
    let _defer = thread::TerminateDeferGuard::enter();
    let Some(owned) = registered(p) else { return 0 };
    let tid = teb::thread_id() as usize;
    let exclusive = !matches!(access, Access::Shared);
    let mut upgrading = matches!(access, Access::Upgrade);
    let mut admitted_reader = false;
    loop {
        // Some(result) completes the call. None queues a non-alertable wait.
        let result = locked(p, |counts| {
            if upgrading {
                if counts.active <= 0 || (counts.active > 1 && counts.writers >= MAX_WAITERS) {
                    return Some(0);
                }
                // A sole reader switches ownership inside this CS. When
                // contended, relinquish exactly one shared claim before
                // queuing. Subsequent retries are ordinary writer attempts.
                counts.active -= 1;
                upgrading = false;
            }
            if counts.active < 0 && counts.owner == tid {
                // A shared acquire by the exclusive owner also recurses.
                let Some(n) = counts.active.checked_sub(1) else {
                    return Some(0);
                };
                counts.active = n;
                return Some(1);
            }
            if exclusive && counts.active == 0 {
                counts.active = -1;
                counts.owner = tid;
                return Some(1);
            }
            if !exclusive && counts.active >= 0 {
                if !admitted_reader {
                    let Some(n) = counts.active.checked_add(1) else {
                        return Some(0);
                    };
                    counts.active = n;
                }
                return Some(1);
            }
            let waiting = counts.waiters(exclusive);
            if wait == 0 || *waiting >= MAX_WAITERS {
                return Some(0);
            }
            *waiting += 1;
            None
        });
        if let Some(result) = result {
            return result;
        }

        // Use the runtime's bounded adaptive spin and semaphore parking.
        // A writer must retry because another caller can acquire first.
        let sem = if exclusive {
            &owned.exclusive
        } else {
            &owned.shared
        };
        if !matches!(sem.wait_single_fast(None), WaitResult::Object(0)) {
            if !locked(p, |c| c.cancel_wait(&owned, exclusive)) {
                log::error!("failed to transfer interrupted resource wait on {p:p}");
            }
            return 0;
        }
        admitted_reader = !exclusive;
    }
}

pub unsafe extern "win64" fn RtlAcquireResourceExclusive(resource: *mut c_void, wait: u8) -> u8 {
    acquire(resource, Access::Exclusive, wait)
}

pub unsafe extern "win64" fn RtlAcquireResourceShared(resource: *mut c_void, wait: u8) -> u8 {
    acquire(resource, Access::Shared, wait)
}

// Wine 12.0-rc2 ntdll.spec lists the conversions as stubs. Signatures and
// upgrade semantics follow System Informer phnt/include/ntrtl.h and the
// ReactOS NDK rtlfuncs.h. Shared ownership is counted, so the caller must
// balance nested holds before converting its one remaining share.
pub unsafe extern "win64" fn RtlConvertSharedToExclusive(resource: *mut c_void) {
    if acquire(resource, Access::Upgrade, 1) == 0 {
        log::warn!("RtlConvertSharedToExclusive: cannot upgrade {resource:p}");
    }
}

pub unsafe extern "win64" fn RtlConvertExclusiveToShared(resource: *mut c_void) {
    let _defer = thread::TerminateDeferGuard::enter();
    let Some(owned) = registered(resource) else {
        return;
    };
    let tid = teb::thread_id() as usize;
    let signalled = locked(resource, |counts| {
        // Do not discard recursive holds or downgrade a foreign writer.
        if counts.active != -1 || counts.owner != tid {
            return true;
        }
        counts.active = 1;
        counts.owner = 0;
        // This owner retains shared access. Queued readers can join it
        // immediately, while writers still need to wait for the last reader.
        counts.admit_readers(&owned)
    });
    if !signalled {
        log::error!("RtlConvertExclusiveToShared: failed to wake readers on {resource:p}");
    }
}

pub unsafe extern "win64" fn RtlReleaseResource(resource: *mut c_void) {
    let _defer = thread::TerminateDeferGuard::enter();
    let Some(owned) = registered(resource) else {
        return;
    };
    let tid = teb::thread_id() as usize;
    let signalled = locked(resource, |counts| {
        let writer = counts.active < 0;
        if writer && counts.owner == tid {
            counts.active += 1;
        } else if counts.active > 0 {
            counts.active -= 1;
        } else {
            return true;
        }
        if counts.active == 0 {
            counts.owner = 0;
        }
        counts.grant_waiters(&owned, writer)
    });
    if !signalled {
        log::error!("RtlReleaseResource: failed to wake waiters on {resource:p}");
    }
}

pub unsafe extern "win64" fn RtlDumpResource(resource: *mut c_void) {
    let _defer = thread::TerminateDeferGuard::enter();
    let Some(_owned) = registered(resource) else {
        return;
    };
    let state = locked(resource, |counts| *counts);
    log::error!(
        "{resource:p}: active count = {} waiting readers = {} waiting writers = {} owner thread = {:#x}",
        state.active, state.readers, state.writers, state.owner
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn registration_uses_boolean_arguments_and_results() {
        type Mutate = unsafe extern "win64" fn(*mut c_void);
        type Acquire = unsafe extern "win64" fn(*mut c_void, u8) -> u8;
        for (name, address) in [
            (
                "RtlInitializeResource",
                RtlInitializeResource as Mutate as *const (),
            ),
            (
                "RtlDeleteResource",
                RtlDeleteResource as Mutate as *const (),
            ),
            ("RtlDumpResource", RtlDumpResource as Mutate as *const ()),
            (
                "RtlReleaseResource",
                RtlReleaseResource as Mutate as *const (),
            ),
            (
                "RtlAcquireResourceExclusive",
                RtlAcquireResourceExclusive as Acquire as *const (),
            ),
            (
                "RtlAcquireResourceShared",
                RtlAcquireResourceShared as Acquire as *const (),
            ),
            (
                "RtlConvertExclusiveToShared",
                RtlConvertExclusiveToShared as Mutate as *const (),
            ),
            (
                "RtlConvertSharedToExclusive",
                RtlConvertSharedToExclusive as Mutate as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("ntdll.dll", name), Some(address), "{name}");
        }
    }

    #[test]
    fn odd_address_lifetime_and_recursion() {
        unsafe {
            let mut storage = [0xcdu8; 98];
            let p = storage.as_mut_ptr().add(1).cast::<c_void>();
            let saved = teb::last_error();
            teb::set_last_error(0x7012);
            assert_eq!(RtlAcquireResourceShared(null_mut(), 1), 0);
            assert_eq!(RtlAcquireResourceExclusive(p, 0), 0);
            RtlInitializeResource(p);
            let raw = p.cast::<u8>();
            let debug = raw.cast::<*mut u8>().read_unaligned();
            assert!(!debug.is_null() && debug as usize != usize::MAX);
            assert_eq!(debug.add(8).cast::<usize>().read_unaligned(), p as usize);
            assert_eq!(
                debug.add(16).cast::<usize>().read_unaligned(),
                debug.add(16) as usize
            );
            let shared = raw.add(40).cast::<HANDLE>().read_unaligned();
            let exclusive = raw.add(56).cast::<HANDLE>().read_unaligned();
            assert_ne!(shared, exclusive);
            for h in [shared, exclusive] {
                let sem = handles::get_as::<Semaphore>(h).unwrap();
                assert_eq!(sem.max, 65535);
                assert!(!sem.try_take());
            }
            assert_eq!(RtlAcquireResourceShared(p, 0), 1);
            assert_eq!(RtlAcquireResourceShared(p, 0), 1);
            assert_eq!(RtlAcquireResourceExclusive(p, 0), 0);
            assert_eq!(raw.add(68).cast::<i32>().read_unaligned(), 2);
            RtlReleaseResource(p);
            RtlReleaseResource(p);
            assert_eq!(RtlAcquireResourceExclusive(p, 0), 1);
            assert_eq!(RtlAcquireResourceExclusive(p, 0), 1);
            assert_eq!(RtlAcquireResourceShared(p, 0), 1);
            RtlDumpResource(p);
            RtlDeleteResource(p);
            assert_eq!(raw.add(68).cast::<i32>().read_unaligned(), -3);
            assert_eq!(
                raw.add(72).cast::<usize>().read_unaligned(),
                teb::thread_id() as usize
            );
            for _ in 0..3 {
                RtlReleaseResource(p);
            }
            assert_eq!(raw.add(68).cast::<i32>().read_unaligned(), 0);
            assert_eq!(raw.add(72).cast::<usize>().read_unaligned(), 0);
            RtlDeleteResource(p);
            assert!(handles::get(shared).is_none() && handles::get(exclusive).is_none());
            assert_eq!(raw.cast::<usize>().read_unaligned(), 0);
            assert_eq!(RtlAcquireResourceExclusive(p, 1), 0);
            RtlDeleteResource(p);
            RtlInitializeResource(p);
            assert_eq!(RtlAcquireResourceShared(p, 0), 1);
            RtlConvertSharedToExclusive(p);
            assert_eq!(raw.add(68).cast::<i32>().read_unaligned(), -1);
            assert_eq!(
                raw.add(72).cast::<usize>().read_unaligned(),
                teb::thread_id() as usize
            );
            RtlConvertExclusiveToShared(p);
            assert_eq!(raw.add(68).cast::<i32>().read_unaligned(), 1);
            assert_eq!(raw.add(72).cast::<usize>().read_unaligned(), 0);
            RtlReleaseResource(p);
            RtlDeleteResource(p);
            RtlConvertExclusiveToShared(p);
            assert!(registered(p).is_none());
            assert_eq!((storage[0], storage[97]), (0xcd, 0xcd));
            assert_eq!(teb::last_error(), 0x7012);
            teb::set_last_error(saved);
        }
    }

    #[test]
    fn deletion_cannot_close_a_replaced_handle() {
        unsafe {
            let mut storage = [0u64; 12];
            let p = storage.as_mut_ptr().cast::<c_void>();
            RtlInitializeResource(p);
            let slot = p.cast::<u8>().add(40).cast::<HANDLE>();
            let original = slot.read_unaligned();
            let other = handles::insert(Arc::new(Semaphore::new(0, 1, None)));
            slot.write_unaligned(other);
            RtlDeleteResource(p);
            assert!(handles::get(original).is_none());
            assert!(handles::close(other));
        }
    }

    #[test]
    fn interrupted_wait_returns_unused_semaphore_credits() {
        unsafe {
            let mut storage = [0u64; 12];
            let p = storage.as_mut_ptr().cast::<c_void>();
            RtlInitializeResource(p);
            let owned = registered(p).unwrap();
            // Exercise both orders of queue cancellation and release without
            // terminating any thread or relying on a timing window.
            let mut counts = Counts {
                readers: 2,
                writers: 2,
                ..Counts::default()
            };
            assert!(counts.cancel_wait(&owned, false));
            assert!(counts.cancel_wait(&owned, true));
            assert_eq!((counts.readers, counts.writers), (1, 1));
            assert!(counts.grant_waiters(&owned, true));
            assert_eq!((counts.readers, counts.writers), (1, 0));
            assert!(counts.cancel_wait(&owned, true));
            assert!(!owned.exclusive.try_take());
            assert_eq!((counts.readers, counts.active), (0, 1));
            counts.writers = 1;
            assert!(counts.cancel_wait(&owned, false));
            assert!(!owned.shared.try_take());
            assert_eq!((counts.active, counts.writers), (0, 0));
            assert!(owned.exclusive.try_take());
            counts.writers = 1;
            counts.readers = 1;
            assert!(counts.grant_waiters(&owned, true));
            counts.active = 1; // competing reader before the writer returns
            assert!(counts.cancel_wait(&owned, true));
            assert_eq!((counts.active, counts.readers), (2, 0));
            assert!(owned.shared.try_take());
            drop(owned);
            RtlDeleteResource(p);
            assert!(registered(p).is_none());
        }
    }

    const TIMEOUT: Duration = Duration::from_secs(5);

    unsafe fn await_queue(p: *mut c_void, readers: u32, writers: u32) {
        let start = Instant::now();
        loop {
            let observed = locked(p, |c| (c.readers, c.writers));
            if observed == (readers, writers) {
                return;
            }
            assert!(start.elapsed() < TIMEOUT, "resource queue was {observed:?}");
            std::thread::yield_now();
        }
    }

    #[test]
    fn downgrade_admits_readers_that_then_compete_to_upgrade() {
        unsafe {
            let storage = Box::into_raw(Box::new([0u64; 12]));
            let p = storage.cast::<c_void>();
            let address = p as usize;
            RtlInitializeResource(p);
            assert_eq!(RtlAcquireResourceExclusive(p, 0), 1);
            let (ready, acquired) = mpsc::channel();
            let mut workers = Vec::new();
            for _ in 0..2 {
                let ready = ready.clone();
                workers.push(std::thread::spawn(move || {
                    let p = address as *mut c_void;
                    assert_eq!(RtlAcquireResourceShared(p, 1), 1);
                    RtlConvertSharedToExclusive(p);
                    let tid = teb::thread_id() as usize;
                    assert_eq!(locked(p, |c| (c.active, c.owner)), (-1, tid));
                    assert_eq!(RtlAcquireResourceShared(p, 0), 1);
                    RtlConvertExclusiveToShared(p);
                    assert_eq!(locked(p, |c| (c.active, c.owner)), (-2, tid));
                    RtlReleaseResource(p);
                    let (release, finish) = mpsc::channel();
                    ready.send((tid, release)).unwrap();
                    let _ = finish.recv_timeout(TIMEOUT);
                    RtlReleaseResource(p);
                }));
            }
            await_queue(p, 2, 0);
            RtlConvertExclusiveToShared(p);
            await_queue(p, 0, 2);
            assert_eq!(locked(p, |c| (c.active, c.owner)), (1, 0));
            RtlDeleteResource(p);
            assert!(registered(p).is_some());
            RtlReleaseResource(p);
            for _ in 0..2 {
                let (tid, release) = acquired.recv_timeout(TIMEOUT).unwrap();
                RtlConvertExclusiveToShared(p); // foreign owner
                assert_eq!(locked(p, |c| (c.active, c.owner)), (-1, tid));
                assert_eq!(RtlAcquireResourceShared(p, 0), 0);
                release.send(()).unwrap();
            }
            for worker in workers {
                worker.join().unwrap();
            }
            RtlDeleteResource(p);
            assert!(registered(p).is_none());
            drop(Box::from_raw(storage));
        }
    }

    #[test]
    fn waiting_writer_precedes_credited_readers() {
        unsafe {
            // Keep caller storage alive until all guest operations have
            // returned, even in the event of a test timeout.
            let storage = Box::into_raw(Box::new([0u64; 12]));
            let p = storage.cast::<c_void>();
            let address = p as usize;
            RtlInitializeResource(p);
            assert_eq!(RtlAcquireResourceExclusive(p, 0), 1);
            let (ready, acquired) = mpsc::channel();
            let mut workers = Vec::new();
            for id in 0..3 {
                let (release, finish) = mpsc::channel();
                let ready = ready.clone();
                let worker = std::thread::spawn(move || {
                    let p = address as *mut c_void;
                    let immediate = if id == 2 {
                        RtlAcquireResourceExclusive(p, 0)
                    } else {
                        RtlAcquireResourceShared(p, 0)
                    };
                    assert_eq!(immediate, 0);
                    let ok = if id == 2 {
                        RtlAcquireResourceExclusive(p, 1)
                    } else {
                        RtlAcquireResourceShared(p, 1)
                    };
                    assert_eq!(ok, 1);
                    ready.send(id).unwrap();
                    let _ = finish.recv_timeout(TIMEOUT);
                    RtlReleaseResource(p);
                });
                workers.push((release, worker));
            }
            await_queue(p, 2, 1);
            RtlReleaseResource(p);
            assert_eq!(acquired.recv_timeout(TIMEOUT), Ok(2));
            assert_eq!(RtlAcquireResourceShared(p, 0), 0);
            workers[2].0.send(()).unwrap();
            let a = acquired.recv_timeout(TIMEOUT).unwrap();
            let b = acquired.recv_timeout(TIMEOUT).unwrap();
            assert_ne!(a, b);
            assert_eq!(locked(p, |c| (c.active, c.readers, c.writers)), (2, 0, 0));
            assert_eq!(RtlAcquireResourceExclusive(p, 0), 0);
            workers[0].0.send(()).unwrap();
            workers[1].0.send(()).unwrap();
            for (_, worker) in workers {
                worker.join().unwrap();
            }
            assert_eq!(RtlAcquireResourceExclusive(p, 0), 1);
            RtlReleaseResource(p);
            RtlDeleteResource(p);
            assert!(registered(p).is_none());
            drop(Box::from_raw(storage));
        }
    }

    #[test]
    fn last_shared_release_wakes_writer_without_blocking_other_readers() {
        unsafe {
            let storage = Box::into_raw(Box::new([0u64; 12]));
            let p = storage.cast::<c_void>();
            let address = p as usize;
            RtlInitializeResource(p);
            assert_eq!(RtlAcquireResourceShared(p, 0), 1);
            let (tx, rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let p = address as *mut c_void;
                let acquired = RtlAcquireResourceExclusive(p, 1);
                if acquired != 0 {
                    RtlReleaseResource(p);
                }
                tx.send(acquired).unwrap();
            });
            await_queue(p, 0, 1);
            assert_eq!(RtlAcquireResourceShared(p, 0), 1);
            RtlReleaseResource(p);
            assert!(rx.try_recv().is_err());
            RtlReleaseResource(p);
            assert_eq!(rx.recv_timeout(TIMEOUT), Ok(1));
            worker.join().unwrap();
            RtlDeleteResource(p);
            assert!(registered(p).is_none());
            drop(Box::from_raw(storage));
        }
    }
}
