//! Software devices scoped to the local, in-memory PnP inventory.
//! ABI and lifecycle from Microsoft Learn SwDeviceCreate, SwDeviceClose,
//! SwDeviceSetLifetime, the interface and property APIs in swdevice.h,
//! and SW_DEVICE_CREATE_INFO in swdevicedef.h. The ordinary virtual token
//! lacks Administrators membership, which is required for creation.
use super::*;
use registry::properties::Target;
use std::sync::atomic::Ordering;
use std::sync::Condvar;
use std::thread::ThreadId;

mod input;
use input::{Request, Update};

const ACCESS_DENIED: HRESULT = 0x80070005u32 as HRESULT;
const BAD_HANDLE: HRESULT = 0x80070006u32 as HRESULT;
const NOT_SUPPORTED: HRESULT = 0x80070032u32 as HRESULT;
const EXISTS: HRESULT = 0x800700b7u32 as HRESULT;
const MISSING: HRESULT = 0x80070490u32 as HRESULT;

struct Session {
    node: Arc<local::Node>,
    lifetime: u32,
    running: Option<ThreadId>,
    closing: bool,
}

#[derive(Default)]
struct State {
    sessions: HashMap<usize, Session>,
    allocations: HashMap<usize, Box<[u16]>>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}
static FINISHED: Condvar = Condvar::new();

impl State {
    fn session(&mut self, handle: HANDLE) -> Fallible<&mut Session> {
        self.sessions
            .get_mut(&(handle as usize))
            .filter(|s| !s.closing && !s.node.removed())
            .ok_or(BAD_HANDLE)
    }
}

fn from_cr(cr: u32) -> HRESULT {
    (0x80070000 | CM_MapCrToWin32Err(cr, 31)) as HRESULT
}

// Apply to the same registry-backed store as CM and DevGetObjectProperties.
// Validate the entire update before changing any field.
fn apply(entry: &DevEntry, interface: bool, changes: &[Update]) -> Fallible<()> {
    let target = Target::entry(entry, interface);
    let mut old = Vec::with_capacity(changes.len());
    for change in changes {
        let key = change.key;
        let previous = if !interface && matches!(key, (DEVICE, 14 | 15)) {
            if change.ty > 1 && change.ty != DEVPROP_TYPE_STRING {
                return Err(E_INVALIDARG);
            }
            registry::properties::legacy_value(entry, key.1 - 2, false)
                .map(|(_, data)| (DEVPROP_TYPE_STRING, data))
        } else if target.custom(key) {
            target.get(key)
        } else {
            return Err(ACCESS_DENIED);
        };
        old.push((key, previous));
    }
    for (i, change) in changes.iter().enumerate() {
        if let Err(cr) = target.set(change.key, change.ty, &change.data) {
            for (key, value) in old[..i].iter().rev() {
                let (ty, data) = value
                    .as_ref()
                    .map_or((0, &[][..]), |(ty, bytes)| (*ty, bytes.as_slice()));
                if let Err(code) = target.set(*key, ty, data) {
                    log::warn!("Software device property rollback failed with CONFIGRET {code:#x}");
                }
            }
            return Err(from_cr(cr));
        }
    }
    Ok(())
}

// Reserve one HSWDEVICE per identity. A previously unplugged record is a
// phantom retaining its guest properties until uninstalled.
fn publish(request: Request) -> Fallible<usize> {
    let mut state = state().lock().unwrap();
    if state
        .sessions
        .values()
        .any(|s| s.node.id == request.id && !s.node.removed())
    {
        return Err(EXISTS);
    }
    let old = local::by_id(&request.id);
    let (node, new) = match old {
        Some(DevEntry::Guest(node, _)) => {
            if node.software.as_ref() != Some(&request.software)
                || node.description != request.description
            {
                return Err(E_INVALIDARG);
            }
            (node, false)
        }
        None => (
            local::software_node(&request.id, request.description, request.software)
                .map_err(from_cr)?,
            true,
        ),
        _ => return Err(ACCESS_DENIED),
    };
    let prior = node.present();
    let result = apply(
        &DevEntry::Guest(node.clone(), None),
        false,
        &request.properties,
    )
    .and_then(|_| local::register(&node).map_err(from_cr));
    if let Err(error) = result {
        if new {
            let _ = local::remove(&node, None);
        }
        return Err(error);
    }
    let token = devices::new_cookie();
    state.sessions.insert(
        token,
        Session {
            node,
            lifetime: u32::from(prior),
            running: None,
            closing: false,
        },
    );
    Ok(token)
}

