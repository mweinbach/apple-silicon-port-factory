//! Legacy ANSI NPS notifications (Wine 12.0-rc2 dlls/mpr/netspi.h,
//! Copyright 1999 Ulrich Weigand, LGPL-2.1-or-later). Keep NOTIFYINFO here
//! distinct from the newer npapi.h structure, which has no cbStructure.
//! PRE and POST share a per-callback opaque context, never credentials.

use super::*;
use crate::kernel32::threadpool::valid_callback;
use std::ptr::null_mut;
use std::sync::LazyLock;

static CALLBACKS: LazyLock<Mutex<[Vec<usize>; 3]>> = LazyLock::new(Default::default);

#[repr(C)]
struct Info {
    size: DWORD,
    phase: DWORD,
    status: DWORD,
    padding: DWORD,
    context: LPVOID,
}

#[repr(C)]
struct Add {
    size: DWORD,
    padding: DWORD,
    owner: HWND,
    resource: NetResourceA,
    flags: DWORD,
    reserved: DWORD,
    access: LPSTR,
    capacity: *mut DWORD,
    result: DWORD,
    context: DWORD,
}

#[repr(C)]
struct Cancel {
    size: DWORD,
    padding: DWORD,
    name: LPSTR,
    provider: LPSTR,
    flags: DWORD,
    force: BOOL,
}

#[repr(C)]
struct Performance {
    size: DWORD,
    padding: DWORD,
    remote: LPSTR,
    provider: LPSTR,
    info: *mut NetConnectInfoStruct,
}

const _: () = {
    assert!(size_of::<Info>() == 24);
    assert!(size_of::<Add>() == 96);
    assert!(size_of::<Cancel>() == 32);
    assert!(size_of::<Performance>() == 32);
};

thread_local! {
    static ACTIVE: RefCell<Vec<(usize,*mut Info)>> = const { RefCell::new(Vec::new()) };
}

pub unsafe extern "win64" fn NPSNotifyRegisterA(kind: DWORD, callback: usize) -> DWORD {
    if kind >= 3 {
        return finish_wnet(WN_BAD_VALUE);
    }
    if !valid_callback(callback) {
        return finish_wnet(WN_BAD_POINTER);
    }
    let mut lists = CALLBACKS.lock().unwrap();
    let list = &mut lists[kind as usize];
    if !list.contains(&callback) {
        if list.try_reserve(1).is_err() {
            return finish_wnet(WN_OUT_OF_MEMORY);
        }
        list.push(callback);
    }
    WN_SUCCESS
}

pub unsafe extern "win64" fn NPSNotifyGetContextA(callback: usize) -> LPVOID {
    ACTIVE.with(|stack| {
        stack
            .borrow()
            .iter()
            .rev()
            .find(|&&(address, _)| address == callback)
            .map_or(null_mut(), |&(_, p)| (*p).context)
    })
}

struct Scope(DWORD);
impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.with(|stack| {
            stack.borrow_mut().pop();
        });
        set_last_error(self.0);
    }
}

fn invoke<T>(callback: usize, context: &mut LPVOID, phase: DWORD, status: DWORD, record: *mut T) {
    if !valid_callback(callback) {
        return;
    }
    let mut info = Info {
        size: size_of::<Info>() as DWORD,
        phase,
        status,
        padding: 0,
        context: *context,
    };
    let ptr = &raw mut info;
    let _scope = Scope(crate::teb::last_error());
    ACTIVE.with(|stack| stack.borrow_mut().push((callback, ptr)));
    unsafe {
        crate::call_guest8(callback, ptr as u64, record as u64, 0, 0, 0, 0, 0, 0);
    }
    *context = info.context;
}

// Do not hold either registry lock over a guest call. A reentrant query
// still reaches other observers, without recursively entering the same one.
struct List(Vec<(usize, LPVOID)>);

impl List {
    fn begin<T>(kind: usize, record: *mut T) -> Self {
        let addresses = CALLBACKS.lock().unwrap()[kind].clone();
        let mut pairs: Vec<_> = addresses
            .into_iter()
            .filter(|address| {
                !ACTIVE.with(|stack| stack.borrow().iter().any(|(cb, _)| cb == address))
            })
            .map(|address| (address, null_mut()))
            .collect();
        for (address, context) in &mut pairs {
            invoke(*address, context, 0, WN_SUCCESS, record);
        }
        Self(pairs)
    }

    fn end<T>(self, record: *mut T, status: DWORD) {
        for (address, mut context) in self.0 {
            invoke(address, &mut context, 1, status, record);
        }
    }
}

// The callback receives writable, operation-scoped copies in the same ANSI
// encoding as WNetUseConnectionA. It cannot invalidate an input Rust string.
fn text(s: Option<&str>) -> Vec<u8> {
    s.map_or_else(Vec::new, |s| s.bytes().chain([0]).collect())
}

