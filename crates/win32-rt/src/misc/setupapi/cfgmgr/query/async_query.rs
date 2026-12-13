//! Event-driven DevQuery workers. Win64 ABI and state transitions adapted
//! from Wine 12.0-rc2 include/{devquery,devquerydef}.h and
//! dlls/cfgmgr32/devobject.c, Copyright (C) 2023 Mohamad Al-Jaf and
//! 2025 Vibhav Pant. LGPL-2.1-or-later.
//! The runtime supplies the worker TEB/TLS, registry events and HID changes.

use super::*;
use crate::advapi32::{RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW};
use crate::handles::{self, Event, KObject, WaitResult};
use std::collections::HashSet;
use std::sync::Condvar;
use std::thread::ThreadId;

const UPDATE: u32 = 1;
const ASYNC_CLOSE: u32 = 8;
const ENUM_COMPLETED: u32 = 1;
const ABORTED: u32 = 2;
const CLOSED: u32 = 3;
const ADD: u32 = 1;
const CHANGE: u32 = 2;
const REMOVE: u32 = 3;

#[derive(Clone, Copy)]
#[repr(C)]
struct Action {
    action: u32,
    pad: u32,
    // State changes store a DEV_QUERY_STATE in the first DWORD of the union.
    payload: Object,
}
const _: () = assert!(size_of::<Action>() == 40);

// RegNotifyChangeKeyValue is one-shot. Install the next watch before taking
// the updated snapshot. Closing the private key retires any unfired watch.
struct RegistryWatch {
    key: usize,
    handle: usize,
    event: Arc<Event>,
}

impl RegistryWatch {
    fn new() -> Fallible<Self> {
        let mut key = std::ptr::null_mut();
        let root = 0x8000_0002usize as HANDLE; // HKLM
        let status = unsafe {
            RegOpenKeyExW(
                root,
                to_wide_z(r"SYSTEM\CurrentControlSet").as_ptr(),
                0,
                0x10,
                &mut key,
            )
        };
        if status != 0 {
            return Err((0x8007_0000 | (status & 0xffff)) as HRESULT);
        }
        let event = Arc::new(Event::new(false, false, None));
        let handle = handles::insert(event.clone());
        let watch = Self {
            key: key as usize,
            handle: handle as usize,
            event,
        };
        // The creator thread may exit before the worker. Keep the first
        // registration valid through handoff just like each re-armed watch.
        // REG_NOTIFY_THREAD_AGNOSTIC | CHANGE_NAME | CHANGE_LAST_SET.
        let status = unsafe { RegNotifyChangeKeyValue(key, TRUE, 0x1000_0005, handle, TRUE) };
        if status != 0 {
            return Err((0x8007_0000 | (status & 0xffff)) as HRESULT);
        }
        Ok(watch)
    }
}

impl Drop for RegistryWatch {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.key as HANDLE);
        }
        handles::close(self.handle as HANDLE);
    }
}

#[derive(Default)]
struct Lifetime {
    owner: Option<ThreadId>,
    closing: bool,
    done: bool,
}

struct Control {
    wake: Arc<Event>,
    complete: Condvar,
    state: Mutex<Lifetime>,
    updates: bool,
    asynchronous: bool,
}

fn active() -> &'static Mutex<HashMap<usize, Arc<Control>>> {
    static QUERIES: OnceLock<Mutex<HashMap<usize, Arc<Control>>>> = OnceLock::new();
    QUERIES.get_or_init(Default::default)
}

pub(in super::super) fn signal_hid_change() {
    let events: Vec<_> = active()
        .lock()
        .unwrap()
        .values()
        .filter(|c| c.updates)
        .map(|c| Arc::clone(&c.wake))
        .collect();
    for event in events {
        event.set();
    }
}

struct Worker {
    token: usize,
    control: Arc<Control>,
    query: Query,
    ids: Option<HashSet<String>>,
    callback: Callback,
    context: usize,
}

impl Worker {
    fn closing(&self) -> bool {
        self.control.state.lock().unwrap().closing
    }

