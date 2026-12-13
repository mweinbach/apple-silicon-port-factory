// HTTP handle notifications, adapted from Wine 12.0-rc2
// dlls/winhttp/{session,handle}.c (Copyright 2008 Hans Leidekker for
// CodeWeavers) and dlls/wininet/{http,internet,utility}.c (Copyright 1999
// Corel Corporation, 2002 CodeWeavers Inc., 2002 Jaco Greeff, 2002
// TransGaming Technologies Inc., 2004 Mike McCormack, 2005 Aric Stewart,
// 2006 Robert Shearman, 2011 Jacek Caban). LGPL-2.1-or-later.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::state::{
    WinHttpHandle, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, HANDLES,
    WINHTTP_INVALID_STATUS_CALLBACK,
};
use crate::types::*;
use std::sync::{Arc, Mutex, OnceLock};

const WINHTTP_CALLBACK_STATUS_HANDLE_CREATED: u32 = 0x400;
const WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING: u32 = 0x800;
const INTERNET_STATUS_HANDLE_CREATED: u32 = 60;
const INTERNET_STATUS_HANDLE_CLOSING: u32 = 70;

// Child creation and WinINet's recursive invalidation must see the same
// hierarchy. Neither this nor the handle table is held while calling guests.
static HIERARCHY: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy)]
enum Kind {
    WinHttp(u32),
    WinInetA,
    WinInetW,
}

#[derive(Clone, Copy)]
struct Event {
    target: usize,
    source: usize,
    context: usize,
    code: u32,
    handle: usize,
}

impl Event {
    fn dispatch(self) {
        let mut payload = self.handle;
        let saved = crate::teb::last_error();
        unsafe {
            crate::call_guest8(
                self.target,
                self.source as u64,
                self.context as u64,
                self.code as u64,
                std::ptr::addr_of_mut!(payload) as u64,
                std::mem::size_of::<usize>() as u64,
                0,
                0,
                0,
            );
        }
        crate::teb::set_last_error(saved);
    }
}

// WinHTTP children retain the parent object after the application closes
// its handle. A notification therefore belongs to the final release, not
// necessarily the call which removed the handle from the public table.
// A callback may re-enter CloseHandle before creation returns.
struct Lifetime {
    closing: OnceLock<Event>,
    _parent: Option<Arc<Lifetime>>,
}

impl Drop for Lifetime {
    fn drop(&mut self) {
        if let Some(event) = self.closing.take() {
            event.dispatch();
        }
    }
}

#[derive(Clone)]
pub(super) struct Registration {
    pub(super) address: usize,
    pub(super) asynchronous: bool,
    kind: Kind,
    lifetime: Arc<Lifetime>,
}

impl Registration {
    pub(super) fn session(wininet: bool, flags: u32) -> Self {
        Self {
            address: 0,
            asynchronous: flags & 0x1000_0000 != 0,
            kind: if wininet {
                Kind::WinInetA
            } else {
                Kind::WinHttp(0)
            },
            lifetime: Arc::new(Lifetime {
                closing: OnceLock::new(),
                _parent: None,
            }),
        }
    }

    pub(super) fn inherit(&self) -> Self {
        Self {
            address: self.address,
            asynchronous: self.asynchronous,
            kind: self.kind,
            lifetime: Arc::new(Lifetime {
                closing: OnceLock::new(),
                _parent: Some(self.lifetime.clone()),
            }),
        }
    }

    pub(super) fn http_target(&self, required: u32) -> Option<usize> {
        match self.kind {
            Kind::WinHttp(mask)
                if mask & required == required
                    && self.address != 0
                    && self.address != WINHTTP_INVALID_STATUS_CALLBACK =>
            {
                Some(self.address)
            }
            _ => None,
        }
    }

    pub(super) fn wininet(&self) -> bool {
        !matches!(self.kind, Kind::WinHttp(_))
    }

