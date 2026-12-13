//! Track outstanding file requests per issuing Windows thread. The pipe
//! reactor and directory watches can complete or cancel on other threads.
//! No handle-table lock or guest pointer is needed to answer the query.

use super::*;
use std::cell::RefCell;
use std::sync::Weak;

type Count = Arc<AtomicUsize>;
static COUNTS: OnceLock<Mutex<HashMap<u32, Weak<AtomicUsize>>>> = OnceLock::new();

thread_local! {
    static CURRENT: RefCell<Option<(u32, Count)>> = const { RefCell::new(None) };
}

fn current_count() -> Count {
    let tid = teb::thread_id();
    CURRENT.with(|current| {
        let mut guard = current.borrow_mut();
        if let Some((id, count)) = guard.as_ref() {
            if *id == tid {
                return Arc::clone(count);
            }
        }
        // A host thread may switch its TEB. Associate the counter with
        // the Windows thread, and retain it while requests are in flight.
        let mut table = COUNTS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap();
        let count = table.get(&tid).and_then(Weak::upgrade).unwrap_or_else(|| {
            table.retain(|_, c| c.strong_count() != 0);
            let count = Arc::new(AtomicUsize::new(0));
            table.insert(tid, Arc::downgrade(&count));
            count
        });
        *guard = Some((tid, Arc::clone(&count)));
        count
    })
}

pub(crate) fn thread_io_pending(tid: u32) -> bool {
    COUNTS
        .get()
        .and_then(|table| table.lock().unwrap().get(&tid).and_then(Weak::upgrade))
        .is_some_and(|count| count.load(Ordering::Acquire) != 0)
}

/// Finish *before* publishing a terminal status, even when a worker keeps
/// its request Arc pinned after notification. Drop covers early returns.
pub(super) struct PendingIo {
    count: Count,
    active: AtomicBool,
}

impl PendingIo {
    pub(super) fn begin() -> Self {
        let count = current_count();
        count.fetch_add(1, Ordering::AcqRel);
        Self {
            count,
            active: AtomicBool::new(true),
        }
    }

    pub(super) fn finish(&self) {
        if self.active.swap(false, Ordering::AcqRel) {
            self.count.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Drop for PendingIo {
    fn drop(&mut self) {
        if *self.active.get_mut() {
            self.count.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn pending_flag_tracks_multiple_issued_requests_through_cancel_and_completion() {
        use crate::kernel32::threads::{GetCurrentThread, GetThreadIOPendingFlag};
        unsafe {
            let tid = teb::thread_id();
            let mut packed = [0xadu8; 6];
            let flag = packed.as_mut_ptr().add(1).cast::<BOOL>();
            let check = |expected| {
                assert_eq!(GetThreadIOPendingFlag(GetCurrentThread(), flag), TRUE);
                assert_eq!(flag.read_unaligned(), expected);
            };
            assert_eq!(
                GetThreadIOPendingFlag(0xdead_ba00usize as HANDLE, flag),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(packed, [0xad; 6]);
            check(FALSE);
            let mut reader = null_mut();
            let mut writer = null_mut();
            assert_eq!(CreatePipe(&mut reader, &mut writer, null_mut(), 0), TRUE);
            assert!(!thread_io_pending(tid));
            let mut first = [0u8; 1];
            let mut second = [0u8; 1];
            let mut a: OVERLAPPED = std::mem::zeroed();
            let mut b: OVERLAPPED = std::mem::zeroed();
            assert_eq!(
                ReadFile(reader, first.as_mut_ptr().cast(), 1, null_mut(), &mut a),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert!(thread_io_pending(tid));
            check(TRUE);
            assert_eq!(
                ReadFile(reader, second.as_mut_ptr().cast(), 1, null_mut(), &mut b),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert!(thread_io_pending(tid));
            assert_eq!(CancelIoEx(reader, &mut a), TRUE);
            assert!(thread_io_pending(tid));
            check(TRUE);
            let mut n = 0;
            assert_eq!(
                WriteFile(writer, b"q".as_ptr().cast(), 1, &mut n, null_mut()),
                TRUE
            );
            assert_eq!(
                GetOverlappedResultEx(reader, &mut b, &mut n, 3000, FALSE),
                TRUE
            );
            assert_eq!((n, second[0]), (1, b'q'));
            assert!(!thread_io_pending(tid));
            check(FALSE);
            assert_eq!((packed[0], packed[5]), (0xad, 0xad));
            assert_eq!(load_ov_internal(&mut a), STATUS_CANCELLED);
            assert!(handles::close(reader));
            assert!(handles::close(writer));
        }
    }
}
