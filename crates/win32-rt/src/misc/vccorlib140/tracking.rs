//! VC14 HeapTrackingLevel 0 disables tracking, 1 counts live allocations,
//! 2 and 3 also assign allocation IDs. EnumerateAllocatedObjects projects
//! live control-block targets in descending allocation order. As with a
//! reentrant critical section, callbacks may free or allocate other objects.

use super::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

#[derive(Default)]
struct Ledger {
    records: HashMap<usize, Entry>,
    blocks: HashMap<usize, usize>,
    readers: usize,
    pending: Vec<(usize, bool)>,
}

#[derive(Default)]
struct Entry {
    id: Option<i32>,
    counted: bool,
    target: usize,
}

fn ledger() -> MutexGuard<'static, Ledger> {
    static LIVE: LazyLock<Mutex<Ledger>> = LazyLock::new(|| Mutex::new(Ledger::default()));
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) unsafe fn allocated(ptr: *mut c_void, size: usize) {
    ptr.cast::<u8>().write_bytes(0, size);
    let mut log = ledger();
    let level = HEAP_TRACKING_LEVEL.load(Ordering::Relaxed);
    let counted = (1..=3).contains(&level);
    if counted {
        HEAP_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    log.records.insert(
        ptr as usize,
        Entry {
            counted,
            id: matches!(level, 2 | 3).then(|| {
                HEAP_ALLOC_ID
                    .fetch_add(1, Ordering::Relaxed)
                    .wrapping_add(1)
            }),
            target: 0,
        },
    );
}

pub(super) fn attach(cb: *mut ControlBlock, obj: *mut c_void) {
    let mut log = ledger();
    if let Some(entry) = log.records.get_mut(&(cb as usize)) {
        entry.target = obj as usize;
        log.blocks.insert(obj as usize, cb as usize);
    }
}

// A placement constructor on a caller's buffer must not assume that the
// bytes in its control-block slot are a valid heap pointer.
pub(super) fn block(object: *mut c_void) -> *mut ControlBlock {
    ledger()
        .blocks
        .get(&(object as usize))
        .copied()
        .unwrap_or(0) as *mut ControlBlock
}

pub(super) fn detach(cb: *mut ControlBlock) {
    let mut log = ledger();
    if let Some(entry) = log.records.get_mut(&(cb as usize)) {
        let obj = std::mem::take(&mut entry.target);
        log.blocks.remove(&obj);
    }
}

unsafe fn dealloc(addr: usize, aligned: bool) {
    if aligned {
        crate::ucrt::heap::_aligned_free(addr as *mut c_void);
    } else {
        crate::ucrt::heap::free(addr as *mut c_void);
    }
}

pub(super) unsafe fn freed(addr: *mut c_void, aligned: bool) {
    let mut log = ledger();
    if let Some(entry) = log.records.remove(&(addr as usize)) {
        if entry.counted {
            HEAP_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
        }
        if entry.target != 0 {
            log.blocks.remove(&entry.target);
        }
    }
    if let Some(block) = log.blocks.remove(&(addr as usize)) {
        if let Some(rec) = log.records.get_mut(&block) {
            rec.target = 0;
        }
    }
    if log.readers > 0 {
        log.pending.push((addr as usize, aligned));
    } else {
        drop(log);
        dealloc(addr as usize, aligned);
    }
}

struct Reader;

impl Drop for Reader {
    fn drop(&mut self) {
        let mut log = ledger();
        log.readers -= 1;
        if log.readers == 0 {
            let queue = std::mem::take(&mut log.pending);
            drop(log);
            for (addr, aligned) in queue {
                unsafe { dealloc(addr, aligned) };
            }
        }
    }
}

pub(super) unsafe extern "win64" fn enumerate(handler: *mut c_void) {
    let mut log = ledger();
    let mut entries: Vec<_> = log
        .records
        .iter()
        .filter_map(|(&key, entry)| Some((entry.id?, key, entry.target)))
        .filter(|x| x.2 != 0)
        .collect();
    log.readers += 1;
    drop(log);
    let guard = Reader;
    entries.sort_unstable_by_key(|x| std::cmp::Reverse(x.0 as u32));
    for (id, cb, obj) in entries {
        // Avoid holding the lock while calling foreign code. A nested
        // enumeration can see new objects. This one sees only its snapshot.
        if ledger().blocks.get(&obj) != Some(&cb) {
            continue;
        }
        let hr = com_call_slot_raw(handler, 3, &[obj as u64, id as u32 as u64])
            .unwrap_or(E_POINTER as u32 as u64) as HRESULT;
        if hr < 0 {
            drop(guard);
            winrt_raise_com_exception(hr);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

    #[repr(C)]
    struct Handler {
        vtbl: *const usize,
        next: *mut c_void,
        seen: Vec<(usize, i32)>,
    }

    unsafe extern "win64" fn invoke(handler: *mut Handler, obj: *mut c_void, id: i32) -> HRESULT {
        let handler = &mut *handler;
        handler.seen.push((obj as usize, id));
        if !handler.next.is_null() {
            let old = std::mem::replace(&mut handler.next, std::ptr::null_mut());
            platform_type_release(old);
        }
        S_OK
    }

    #[test]
    fn tracked_snapshot_handles_release_by_callback_and_untracked_objects() {
        unsafe {
            static VT: OnceLock<[usize; 4]> = OnceLock::new();
            let vt =
                crate::com::register_vtable_once(&VT, || [0, 0, 0, invoke as *const () as usize]);
            let prev = heap_get_tracking_level();
            let initial = heap_get_object_count();
            heap_set_tracking_level(0);
            let quiet = values::get_type::<1>(std::ptr::null());
            heap_set_tracking_level(2);
            let first = values::get_type::<2>(std::ptr::null());
            let second = values::get_type::<5>(std::ptr::null());
            let last_id = heap_get_current_alloc_id();
            assert_eq!(heap_get_object_count(), initial + 2);
            let mut handler = Handler {
                vtbl: vt,
                next: first,
                seen: Vec::new(),
            };
            enumerate(std::ptr::addr_of_mut!(handler).cast());
            assert_eq!(handler.seen, vec![(second as usize, last_id)]);
            assert_eq!(heap_get_object_count(), initial + 1);
            platform_type_release(second);
            handler.seen.clear();
            enumerate(std::ptr::addr_of_mut!(handler).cast());
            assert!(handler.seen.is_empty());
            platform_type_release(quiet);
            assert_eq!(initial, heap_get_object_count());
            heap_set_tracking_level(prev);
        }
    }
}
