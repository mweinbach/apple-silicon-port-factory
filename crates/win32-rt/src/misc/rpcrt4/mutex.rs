//! I_RPC_MUTEX uses the same recursive mutex and abandonment handling as
//! CreateMutexW. The Win64 rpcdcep.h API takes a slot for lazy creation
//! and the resulting opaque value for release and deletion.

use super::{readable_slot, writable_slot, INVALID_ARG, OUT_OF_MEMORY};
use crate::handles::{self, MutexObj, WaitResult};
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

const NOT_OWNER: i32 = 288;
const IN_PROGRESS: i32 = 1791;
type Result<T> = std::result::Result<T, i32>;

struct Entry {
    object: Arc<MutexObj>,
    // Keep a handle live for thread-exit abandonment. This handle is
    // private. Only the opaque RPC value is published to the caller.
    handle: usize,
}

impl Drop for Entry {
    fn drop(&mut self) {
        let handle = self.handle as _;
        if handles::get_as::<MutexObj>(handle).is_some_and(|obj| Arc::ptr_eq(&obj, &self.object)) {
            handles::close(handle);
        }
    }
}

#[derive(Default)]
struct Registry {
    serial: u32,
    entries: HashMap<usize, Arc<Entry>>,
}

static MUTEXES: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);
static GLOBAL_EXTERNAL: LazyLock<Arc<MutexObj>> =
    LazyLock::new(|| Arc::new(MutexObj::new(0, 0, None)));

pub(super) fn request_global() -> Result<()> {
    crate::thread::ensure_current_thread_object();
    match handles::wait_for(&[GLOBAL_EXTERNAL.clone()], false, u32::MAX, false) {
        WaitResult::Object(0) | WaitResult::Abandoned(0) => Ok(()),
        WaitResult::Failed(e) => Err(e as i32),
        _ => Err(INVALID_ARG),
    }
}

pub(super) fn clear_global() -> Result<()> {
    GLOBAL_EXTERNAL
        .release(crate::teb::thread_id())
        .then_some(())
        .ok_or(NOT_OWNER)
}

unsafe fn acquire_slot(slot: *mut usize) -> Result<Arc<Entry>> {
    if !readable_slot(slot) || !writable_slot(slot) {
        return Err(INVALID_ARG);
    }
    // Serialize the initial unaligned load/create/store with other users of
    // this slot. Holding this lock across a wait would block the releaser.
    let mut registry = defer_lock(&MUTEXES);
    let value = slot.read_unaligned();
    if value != 0 {
        return registry.entries.get(&value).cloned().ok_or(INVALID_ARG);
    }
    registry.entries.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
    registry.serial = registry.serial.checked_add(1).ok_or(OUT_OF_MEMORY)?;
    let value = 0x5250_434d_0000_0000usize | registry.serial as usize;
    let object = Arc::new(MutexObj::new(0, 0, None));
    let handle = handles::insert(object.clone()) as usize;
    if handle == 0 {
        return Err(OUT_OF_MEMORY);
    }
    let entry = Arc::new(Entry { object, handle });
    registry.entries.insert(value, entry.clone());
    slot.write_unaligned(value);
    Ok(entry)
}

pub(super) unsafe fn request(slot: *mut usize) -> Result<()> {
    crate::thread::ensure_current_thread_object();
    let entry = acquire_slot(slot)?;
    match handles::wait_for(&[entry.object.clone()], false, u32::MAX, false) {
        WaitResult::Object(0) | WaitResult::Abandoned(0) => Ok(()),
        WaitResult::Failed(e) => Err(e as i32),
        _ => Err(INVALID_ARG),
    }
}

pub(super) fn clear(id: usize) -> Result<()> {
    let entry = defer_lock(&MUTEXES)
        .entries
        .get(&id)
        .cloned()
        .ok_or(INVALID_ARG)?;
    entry
        .object
        .release(crate::teb::thread_id())
        .then_some(())
        .ok_or(NOT_OWNER)
}

pub(super) fn delete(id: usize) -> Result<()> {
    let retired = {
        let mut registry = defer_lock(&MUTEXES);
        let entry = registry.entries.get(&id).ok_or(INVALID_ARG)?;
        // Pending waiters and releasers each hold a reference. A successful
        // wait leaves the recursion count nonzero until the final release.
        if Arc::strong_count(entry) != 1 || entry.object.state.get(&handles::wait_lock()).1 != 0 {
            return Err(IN_PROGRESS);
        }
        registry.entries.remove(&id)
    };
    drop(retired);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn unaligned_slot_reuses_one_recursive_mutex_and_rejects_stale_ids() {
        unsafe {
            let mut raw = [0u8; 10];
            let slot = raw.as_mut_ptr().add(1).cast::<usize>();
            request(slot).unwrap();
            let first = slot.read_unaligned();
            request(slot).unwrap();
            assert_eq!(slot.read_unaligned(), first);
            assert_eq!(delete(first), Err(IN_PROGRESS));
            clear(first).unwrap();
            assert_eq!(delete(first), Err(IN_PROGRESS));
            clear(first).unwrap();
            assert_eq!(clear(first), Err(NOT_OWNER));
            delete(first).unwrap();
            assert_eq!(request(slot), Err(INVALID_ARG));
            assert_eq!(slot.read_unaligned(), first);
            assert_eq!((raw[0], raw[9]), (0, 0));
            assert_eq!(request(std::ptr::null_mut()), Err(INVALID_ARG));
        }
    }

    #[test]
    fn contender_cannot_release_the_owners_lock_and_wakes_on_final_release() {
        let mut id = 0;
        unsafe {
            request(&mut id).unwrap();
        }
        let (sent, recv) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            crate::thread::ensure_current_thread_object();
            assert_eq!(clear(id), Err(NOT_OWNER));
            sent.send(0).unwrap();
            let mut slot = id;
            unsafe {
                request(&mut slot).unwrap();
            }
            sent.send(1).unwrap();
            clear(slot).unwrap();
        });
        assert_eq!(recv.recv_timeout(Duration::from_secs(2)), Ok(0));
        assert!(recv.try_recv().is_err());
        clear(id).unwrap();
        assert_eq!(recv.recv_timeout(Duration::from_secs(2)), Ok(1));
        waiter.join().unwrap();
        delete(id).unwrap();
    }

    #[test]
    fn global_external_mutex_is_recursive_and_blocks_other_threads() {
        request_global().unwrap();
        request_global().unwrap();
        let (tx, rx) = mpsc::channel();
        let other = std::thread::spawn(move || {
            crate::thread::ensure_current_thread_object();
            assert_eq!(clear_global(), Err(NOT_OWNER));
            tx.send(0).unwrap();
            request_global().unwrap();
            tx.send(1).unwrap();
            clear_global().unwrap();
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(0));
        clear_global().unwrap();
        assert!(rx.try_recv().is_err());
        clear_global().unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(1));
        other.join().unwrap();
    }
}
