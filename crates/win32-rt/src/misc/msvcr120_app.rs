//! VC12 Store-only CRT helpers. The WinRT thread signatures are from
//! MSVC awint.h (_CRT_APP). The Store x64 12.00.21005.1 runtime uses
//! a work-item ID, a retained exit code and a borrowed handle at PTD+468.
//! Use a guest thread and its wait object for the work item. The handle
//! is opaque to callers of this API. It does not offer WinRT COM interfaces.
//! The desktop VC12 export directory must not acquire these spellings.

use crate::kernel32::threads;
use crate::thread::{self, defer_lock};
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE, WAIT_FAILED};
use crate::{Export, Ptr};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

pub static ORDINALS: &[(u16, &str)] = &[];

pub static EXTRA_EXPORTS: &[Export] = &[
    // VC12 Store uses unsigned skip and count. The desktop bridge already
    // reads the low DWORD of both and returns a widened USHORT frame count.
    Export {
        name: "?CaptureCallstack@platform@details@Concurrency@@YAIPAPAXII@Z",
        ptr: Ptr(crate::msvcrt::capture::capture_callstack as *const ()),
    },
    Export {
        name: "_exit_app",
        ptr: Ptr(exit_app as *const ()),
    },
    Export {
        name: "__crtCreateWinRTThread",
        ptr: Ptr(create as *const ()),
    },
    Export {
        name: "__crtCloseWinRTThreadHandle",
        ptr: Ptr(close as *const ()),
    },
    Export {
        name: "__crtGetCurrentWinRTThread",
        ptr: Ptr(current as *const ()),
    },
    Export {
        name: "__crtGetCurrentWinRTThreadId",
        ptr: Ptr(current_id as *const ()),
    },
    Export {
        name: "__crtGetExitCodeWinRTThread",
        ptr: Ptr(exit_code as *const ()),
    },
    Export {
        name: "__crtWaitForWinRTThreadExit",
        ptr: Ptr(wait as *const ()),
    },
];

// _exit_app tail-calls the same full cleanup path as exit(0).
unsafe extern "win64" fn exit_app() -> ! {
    crate::ucrt::runtime::exit(0)
}

#[repr(C)]
struct WorkItem {
    reserved: [AtomicUsize; 5],
    entry: AtomicUsize,
    arg: AtomicUsize,
    wait: AtomicUsize,
    code: AtomicU32,
    id: AtomicU32,
}

const _: () = {
    assert!(std::mem::offset_of!(WorkItem, code) == 0x40);
    assert!(std::mem::offset_of!(WorkItem, id) == 0x44);
};

struct Worker {
    item: Box<WorkItem>,
    // Never interpret a caller-modified field as an owned kernel handle.
    backend: AtomicUsize,
}

impl Worker {
    fn address(&self) -> usize {
        std::ptr::from_ref(&*self.item) as usize
    }

    fn handle(&self) -> HANDLE {
        self.backend.load(Ordering::Acquire) as HANDLE
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let handle = self.handle();
        if !handle.is_null() {
            unsafe {
                threads::CloseHandle(handle);
            }
        }
    }
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static OPEN: LazyLock<Mutex<HashMap<usize, Arc<Worker>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

thread_local! {
    static ACTIVE: RefCell<Option<Arc<Worker>>> = const { RefCell::new(None) };
}

fn find(handle: HANDLE) -> Option<Arc<Worker>> {
    let owned = defer_lock(&OPEN).get(&(handle as usize)).cloned();
    owned.or_else(|| {
        ACTIVE.with(|slot| {
            slot.borrow()
                .as_ref()
                .filter(|worker| worker.address() == handle as usize)
                .cloned()
        })
    })
}

unsafe extern "win64" fn current() -> HANDLE {
    ACTIVE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or(null_mut(), |w| w.address() as HANDLE)
    })
}

unsafe extern "win64" fn current_id() -> u32 {
    ACTIVE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or(0, |w| w.item.id.load(Ordering::Relaxed))
    })
}