    fn event(
        &self,
        handle: usize,
        context: usize,
        created: Option<(usize, bool)>,
    ) -> Option<Event> {
        if self.address == 0 || self.address == WINHTTP_INVALID_STATUS_CALLBACK {
            return None;
        }
        let (source, code) = match self.kind {
            Kind::WinHttp(mask) => {
                let (source, status) = match created {
                    Some((parent, false)) => (parent, WINHTTP_CALLBACK_STATUS_HANDLE_CREATED),
                    Some((_, true)) => (handle, WINHTTP_CALLBACK_STATUS_HANDLE_CREATED),
                    None => (handle, WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING),
                };
                if mask & status == 0 {
                    return None;
                }
                (source, status)
            }
            // Both WinINet versions receive an HINTERNET payload for handle
            // events. Only string notifications require A/W conversion.
            Kind::WinInetA | Kind::WinInetW => {
                if context == 0 {
                    return None;
                }
                match created {
                    Some((parent, _)) => (parent, INTERNET_STATUS_HANDLE_CREATED),
                    None => (handle, INTERNET_STATUS_HANDLE_CLOSING),
                }
            }
        };
        Some(Event {
            target: self.address,
            source,
            context,
            code,
            handle,
        })
    }
}

impl WinHttpHandle {
    pub(super) fn callback(&self) -> &Registration {
        match self {
            Self::Session(s) => &s.callback,
            Self::Connection(c) => &c.callback,
            Self::Request(r) => &r.callback,
            Self::Resolver(r) => &r.callback,
            Self::Socket(s) => &s.callback,
            Self::Service(s) => &s.callback,
        }
    }

    pub(super) fn callback_mut(&mut self) -> &mut Registration {
        match self {
            Self::Session(s) => &mut s.callback,
            Self::Connection(c) => &mut c.callback,
            Self::Request(r) => &mut r.callback,
            Self::Resolver(r) => &mut r.callback,
            Self::Socket(s) => &mut s.callback,
            Self::Service(s) => &mut s.callback,
        }
    }

    fn context(&self) -> usize {
        match self {
            Self::Session(s) => s.context,
            Self::Connection(c) => c.context,
            Self::Request(r) => r.context,
            Self::Resolver(r) => r.context,
            Self::Socket(s) => s.context,
            Self::Service(s) => s.context,
        }
    }

    fn parent(&self) -> Option<usize> {
        match self {
            Self::Session(_) => None,
            Self::Connection(c) => Some(c.parent_session),
            Self::Request(r) => Some(r.parent_connect),
            Self::Resolver(r) => Some(r.parent),
            Self::Socket(s) => Some(s.parent),
            Self::Service(s) => Some(s.parent),
        }
    }
}

fn replace(handle: usize, address: usize, kind: Kind) -> usize {
    let result = HANDLES.with_mut(handle, |obj| {
        let slot = obj.callback_mut();
        if slot.wininet() != !matches!(kind, Kind::WinHttp(_)) {
            return Err(ERROR_INVALID_HANDLE);
        }
        if address == WINHTTP_INVALID_STATUS_CALLBACK {
            return Err(ERROR_INVALID_PARAMETER);
        }
        slot.kind = kind;
        Ok(std::mem::replace(&mut slot.address, address))
    });
    match result.unwrap_or(Err(ERROR_INVALID_HANDLE)) {
        Ok(previous) => {
            if matches!(kind, Kind::WinHttp(_)) {
                crate::teb::set_last_error(0);
            }
            previous
        }
        Err(code) => {
            crate::teb::set_last_error(code);
            WINHTTP_INVALID_STATUS_CALLBACK
        }
    }
}

pub(super) fn set_http(handle: usize, callback: usize, mask: u32) -> usize {
    replace(handle, callback, Kind::WinHttp(mask))
}

pub(super) fn set_internet(handle: usize, callback: usize, unicode: bool) -> usize {
    replace(
        handle,
        callback,
        if unicode {
            Kind::WinInetW
        } else {
            Kind::WinInetA
        },
    )
}

pub(super) fn insert_child(child: WinHttpHandle) -> usize {
    let Some(parent) = child.parent() else {
        return 0;
    };
    let registration = child.callback().clone();
    let context = child.context();
    let request = matches!(&child, WinHttpHandle::Request(_));
    let id = {
        let _guard = HIERARCHY.lock().unwrap_or_else(|e| e.into_inner());
        if !HANDLES.contains(parent) {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return 0;
        }
        HANDLES.insert(child)
    };
    if let Some(event) = registration.event(id, context, Some((parent, request))) {
        event.dispatch();
    }
    id
}