    fn send(&self, action: u32, payload: Object) {
        // One Windows worker serializes every callback for this query.
        // No registration, device, registry or handle lock crosses into the
        // guest, which may close the query or perform another lookup here.
        let mut msg = Action {
            action,
            pad: 0,
            payload,
        };
        unsafe {
            crate::call_guest8(
                self.callback.address(),
                self.token as u64,
                self.context as u64,
                (&mut msg as *mut Action) as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }

    fn state(&self, state: u32) {
        self.send(
            0,
            Object {
                kind: state,
                ..Default::default()
            },
        );
    }

    fn object(&self, action: u32, row: &Row) -> Fallible<()> {
        let mut payload = Output::new();
        payload.push(row)?;
        // This private copy remains live exactly for the call. It is never
        // put in the allocation table used by DevFreeObjects.
        self.send(action, payload.first());
        Ok(())
    }

    fn changes(&self, before: &[Row], after: &[Row]) -> Fallible<()> {
        let mut old: HashMap<_, _> = before.iter().map(|r| (r.id.as_str(), r)).collect();
        for row in after {
            if self.closing() {
                return Ok(());
            }
            if let Some(previous) = old.remove(row.id.as_str()) {
                let fields = changed_fields(previous, row);
                if !fields.is_empty() {
                    self.object(
                        CHANGE,
                        &Row {
                            kind: row.kind,
                            id: row.id.clone(),
                            fields,
                        },
                    )?;
                }
            } else {
                self.object(ADD, row)?;
            }
        }
        for row in before {
            if self.closing() {
                return Ok(());
            }
            if old.contains_key(row.id.as_str()) {
                self.object(
                    REMOVE,
                    &Row {
                        kind: row.kind,
                        id: row.id.clone(),
                        fields: Vec::new(),
                    },
                )?;
            }
        }
        Ok(())
    }

    fn run(&self, mut watch: Option<RegistryWatch>) -> Fallible<()> {
        let mut previous = Vec::new();
        let mut initial = true;
        while !self.closing() {
            if initial || self.control.updates {
                let entries = self.query.inventory()?;
                let rows = self.query.rows(&entries, |id| {
                    self.ids
                        .as_ref()
                        .is_none_or(|ids| ids.contains(&id.to_ascii_lowercase()))
                })?;
                self.changes(&previous, &rows)?;
                if self.closing() {
                    break;
                }
                if initial {
                    self.state(ENUM_COMPLETED);
                    initial = false;
                }
                if self.control.updates {
                    previous = rows;
                }
            }
            if self.closing() || (!self.control.updates && !self.control.asynchronous) {
                break;
            }
            let mut events: Vec<Arc<dyn KObject>> = vec![self.control.wake.clone()];
            if let Some(w) = &watch {
                events.push(w.event.clone());
            }
            match handles::wait_for(&events, false, INFINITE, false) {
                WaitResult::Object(0) => {}
                WaitResult::Object(1) => watch = Some(RegistryWatch::new()?),
                _ => return Err(E_FAIL),
            }
        }
        Ok(())
    }

    fn execute(self, watch: Option<RegistryWatch>) -> u32 {
        // Creation holds this mutex until it has published the handle.
        self.control.state.lock().unwrap().owner = Some(std::thread::current().id());
        let result = self.run(watch);
        if self.closing() && self.control.asynchronous {
            self.state(CLOSED);
        } else if let Err(hr) = result {
            log::warn!("DevCreateObjectQuery worker aborted with HRESULT {hr:#x}");
            self.state(ABORTED);
        }
        // No callback can run after Closed or Aborted. Release the image
        // before waking clients that requested a synchronous close.
        drop(self.callback);
        let closing = {
            let mut state = self.control.state.lock().unwrap();
            state.done = true;
            state.owner = None;
            self.control.complete.notify_all();
            state.closing
        };
        if closing {
            active().lock().unwrap().remove(&self.token);
        }
        0
    }
}

// Updates report only changed properties. A property that ceased to exist
// in an all-properties result is sent once with DEVPROP_TYPE_EMPTY.
fn changed_fields(before: &Row, after: &Row) -> Vec<Field> {
    if before.fields == after.fields {
        return Vec::new();
    }
    let mut old: HashMap<_, _> = before.fields.iter().map(|(key, v)| (*key, v)).collect();
    let mut changed: Vec<Field> = after
        .fields
        .iter()
        .filter(|(key, v)| old.get(key).copied() != Some(v))
        .cloned()
        .collect();
    for (key, _) in &after.fields {
        old.remove(key);
    }
    for (key, _) in &before.fields {
        if old.remove(key).is_some() {
            changed.push((*key, None));
        }
    }
    changed
}

pub extern "win64" fn DevCloseObjectQuery(handle: HANDLE) {
    let token = handle as usize;
    let control = active().lock().unwrap().get(&token).cloned();
    let Some(control) = control else {
        return;
    };
    let mut state = control.state.lock().unwrap();
    state.closing = true;
    control.wake.set();
    if !control.asynchronous && !state.done {
        if state.owner == Some(std::thread::current().id()) {
            // The Windows contract requires AsyncClose for a self-close.
            // Cancel subsequent delivery rather than waiting on this callback.
            log::warn!("DevCloseObjectQuery called on its own callback without AsyncClose");
            return;
        }
        while !state.done {
            state = control.complete.wait(state).unwrap();
        }
    }
    if state.done {
        drop(state);
        active().lock().unwrap().remove(&token);
    }
}

enum Scope {
    All,
    One(LPCWSTR),
    Many(LPCWSTR),
}

impl Scope {
    unsafe fn read(self) -> Fallible<Option<HashSet<String>>> {
        let (source, multi) = match self {
            Self::All => return Ok(None),
            Self::One(s) => (s, false),
            Self::Many(s) => (s, true),
        };
        if source.is_null() {
            return Err(E_INVALIDARG);
        }
        let mut ids = HashSet::new();
        let mut words = Vec::new();
        let mut checked_end = 0;
        for i in 0..MAX_INPUT_ITEMS as usize {
            let address = (source as usize).checked_add(2 * i).ok_or(E_INVALIDARG)?;
            let end = address.checked_add(2).ok_or(E_INVALIDARG)?;
            if end > checked_end {
                let len = (4096 - address % 4096).max(2);
                checked_end = address.checked_add(len).ok_or(E_INVALIDARG)?;
                if !accessible(address, len, false) {
                    return Err(E_INVALIDARG);
                }
            }
            let next = (address as *const u16).read_unaligned();
            if next != 0 {
                words.push(next);
            } else if words.is_empty() {
                if ids.is_empty() {
                    return Err(E_INVALIDARG);
                }
                return Ok(Some(ids));
            } else {
                let id = String::from_utf16(&words).map_err(|_| E_INVALIDARG)?;
                ids.insert(id.to_ascii_lowercase());
                if !multi {
                    return Ok(Some(ids));
                }
                words.clear();
            }
        }
        Err(E_INVALIDARG)
    }
}

unsafe fn create(
    kind: u32,
    scope: Scope,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nfilters: u32,
    filters: *const u8,
    nparams: u32,
    params: *const u8,
    callback: usize,
    context: *mut c_void,
    handle: *mut HANDLE,
) -> HRESULT {
    if !accessible(handle as usize, 8, true) {
        return E_INVALIDARG;
    }
    handle.write_unaligned(std::ptr::null_mut());
    if callback == 0 {
        return E_INVALIDARG;
    }
    let query = match Query::read(
        kind,
        flags & !(UPDATE | ASYNC_CLOSE),
        nkeys,
        keys,
        nfilters,
        filters,
        nparams,
        params,
    ) {
        Ok(query) => query,
        Err(hr) => return hr,
    };
    if let Err(hr) = query.check_provider() {
        return hr;
    }
    let ids = match scope.read() {
        Ok(ids) => ids,
        Err(hr) => return hr,
    };
    let Some(callback) = Callback::retain(callback) else {
        return E_INVALIDARG;
    };
    let watch = if flags & UPDATE != 0 {
        match RegistryWatch::new() {
            Ok(watch) => Some(watch),
            Err(hr) => return hr,
        }
    } else {
        None
    };
    let control = Arc::new(Control {
        wake: Arc::new(Event::new(false, false, None)),
        complete: Condvar::new(),
        state: Mutex::new(Lifetime::default()),
        updates: flags & UPDATE != 0,
        asynchronous: flags & ASYNC_CLOSE != 0,
    });
    let token = devices::new_cookie();
    let worker = Worker {
        token,
        control: Arc::clone(&control),
        query,
        ids,
        callback,
        context: context as usize,
    };
    let _gate = control.state.lock().unwrap();
    active().lock().unwrap().insert(token, Arc::clone(&control));
    if let Err(error) =
        crate::thread::spawn(Box::new(move || worker.execute(watch)), 0, false, false)
    {
        active().lock().unwrap().remove(&token);
        log::warn!("DevCreateObjectQuery could not start a Windows worker: {error}");
        return E_OUTOFMEMORY;
    }
    handle.write_unaligned(token as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn DevCreateObjectQuery(
    kind: u32,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nfilters: u32,
    filters: *const u8,
    callback: usize,
    context: *mut c_void,
    handle: *mut HANDLE,
) -> HRESULT {
    create(
        kind,
        Scope::All,
        flags,
        nkeys,
        keys,
        nfilters,
        filters,
        0,
        null(),
        callback,
        context,
        handle,
    )
}

pub unsafe extern "win64" fn DevCreateObjectQueryEx(
    kind: u32,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nfilters: u32,
    filters: *const u8,
    nparams: u32,
    params: *const u8,
    callback: usize,
    context: *mut c_void,
    handle: *mut HANDLE,
) -> HRESULT {
    create(
        kind,
        Scope::All,
        flags,
        nkeys,
        keys,
        nfilters,
        filters,
        nparams,
        params,
        callback,
        context,
        handle,
    )
}

pub unsafe extern "win64" fn DevCreateObjectQueryFromId(
    kind: u32,
    id: LPCWSTR,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nfilters: u32,
    filters: *const u8,
    callback: usize,
    context: *mut c_void,
    handle: *mut HANDLE,
) -> HRESULT {
    create(
        kind,
        Scope::One(id),
        flags,
        nkeys,
        keys,
        nfilters,
        filters,
        0,
        null(),
        callback,
        context,
        handle,
    )
}

pub unsafe extern "win64" fn DevCreateObjectQueryFromIdEx(
    kind: u32,
    id: LPCWSTR,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nfilters: u32,
    filters: *const u8,
    nparams: u32,
    params: *const u8,
    callback: usize,
    context: *mut c_void,
    handle: *mut HANDLE,
) -> HRESULT {
    create(
        kind,
        Scope::One(id),
        flags,
        nkeys,
        keys,
        nfilters,
        filters,
        nparams,
        params,
        callback,
        context,
        handle,
    )
}

pub unsafe extern "win64" fn DevCreateObjectQueryFromIds(
    kind: u32,
    ids: LPCWSTR,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nfilters: u32,
    filters: *const u8,
    callback: usize,
    context: *mut c_void,
    handle: *mut HANDLE,
) -> HRESULT {
    create(
        kind,
        Scope::Many(ids),
        flags,
        nkeys,
        keys,
        nfilters,
        filters,
        0,
        null(),
        callback,
        context,
        handle,
    )
}

pub unsafe extern "win64" fn DevCreateObjectQueryFromIdsEx(
    kind: u32,
    ids: LPCWSTR,
    flags: u32,
    nkeys: u32,
    keys: *const u8,
    nfilters: u32,
    filters: *const u8,
    nparams: u32,
    params: *const u8,
    callback: usize,
    context: *mut c_void,
    handle: *mut HANDLE,
) -> HRESULT {
    create(
        kind,
        Scope::Many(ids),
        flags,
        nkeys,
        keys,
        nfilters,
        filters,
        nparams,
        params,
        callback,
        context,
        handle,
    )
}

#[cfg(test)]
mod tests;