fn dispatch(token: usize, callback: Callback, context: usize) {
    let id = {
        let mut state = state().lock().unwrap();
        let Some(s) = state.sessions.get_mut(&token) else {
            return;
        };
        if s.closing {
            return;
        }
        s.running = Some(std::thread::current().id());
        s.node.present().then(|| to_wide_z(&s.node.id))
    };
    let (status, name) = id
        .as_ref()
        .map_or((MISSING, 0), |name| (S_OK, name.as_ptr() as u64));
    unsafe {
        crate::call_guest8(
            callback.address(),
            token as u64,
            status as u32 as u64,
            context as u64,
            name,
            0,
            0,
            0,
            0,
        );
    }
    let mut state = state().lock().unwrap();
    if let Some(s) = state.sessions.get_mut(&token) {
        s.running = None;
    }
    FINISHED.notify_all();
}

fn begin(request: Request, callback: Callback, context: usize) -> Fallible<usize> {
    // Reserve worker capacity before publication. A failed queue operation
    // cannot leave a devnode visible or modify previously persistent data.
    let (tx, rx) = std::sync::mpsc::channel();
    if crate::kernel32::threadpool::queue_user_work(0, move || {
        if let Ok(token) = rx.recv() {
            dispatch(token, callback, context);
        }
    }) == FALSE
    {
        return Err(E_OUTOFMEMORY);
    }
    let token = publish(request)?;
    if tx.send(token).is_err() {
        SwDeviceClose(token as HANDLE);
        return Err(E_FAIL);
    }
    Ok(token)
}

pub unsafe extern "win64" fn SwDeviceCreate(
    bus: LPCWSTR,
    parent: LPCWSTR,
    info: *const u8,
    count: u32,
    properties: *const u8,
    callback: *const c_void,
    context: *mut c_void,
    out: *mut HANDLE,
) -> HRESULT {
    (|| {
        if !accessible(out as usize, size_of::<HANDLE>(), true) {
            return Err(E_POINTER);
        }
        if bus.is_null() || parent.is_null() || info.is_null() || callback.is_null() {
            return Err(E_INVALIDARG);
        }
        let request = input::capture(bus, parent, info, count, properties)?;
        if IsUserAdmin() == FALSE {
            return Err(ACCESS_DENIED);
        }
        let callback = Callback::retain(callback as usize).ok_or(E_INVALIDARG)?;
        let token = begin(request, callback, context as usize)?;
        out.write_unaligned(token as HANDLE);
        Ok(())
    })()
    .err()
    .unwrap_or(S_OK)
}

pub extern "win64" fn SwDeviceClose(handle: HANDLE) {
    let mut guard = state().lock().unwrap();
    let token = handle as usize;
    let current = std::thread::current().id();
    loop {
        let Some(s) = guard.sessions.get_mut(&token) else {
            return;
        };
        s.closing = true;
        if s.running.is_none_or(|id| id == current) {
            break;
        }
        guard = FINISHED.wait(guard).unwrap();
    }
    let session = guard.sessions.remove(&token).unwrap();
    if session.lifetime == 0 && !session.node.removed() {
        if let Err(code) = local::unplug_software(&session.node) {
            log::warn!("Software device registry cleanup failed with CONFIGRET {code:#x}");
        }
    }
    FINISHED.notify_all();
}

pub unsafe extern "win64" fn SwDeviceGetLifetime(handle: HANDLE, out: *mut u32) -> HRESULT {
    if !accessible(out as usize, 4, true) {
        return E_POINTER;
    }
    let mut guard = state().lock().unwrap();
    let Ok(s) = guard.session(handle) else {
        return BAD_HANDLE;
    };
    out.write_unaligned(s.lifetime);
    S_OK
}