fn invalidate(id: usize, obj: WinHttpHandle, removed: &mut Vec<WinHttpHandle>) {
    let callback = obj.callback();
    if callback.wininet() && !matches!(obj, WinHttpHandle::Request(_)) {
        // WinINet invalidates the full subtree before the first close
        // notification. WinHTTP keeps child handles independently valid.
        let mut keys = HANDLES.keys();
        keys.sort_unstable();
        for child in keys {
            if HANDLES.with(child, |c| c.parent() == Some(id)) == Some(true) {
                if let Some(handle) = HANDLES.remove(child) {
                    invalidate(child, handle, removed);
                }
            }
        }
    }
    if let Some(event) = callback.event(id, obj.context(), None) {
        let _ = callback.lifetime.closing.set(event);
    }
    removed.push(obj);
}

pub(super) fn close(id: usize) -> BOOL {
    let mut removed = Vec::new();
    let http = {
        let _guard = HIERARCHY.lock().unwrap_or_else(|e| e.into_inner());
        let Some(obj) = HANDLES.remove(id) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let http = !obj.callback().wininet();
        invalidate(id, obj, &mut removed);
        http
    };
    // FTP uploads complete at close. No hierarchy or handle table
    // lock may be held while waiting for the final server reply.
    let mut error = None;
    for handle in &removed {
        if let WinHttpHandle::Service(service) = handle {
            if let Err(code) = service.finish() {
                error.get_or_insert(code);
            }
        }
    }
    drop(removed);
    if let Some(code) = error {
        crate::teb::set_last_error(code);
        return FALSE;
    }
    if http {
        crate::teb::set_last_error(0);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::super::{
        HttpOpenRequestW, InternetCloseHandle, InternetConnectA, InternetOpenA, InternetSetOptionW,
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryOption,
        WinHttpSetOption, WinHttpSetStatusCallback,
    };
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::ptr::null;

    type Record = (usize, usize, u32, usize, usize);
    thread_local! {
        static EVENTS: RefCell<Vec<Record>> = const { RefCell::new(Vec::new()) };
        static CLOSE_ON_CREATE: Cell<bool> = const { Cell::new(false) };
    }

    fn take() -> Vec<Record> {
        EVENTS.with(|events| events.take())
    }

    unsafe extern "win64" fn handler(
        source: usize,
        context: usize,
        code: u32,
        info: *const usize,
        size: u32,
    ) {
        let child = if size == 8 && !info.is_null() {
            info.read_unaligned()
        } else {
            0
        };
        let mut value = 0usize;
        if matches!(
            code,
            WINHTTP_CALLBACK_STATUS_HANDLE_CREATED | INTERNET_STATUS_HANDLE_CREATED
        ) {
            // This is a real reentrant callback. The newly created child
            // must already be visible and no handle table lock may be held.
            let mut count = 8;
            if WinHttpQueryOption(child, 45, std::ptr::addr_of_mut!(value).cast(), &mut count)
                == FALSE
            {
                value = usize::MAX;
            }
        }
        EVENTS.with(|events| {
            events
                .borrow_mut()
                .push((source, context, code, child, value))
        });
        if code == WINHTTP_CALLBACK_STATUS_HANDLE_CREATED
            && CLOSE_ON_CREATE.with(|close| close.replace(false))
        {
            WinHttpCloseHandle(child);
        }
        crate::teb::set_last_error(0x1234);
    }

    #[test]
    fn winhttp_inherits_mask_and_delays_close_until_last_child_reference() {
        unsafe {
            take();
            let callback = handler as *const () as usize;
            let session = WinHttpOpen(null(), 1, null(), null(), 0);
            assert_ne!(session, 0);
            let context = 0x1234_0000_9001_0011usize;
            assert_eq!(
                WinHttpSetOption(session, 45, std::ptr::addr_of!(context).cast(), 8),
                TRUE
            );
            assert_eq!(WinHttpSetStatusCallback(session, callback, 0xc00, 0), 0);
            let host = crate::strings::to_wide_z("offline.invalid");
            let connection = WinHttpConnect(session, host.as_ptr(), 443, 0);
            assert_ne!(connection, 0);
            assert_eq!(WinHttpSetStatusCallback(session, 0, 0, 0), callback);
            let request = WinHttpOpenRequest(connection, null(), null(), null(), null(), null(), 0);
            assert_ne!(request, 0);
            assert_eq!(
                take(),
                [
                    (session, context, 0x400, connection, context),
                    (request, context, 0x400, request, context),
                ]
            );
            assert_eq!(WinHttpCloseHandle(connection), TRUE);
            assert_eq!(WinHttpCloseHandle(session), TRUE);
            assert!(take().is_empty());
            assert_eq!(WinHttpCloseHandle(request), TRUE);
            assert_eq!(
                take(),
                [
                    (request, context, 0x800, request, 0),
                    (connection, context, 0x800, connection, 0),
                ]
            );
            assert_eq!(crate::teb::last_error(), 0);
            assert_eq!(
                WinHttpSetStatusCallback(request, callback, 0, 0),
                usize::MAX
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn reentrant_close_and_filtered_notifications_leave_no_live_child() {
        unsafe {
            take();
            let callback = handler as *const () as usize;
            let session = WinHttpOpen(null(), 1, null(), null(), 0);
            let host = crate::strings::to_wide_z("offline.invalid");
            assert_eq!(WinHttpSetStatusCallback(session, callback, 0x400, 0), 0);
            CLOSE_ON_CREATE.with(|close| close.set(true));
            let connection = WinHttpConnect(session, host.as_ptr(), 80, 0);
            assert_ne!(connection, 0);
            assert_eq!(WinHttpCloseHandle(connection), FALSE);
            assert_eq!(WinHttpCloseHandle(session), TRUE);
            assert_eq!(take(), [(session, 0, 0x400, connection, 0)]);
        }
    }

    #[test]
    fn wininet_suppresses_zero_context_and_invalidates_descendants_before_return() {
        unsafe {
            take();
            let callback = handler as *const () as usize;
            let session = InternetOpenA(null(), 1, null(), null(), 0);
            assert_ne!(session, 0);
            assert_eq!(set_internet(session, callback, true), 0);
            assert_eq!(
                InternetSetOptionW(session, 1, std::ptr::addr_of!(callback).cast(), 8),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), 12011);
            let host = b"offline.invalid\0";
            let silent = InternetConnectA(session, host.as_ptr(), 80, null(), null(), 3, 0, 0);
            assert_ne!(silent, 0);
            assert_eq!(InternetCloseHandle(silent), TRUE);
            assert!(take().is_empty());

            let context = 0x0102_0304_aabb_ccddusize;
            let conn = InternetConnectA(session, host.as_ptr(), 80, null(), null(), 3, 0, context);
            assert_ne!(conn, 0);
            assert_eq!(set_internet(session, 0, false), callback);
            let request = HttpOpenRequestW(conn, null(), null(), null(), null(), null(), 0, 55);
            assert_ne!(request, 0);
            assert_eq!(InternetCloseHandle(session), TRUE);
            assert_eq!(InternetCloseHandle(conn), FALSE);
            assert_eq!(InternetCloseHandle(request), FALSE);
            assert_eq!(
                take(),
                [
                    (session, context, 60, conn, context),
                    (conn, 55, 60, request, 55),
                    (request, 55, 70, request, 0),
                    (conn, context, 70, conn, 0),
                ]
            );
        }
    }

    #[test]
    fn internet_open_clears_tls_and_read_errors_update_it_selectively() {
        unsafe fn response_error() -> u32 {
            let mut code = u32::MAX;
            let mut size = 1;
            let mut text = 0xabu16;
            assert_eq!(
                crate::misc::wininet::InternetGetLastResponseInfoW(&mut code, &mut text, &mut size),
                TRUE
            );
            assert_eq!((size, text), (1, 0));
            code
        }
        unsafe {
            let mut count = 77;
            assert_eq!(
                super::super::InternetReadFile(0, std::ptr::null_mut(), 0, &mut count),
                FALSE
            );
            assert_eq!(count, 0);
            assert_eq!(response_error(), ERROR_INVALID_PARAMETER);
            let session = InternetOpenA(null(), 1, null(), null(), 0);
            assert_ne!(session, 0);
            assert_eq!(response_error(), 0);
            let mut data = 0xaa;
            count = 77;
            assert_eq!(
                super::super::InternetReadFile(0, &mut data, 1, &mut count),
                FALSE
            );
            assert_eq!(count, 77);
            assert_eq!(response_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                super::super::InternetReadFile(session, &mut data, 1, &mut count),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), 12018);
            assert_eq!(response_error(), ERROR_INVALID_HANDLE);
            assert_eq!(InternetCloseHandle(session), TRUE);
        }
    }
}
