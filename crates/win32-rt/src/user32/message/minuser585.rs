//! Win11 26100.863 win32kbase!NtMITInitMinuserThread (1d16f0),
//! NtMITUninitMinuserThread (1d2250), UserCreateBaseWindowHandle (1d7bd0)
//! and UserDeleteBaseWindowHandle (1d80d0). A type-0x17 handle belongs
//! to the queue generation, not to a reusable TID or an HWND.
use super::{current_queue, handles, Arc, Mutex, Ordering, Queue};
use crate::{
    kernel32::guest,
    types::{err, BOOL, FALSE, HANDLE, TRUE},
    user32::{meter::UserMap, set_error},
};
use std::sync::{LazyLock, Weak};

const INVALID_OPERATION: u32 = 0x10dd;
const MAX_WINDOWS: usize = 1024;
const MAX_EXTRA: usize = 16 * 1024;

// 19041 destroys by the supplied ID and returns BOOL. 26100 destroys
// by a distinct handle and returns the ID. Reserve the complete handle
// namespace (including retired handles) so a stale handle can never
// destroy a legacy registration.
fn is_hbwnd_range(value: usize) -> bool {
    (value as u32 & 0x7f00_0000) == 0x6b00_0000
}

struct BaseWindow {
    owner: Weak<Queue>,
    id: usize,
    _extra: Vec<u8>,
}

struct Registry {
    windows: UserMap<usize, BaseWindow>,
    next: u32,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| {
    Mutex::new(Registry {
        windows: UserMap::default(),
        next: 0x6b00_0004,
    })
});

// Queue event replacement is serialized with posting and GetInputEvent
// by the wait lock. Only close the previous, runtime-created handle.
pub unsafe extern "win64" fn NtMITInitMinuserThread(event: HANDLE) -> isize {
    let q = current_queue();
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let previous = {
        let guard = handles::wait_lock();
        let st = q.st.get(&guard);
        if !q.owner_attached.load(Ordering::Acquire) {
            return 0;
        }
        if st.minuser {
            return 1;
        }
        let Some(ev) = handles::claim_queue_event(event) else {
            return 0;
        };
        st.minuser = true;
        st.input_event.replace((ev, event as usize))
    };
    if let Some((old, h)) = previous {
        handles::close_owned(h as HANDLE, &*old);
    }
    1
}

pub unsafe extern "win64" fn NtMITUninitMinuserThread() -> BOOL {
    let q = current_queue();
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let guard = handles::wait_lock();
    let st = q.st.get(&guard);
    if !st.minuser {
        return FALSE;
    }
    st.minuser = false;
    let event = st.input_event.take();
    drop(guard);
    if let Some((_, h)) = event {
        handles::release_queue_event(h as HANDLE);
    }
    TRUE
}

pub(super) fn retire(q: &Arc<Queue>) {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let event = {
        let mut table = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let guard = handles::wait_lock();
        let st = q.st.get(&guard);
        st.input_event_mask = 0;
        let borrowed = std::mem::take(&mut st.minuser);
        let event = st.input_event.take();
        drop(guard);
        let dead: Vec<_> = table
            .windows
            .iter()
            .filter_map(|(&h, w)| (w.owner.as_ptr() == Arc::as_ptr(q)).then_some(h))
            .collect();
        for h in dead {
            table.windows.remove(&h);
        }
        event.map(|(ev, h)| (ev, h, borrowed))
    };
    if let Some((ev, h, borrowed)) = event {
        if borrowed {
            handles::release_queue_event(h as HANDLE);
        } else {
            handles::close_owned(h as HANDLE, &*ev);
        }
    }
}

fn fail(code: u32) -> usize {
    set_error(code);
    0
}

fn initialized(q: &Queue) -> bool {
    let guard = handles::wait_lock();
    q.owner_attached.load(Ordering::Acquire) && q.st.get(&guard).minuser
}

fn allocate(table: &mut Registry, q: &Arc<Queue>, key: usize, id: usize, extra: u32) -> bool {
    if extra as usize > MAX_EXTRA || table.windows.len() >= MAX_WINDOWS {
        return false;
    }
    let mut storage = Vec::new();
    if storage.try_reserve_exact(extra as usize).is_err() || table.windows.try_reserve(1).is_err() {
        return false;
    }
    storage.resize(extra as usize, 0);
    table.windows.insert(
        key,
        BaseWindow {
            owner: Arc::downgrade(q),
            id,
            _extra: storage,
        },
    );
    true
}