unsafe extern "win64" fn create(
    entry: Option<thread::ThreadProc>,
    arg: *mut c_void,
    id: *mut u32,
) -> HANDLE {
    if !id.is_null() {
        id.write_unaligned(0);
    }
    let Some(start) = entry else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let tid = loop {
        let value = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        if value != 0 {
            break value;
        }
    };
    let target = start as usize;
    let param = arg as usize;
    let owner = Arc::new(Worker {
        item: Box::new(WorkItem {
            reserved: Default::default(),
            entry: AtomicUsize::new(target),
            arg: AtomicUsize::new(param),
            wait: AtomicUsize::new(0),
            code: AtomicU32::new(threads::STILL_ACTIVE),
            id: AtomicU32::new(tid),
        }),
        backend: AtomicUsize::new(0),
    });
    let key = owner.address();
    let running = owner.clone();
    let body = Box::new(move || {
        // A close from another thread releases only the caller's ownership.
        // Keep a borrowed reference and the callback arguments live until
        // the guest work item finishes.
        ACTIVE.replace(Some(running));
        crate::msvcrt::ptd::set_store_thread(key);
        let code = crate::call_guest8(target, param as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
        crate::msvcrt::ptd::set_store_thread(0);
        if let Some(worker) = ACTIVE.take() {
            worker.item.code.store(code, Ordering::Release);
        }
        code
    });
    let stack_size = thread::DEFAULT_STACK_SIZE.load(Ordering::Relaxed);
    let Ok(thread) = thread::spawn_with_start_address(body, stack_size, true, false, target) else {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    };
    let backend = crate::handles::insert(thread.clone());
    owner.backend.store(backend as usize, Ordering::Release);
    owner.item.wait.store(backend as usize, Ordering::Release);
    defer_lock(&OPEN).insert(key, owner);
    if let Err(error) = thread.resume_checked() {
        let removed = defer_lock(&OPEN).remove(&key);
        thread::terminate_thread(&thread, error);
        drop(removed);
        crate::teb::set_last_error(error);
        return null_mut();
    }
    if !id.is_null() {
        id.write_unaligned(tid);
    }
    key as HANDLE
}

unsafe extern "win64" fn close(handle: HANDLE) -> BOOL {
    let removed = defer_lock(&OPEN).remove(&(handle as usize));
    if removed.is_none() {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    TRUE
}

unsafe extern "win64" fn exit_code(handle: HANDLE, code: *mut u32) -> BOOL {
    let Some(worker) = find(handle) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if code.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // Also cover a callback that left through ExitThread instead of returning.
    let result = threads::thread_obj(worker.handle())
        .and_then(|obj| obj.exit_code())
        .unwrap_or_else(|| worker.item.code.load(Ordering::Acquire));
    code.write_unaligned(result);
    TRUE
}

unsafe extern "win64" fn wait(handle: HANDLE, timeout: u32) -> u32 {
    let Some(worker) = find(handle) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    };
    threads::WaitForSingleObject(worker.handle(), timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "win64" fn run(arg: *mut c_void) -> u32 {
        let mut live = 0;
        if current().is_null()
            || exit_code(current(), &mut live) == 0
            || live != threads::STILL_ACTIVE
        {
            return 0;
        }
        let base = crate::msvcrt::ptd::get::<120>();
        if base.add(0x468).cast::<HANDLE>().read_unaligned() != current() {
            return 0;
        }
        current_id() ^ arg as usize as u32
    }

    #[test]
    fn store_threads_retain_result_until_closed_and_validate_handle_types() {
        for export in EXTRA_EXPORTS {
            assert_eq!(
                crate::lookup("msvcr120_app.dll", export.name),
                Some(export.ptr.0)
            );
            assert!(crate::lookup("msvcr120.dll", export.name).is_none());
        }
        let saved = crate::teb::last_error();
        unsafe {
            let mut buf = [0xc7u8; 6];
            let id = buf.as_mut_ptr().add(1).cast::<u32>();
            assert!(create(None, null_mut(), id).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(buf, [0xc7, 0, 0, 0, 0, 0xc7]);
            assert!(current().is_null());
            assert_eq!(current_id(), 0);
            let thread = create(Some(run), 0x1347usize as *mut c_void, id);
            assert!(!thread.is_null());
            assert_eq!(wait(thread, 5000), crate::types::WAIT_OBJECT_0);
            let expected = id.read_unaligned() ^ 0x1347;
            assert_eq!(exit_code(thread, id), 1);
            assert_eq!(id.read_unaligned(), expected);
            assert_eq!((buf[0], buf[5]), (0xc7, 0xc7));
            assert_eq!(close(thread), 1);
            assert_eq!(wait(thread, 0), WAIT_FAILED);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(close(thread), 0);
            let event = threads::CreateEventW(null_mut(), 0, 1, std::ptr::null());
            assert!(!event.is_null());
            assert_eq!(close(event), 0);
            assert_eq!(wait(event, 0), WAIT_FAILED);
            assert_eq!(exit_code(event, id), 0);
            assert_eq!(id.read_unaligned(), expected);
            assert_eq!(threads::CloseHandle(event), 1);
        }
        crate::teb::set_last_error(saved);
    }
}