fn pointer(bytes: &mut [u8]) -> LPSTR {
    if bytes.is_empty() {
        null_mut()
    } else {
        bytes.as_mut_ptr()
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn add(
    owner: HWND,
    fields: [DWORD; 4],
    local: Option<String>,
    remote: Option<String>,
    comment: Option<String>,
    provider: Option<String>,
    user: Option<String>,
    flags: DWORD,
) -> Result<(Option<String>, String), DWORD> {
    add_checked(owner, fields, local, remote, comment, provider, user, flags, || true)
        .map(|(assigned, remote, _)| (assigned, remote))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn add_checked(
    owner: HWND,
    fields: [DWORD; 4],
    local: Option<String>,
    remote: Option<String>,
    comment: Option<String>,
    provider: Option<String>,
    user: Option<String>,
    flags: DWORD,
    validate: impl FnOnce() -> bool,
) -> Result<(Option<String>, String, std::sync::Arc<()>), DWORD> {
    let mut local_copy = text(local.as_deref());
    let mut remote_copy = text(remote.as_deref());
    let mut comment_copy = text(comment.as_deref());
    let mut provider_copy = text(provider.as_deref());
    let mut record = Add {
        size: size_of::<Add>() as DWORD,
        padding: 0,
        owner,
        resource: NetResourceA {
            dw_scope: fields[0],
            dw_type: fields[1],
            dw_display_type: fields[2],
            dw_usage: fields[3],
            lp_local_name: pointer(&mut local_copy),
            lp_remote_name: pointer(&mut remote_copy),
            lp_comment: pointer(&mut comment_copy),
            lp_provider: pointer(&mut provider_copy),
        },
        flags,
        reserved: 0,
        access: null_mut(),
        capacity: null_mut(),
        result: 0,
        context: 0,
    };
    let list = List::begin(0, &raw mut record);
    let result = if validate() {
        add_connection_impl(fields[1], local, remote, comment, provider, user, flags, false)
    } else {
        Err(WN_BAD_POINTER)
    };
    let mut access;
    let mut capacity;
    if let Ok((assigned, remote, _)) = &result {
        access = text(Some(assigned.as_ref().unwrap_or(remote)));
        capacity = access.len() as DWORD;
        record.access = pointer(&mut access);
        record.capacity = &raw mut capacity;
        if assigned.is_some() {
            record.result = CONNECT_LOCALDRIVE;
        }
    }
    list.end(
        &raw mut record,
        result.as_ref().err().copied().unwrap_or(WN_SUCCESS),
    );
    result
}

pub(super) fn cancel(name: &str, flags: DWORD, force: BOOL) -> DWORD {
    cancel_checked(name, flags, force, || cancel_connection_impl(name, flags))
}

pub(super) fn cancel_checked(
    name: &str,
    flags: DWORD,
    force: BOOL,
    operation: impl FnOnce() -> DWORD,
) -> DWORD {
    let mut name_copy = text(Some(name));
    let mut provider = text(Some(DEFAULT_PROVIDER_NAME));
    let mut record = Cancel {
        size: size_of::<Cancel>() as DWORD,
        padding: 0,
        name: pointer(&mut name_copy),
        provider: pointer(&mut provider),
        flags,
        force,
    };
    let list = List::begin(1, &raw mut record);
    let result = operation();
    list.end(&raw mut record, result);
    result
}

pub(super) fn performance(
    local: Option<&str>,
    remote: Option<&str>,
    info: *mut NetConnectInfoStruct,
    operation: impl FnOnce() -> DWORD,
) -> DWORD {
    let mut remote_copy = text(remote.or(local));
    let mut provider = text(Some(DEFAULT_PROVIDER_NAME));
    let mut record = Performance {
        size: size_of::<Performance>() as DWORD,
        padding: 0,
        remote: pointer(&mut remote_copy),
        provider: pointer(&mut provider),
        info,
    };
    let list = List::begin(2, &raw mut record);
    let result = operation();
    list.end(&raw mut record, result);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static EVENTS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn watcher(info: *mut Info, record: *const Cancel) -> u32 {
        let cb = watcher as *const () as usize;
        let context = NPSNotifyGetContextA(cb);
        let tag = 0x6543usize as LPVOID;
        if (*info).size != 24 || (*record).size != 32 || (*record).flags != 7 {
            return WN_BAD_VALUE;
        }
        if (*info).phase == 0 && (*info).status == WN_SUCCESS && context.is_null() {
            (*info).context = tag;
            if NPSNotifyGetContextA(cb) == tag {
                EVENTS.fetch_or(1, Ordering::Relaxed);
            }
        } else if (*info).phase == 1 && (*info).status == WN_NOT_CONNECTED && context == tag {
            EVENTS.fetch_or(2, Ordering::Relaxed);
        }
        set_last_error(0xdef);
        WN_SUCCESS
    }

    #[test]
    fn cancel_notification_spans_operation_preserving_context_and_last_error() {
        unsafe {
            let callback = watcher as *const () as usize;
            EVENTS.store(0, Ordering::Relaxed);
            assert_eq!(NPSNotifyRegisterA(1, 0), WN_BAD_POINTER);
            assert_eq!(NPSNotifyRegisterA(3, callback), WN_BAD_VALUE);
            assert_eq!(NPSNotifyRegisterA(1, callback), WN_SUCCESS);
            assert_eq!(NPSNotifyRegisterA(1, callback), WN_SUCCESS);
            set_last_error(0x123);
            assert_eq!(cancel("never-a-drive", 7, TRUE), WN_NOT_CONNECTED);
            CALLBACKS.lock().unwrap()[1].retain(|&item| item != callback);
            assert_eq!(crate::teb::last_error(), 0x123);
            assert_eq!(EVENTS.load(Ordering::Relaxed), 3);
            assert!(NPSNotifyGetContextA(callback).is_null());
        }
    }
}