// 19041 win32kbase!UserAddBaseWindowHandle (13d8f0) checks the process
// and ID before allocating. UserDeleteBaseWindowHandle (13db90) also
// requires the original thread. Neither returns a public HBWND.
pub unsafe extern "win64" fn NtMITMinuserWindowCreated(id: usize, extra: u32) -> isize {
    if id == 0 || is_hbwnd_range(id) {
        return 0;
    }
    let q = current_queue();
    let mut table = crate::thread::defer_lock(&REGISTRY);
    if !initialized(&q) {
        return 0;
    }
    if let Some(w) = table.windows.get(&id) {
        return w
            .owner
            .upgrade()
            .is_some_and(|o| o.owner_attached.load(Ordering::Acquire)) as isize;
    }
    allocate(&mut table, &q, id, id, extra) as isize
}

pub unsafe extern "win64" fn NtUserCreateBaseWindow(
    id: usize,
    extra: u32,
    restricted: BOOL,
) -> usize {
    if id == 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let q = current_queue();
    let mut table = crate::thread::defer_lock(&REGISTRY);
    if !initialized(&q) {
        return fail(INVALID_OPERATION);
    }
    let bits = table.next | if restricted != 0 { 1 << 31 } else { 0 };
    let handle = bits as i32 as usize;
    if table.next >= 0x6c00_0000 || !allocate(&mut table, &q, handle, id, extra) {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    table.next += 4;
    handle
}

pub unsafe extern "win64" fn NtUserGetMinuserIdForBaseWindow(handle: usize) -> usize {
    if !is_hbwnd_range(handle) {
        return 0;
    }
    let table = crate::thread::defer_lock(&REGISTRY);
    table
        .windows
        .get(&handle)
        .filter(|w| {
            w.owner
                .upgrade()
                .is_some_and(|q| q.owner_attached.load(Ordering::Acquire))
        })
        .map_or(0, |w| w.id)
}

pub unsafe extern "win64" fn NtMITMinuserWindowDestroyed(handle: usize) -> usize {
    let q = current_queue();
    let mut table = crate::thread::defer_lock(&REGISTRY);
    if !initialized(&q) {
        return fail(INVALID_OPERATION);
    }
    let Some(w) = table.windows.get(&handle) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    if w.owner.as_ptr() != Arc::as_ptr(&q) {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    let w = table.windows.remove(&handle).unwrap();
    if is_hbwnd_range(handle) {
        w.id
    } else {
        1
    }
}

pub(crate) unsafe fn thread_id(handle: usize, pid: *mut u32) -> u32 {
    if !is_hbwnd_range(handle) {
        set_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let table = crate::thread::defer_lock(&REGISTRY);
    let Some(q) = table
        .windows
        .get(&handle)
        .and_then(|w| w.owner.upgrade())
        .filter(|q| q.owner_attached.load(Ordering::Acquire))
    else {
        set_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    };
    drop(table);
    if !pid.is_null() && guest::write(pid, &std::process::id().to_le_bytes()).is_err() {
        set_error(err::ERROR_INVALID_ADDRESS);
        return 0;
    }
    q.tid
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::WaitForSingleObject;
    use crate::user32::message::{self, QS_POSTMESSAGE};

    #[test]
    fn borrowed_event_stays_protected_during_guest_flag_changes() {
        let event = handles::insert(Arc::new(handles::Event::new(true, false, None)));
        assert_eq!(unsafe { NtMITInitMinuserThread(event) }, 1);
        let raw = event as usize;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                for _ in 0..128 {
                    assert!(!handles::set_flags(raw as HANDLE, 2, 0));
                    assert!(!handles::close(raw as HANDLE));
                }
            });
            for value in 0..128 {
                assert!(handles::set_flags(event, 1, value));
                assert_eq!(handles::get_flags(event), Some(2 | (value & 1)));
            }
        });
        assert_eq!(unsafe { NtMITUninitMinuserThread() }, TRUE);
        assert_eq!(handles::get_flags(event), Some(1));
        assert!(handles::close(event));
        message::detach_current_queue();
    }

    #[test]
    fn detached_queue_cannot_signal_a_rebound_event() {
        unsafe {
            let old = current_queue();
            let tid = old.tid;
            let event = handles::insert(Arc::new(handles::Event::new(false, false, None)));
            assert_eq!(NtMITInitMinuserThread(event), 1);
            assert_eq!(message::get_input_event(QS_POSTMESSAGE), event);
            let window = NtUserCreateBaseWindow(585, 0, FALSE);
            assert_ne!(window, 0);
            message::retire_terminated_queue(tid);
            assert_eq!(NtUserGetMinuserIdForBaseWindow(window), 0);
            let new = current_queue();
            assert_eq!(new.tid, tid);
            assert!(!Arc::ptr_eq(&old, &new));
            assert_eq!(NtMITInitMinuserThread(event), 1);
            assert_eq!(message::get_input_event(QS_POSTMESSAGE), event);
            old.post(crate::user32::MSG::default());
            assert_eq!(WaitForSingleObject(event, 0), 258);
            new.post(crate::user32::MSG::default());
            assert_eq!(WaitForSingleObject(event, 0), 0);
            assert_eq!(WaitForSingleObject(event, 0), 258);
            assert_eq!(NtMITUninitMinuserThread(), TRUE);
            assert!(handles::close(event));
            message::detach_current_queue();
        }
    }

    #[test]
    fn queue_uses_borrowed_event_and_retires_only_its_own_handle() {
        unsafe {
            let original = message::get_input_event(QS_POSTMESSAGE);
            assert!(!original.is_null());
            let event = Arc::new(handles::Event::new(true, false, None));
            let restricted =
                handles::insert_with_flags(event.clone(), handles::event_flags(0x100000));
            let full = handles::insert(event);
            assert_eq!(NtMITInitMinuserThread(restricted), 0);
            assert_eq!(message::get_input_event(QS_POSTMESSAGE), original);
            assert!(handles::close(restricted));
            assert_eq!(NtMITInitMinuserThread(full), 1);
            assert!(handles::get(original).is_none());
            assert!(!handles::set_flags(
                full,
                handles::HANDLE_FLAG_PROTECT_FROM_CLOSE,
                0
            ));
            assert!(handles::claim_queue_event(full).is_none());
            let duplicate = handles::duplicate(full).unwrap();
            assert!(handles::close(duplicate));
            assert!(!handles::close(full));
            assert_eq!(message::clear_wake_mask(), TRUE);
            assert_eq!(message::get_input_event(QS_POSTMESSAGE), full);
            assert_eq!(WaitForSingleObject(full, 0), 258);
            let tid = crate::teb::thread_id();
            assert_eq!(message::PostThreadMessageW(tid, 0x8585, 1, 2), TRUE);
            assert_eq!(WaitForSingleObject(full, 0), 0);
            let mut msg = crate::user32::MSG::default();
            assert_eq!(
                message::PeekMessageW(
                    &mut msg,
                    std::ptr::null_mut(),
                    0x8585,
                    0x8585,
                    message::PM_REMOVE
                ),
                TRUE
            );
            assert_eq!(message::clear_wake_mask(), TRUE);
            assert_eq!(WaitForSingleObject(full, 0), 0);
            assert_eq!(message::get_input_event(QS_POSTMESSAGE), full);
            assert_eq!(WaitForSingleObject(full, 0), 258);
            let id = 0xfedc_ba98_7654_3210;
            let h = NtUserCreateBaseWindow(id, 16, TRUE);
            assert_eq!(h >> 31, usize::MAX >> 31);
            assert_eq!(NtMITUninitMinuserThread(), TRUE);
            assert_eq!(NtUserGetMinuserIdForBaseWindow(h), id);
            assert_eq!(NtMITMinuserWindowDestroyed(h), 0);
            assert_eq!(NtMITInitMinuserThread(full), 1);
            assert_eq!(NtMITMinuserWindowDestroyed(h), id);
            assert_eq!(NtUserGetMinuserIdForBaseWindow(h), 0);
            assert_eq!(NtMITUninitMinuserThread(), TRUE);
            assert!(handles::close(full));
        }
    }
}