pub extern "win64" fn SwDeviceSetLifetime(handle: HANDLE, lifetime: u32) -> HRESULT {
    if lifetime > 1 {
        return E_INVALIDARG;
    }
    let mut guard = state().lock().unwrap();
    let Ok(s) = guard.session(handle) else {
        return BAD_HANDLE;
    };
    s.lifetime = lifetime;
    S_OK
}

fn owned_link(node: &Arc<local::Node>, path: &str) -> Fallible<DevEntry> {
    let entry = local::by_path(path).ok_or(MISSING)?;
    match &entry {
        DevEntry::Guest(parent, Some(link)) if Arc::ptr_eq(parent, node) && !link.removed() => {
            Ok(entry)
        }
        _ => Err(MISSING),
    }
}

pub unsafe extern "win64" fn SwDevicePropertySet(
    handle: HANDLE,
    count: u32,
    properties: *const u8,
) -> HRESULT {
    (|| {
        if count == 0 {
            return Err(E_INVALIDARG);
        }
        let props = input::properties(count, properties)?;
        let mut guard = state().lock().unwrap();
        let node = guard.session(handle)?.node.clone();
        apply(&DevEntry::Guest(node, None), false, &props)
    })()
    .err()
    .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn SwDeviceInterfacePropertySet(
    handle: HANDLE,
    id: LPCWSTR,
    count: u32,
    properties: *const u8,
) -> HRESULT {
    (|| {
        if count == 0 {
            return Err(E_INVALIDARG);
        }
        let path = u16::input(id).ok_or(E_INVALIDARG)?;
        let props = input::properties(count, properties)?;
        let mut guard = state().lock().unwrap();
        let entry = owned_link(&guard.session(handle)?.node, &path)?;
        apply(&entry, true, &props)
    })()
    .err()
    .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn SwDeviceInterfaceRegister(
    handle: HANDLE,
    class: *const u8,
    reference: LPCWSTR,
    count: u32,
    properties: *const u8,
    enabled: BOOL,
    out: *mut LPWSTR,
) -> HRESULT {
    (|| {
        if !out.is_null() && !accessible(out as usize, size_of::<LPWSTR>(), true) {
            return Err(E_POINTER);
        }
        if !accessible(class as usize, 16, false) {
            return Err(E_INVALIDARG);
        }
        let class = read_guid(class)
            .filter(|g| *g != [0; 16])
            .ok_or(E_INVALIDARG)?;
        let reference = devices::optional_input(reference)
            .map_err(|_| E_INVALIDARG)?
            .unwrap_or_default();
        let properties = input::properties(count, properties)?;
        let mut guard = state().lock().unwrap();
        let node = guard.session(handle)?.node.clone();
        let path = local::endpoint_path(&node, class, &reference).map_err(from_cr)?;
        let previous = owned_link(&node, &path).is_ok();
        let entry = local::attach(&node, class, &reference).map_err(from_cr)?;
        if let Err(e) = apply(&entry, true, &properties) {
            if !previous {
                let _ = local::detach(&entry);
            }
            return Err(e);
        }
        let DevEntry::Guest(_, Some(link)) = entry else {
            return Err(E_FAIL);
        };
        link.enabled.store(enabled != FALSE, Ordering::Release);
        if !out.is_null() {
            let mut copy = to_wide_z(&link.path).into_boxed_slice();
            let ptr = copy.as_mut_ptr();
            guard.allocations.insert(ptr as usize, copy);
            out.write_unaligned(ptr);
        }
        Ok(())
    })()
    .err()
    .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn SwDeviceInterfaceSetState(
    handle: HANDLE,
    id: LPCWSTR,
    enabled: BOOL,
) -> HRESULT {
    (|| {
        let path = u16::input(id).ok_or(E_INVALIDARG)?;
        let mut guard = state().lock().unwrap();
        let entry = owned_link(&guard.session(handle)?.node, &path)?;
        let DevEntry::Guest(_, Some(link)) = entry else {
            return Err(MISSING);
        };
        link.enabled.store(enabled != FALSE, Ordering::Release);
        Ok(())
    })()
    .err()
    .unwrap_or(S_OK)
}

pub extern "win64" fn SwMemFree(memory: *const c_void) {
    state()
        .lock()
        .unwrap()
        .allocations
        .remove(&(memory as usize));
}

#[cfg(test)]
mod tests;
