//! IMessage over an OLE structured storage object. The caller owns the
//! storage and chooses whether SaveChanges commits it. Session closure
//! invalidates outstanding messages without reusing their interface IDs.
use super::values::{self as v, out, Allocators, Property, Result};
use super::*;
use crate::com::ComPtr;
use crate::misc::combase::interface::validate_function;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};

mod store;

const IID_MESSAGE: Guid = guid("00020307-0000-0000-c000-000000000046");
const UNKNOWN_FLAGS: HRESULT = 0x8004_0106u32 as i32;
const INVALID_OBJECT: HRESULT = 0x8004_0108u32 as i32;
const BUSY: HRESULT = 0x8004_010bu32 as i32;
const NO_COMMIT: u32 = 1;
const MANDATORY: u32 = 1;
const READABLE: u32 = 2;
const WRITABLE: u32 = 4;
const NOT_PRESENT: u32 = 8;
const SUPPORT_MASK: u32 = 0x340d_0003;
const STORE_UNICODE_OK: u32 = 0x40000;
const MESSAGE_FLAGS: u32 = 0x0e07_0003;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    property: Property,
    flags: u32,
}
type Properties = BTreeMap<u32, Item>;

struct State {
    properties: Properties,
    streams: BTreeSet<u32>,
    writable: bool,
    saving: bool,
}

impl State {
    fn modify(&self) -> Result<()> {
        if !self.writable {
            return Err(MAPI_E_NO_ACCESS);
        }
        if self.saving {
            return Err(BUSY);
        }
        Ok(())
    }
    fn get(&self, tag: u32) -> Option<&Item> {
        self.properties
            .get(&prop_id(tag))
            .filter(|p| p.property.matches(tag))
    }
}

struct Session {
    _malloc: ComPtr,
    flags: u32,
    messages: Mutex<Vec<Weak<Core>>>,
}

struct Resources {
    _malloc: ComPtr,
    storage: ComPtr,
}

struct Core {
    alloc: Allocators,
    flags: u32,
    resources: Mutex<Option<Arc<Resources>>>,
    state: Mutex<State>,
}

impl Core {
    fn active(&self) -> Result<Arc<Resources>> {
        self.resources
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(INVALID_OBJECT)
    }
    fn close(&self) {
        let old = self
            .resources
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(old);
    }
}

struct Message {
    core: Arc<Core>,
    callback: usize,
    caller_data: u32,
}

type This = *mut ComObj<Message>;
#[derive(Default)]
struct Registry {
    sessions: HashMap<usize, Arc<Session>>,
    messages: HashMap<usize, Weak<Core>>,
}

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| Mutex::new(Registry::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn lookup(object: LPVOID) -> Result<Arc<Core>> {
    let core = registry()
        .messages
        .get(&(object as usize))
        .and_then(Weak::upgrade)
        .ok_or(INVALID_OBJECT)?;
    core.active()?;
    Ok(core)
}

pub(crate) unsafe extern "win64" fn OpenIMsgSession(
    malloc: LPVOID,
    flags: u32,
    result: *mut LPVOID,
) -> HRESULT {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    if !out(result) || malloc.is_null() {
        return E_INVALIDARG;
    }
    if flags & !MAPI_UNICODE != 0 {
        return UNKNOWN_FLAGS;
    }
    let Ok(malloc) = v::retain(malloc) else {
        return E_INVALIDARG;
    };
    let session = Arc::new(Session {
        _malloc: malloc,
        flags,
        messages: Mutex::new(Vec::new()),
    });
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    registry().sessions.insert(id, session);
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(result, id as LPVOID);
    S_OK
}

pub(crate) unsafe extern "win64" fn CloseIMsgSession(session: LPVOID) {
    let removed = registry().sessions.remove(&(session as usize));
    if let Some(previous) = removed {
        let children =
            std::mem::take(&mut *previous.messages.lock().unwrap_or_else(|e| e.into_inner()));
        for child in children.into_iter().filter_map(|m| m.upgrade()) {
            child.close();
        }
        drop(previous);
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Translate the common structured-storage failures used by message
/// streams. Preserve success, unrelated facilities and unrecognized codes.
pub(crate) unsafe extern "win64" fn MapStorageSCode(code: HRESULT) -> HRESULT {
    match code as u32 {
        0x8003_0001 => MAPI_E_NO_SUPPORT,
        0x8003_0002 | 0x8003_0003 => MAPI_E_NOT_FOUND,
        0x8003_0004 => 0x8004_010eu32 as i32,
        0x8003_0005 | 0x8003_0013 => MAPI_E_NO_ACCESS,
        0x8003_0006 | 0x8003_0102 => INVALID_OBJECT,
        0x8003_0008 => E_OUTOFMEMORY,
        0x8003_0009 | 0x8003_0057 | 0x8003_00fc => E_INVALIDARG,
        0x8003_0019 | 0x8003_001d | 0x8003_001e => 0x8004_0116u32 as i32,
        0x8003_0020 | 0x8003_0021 => BUSY,
        0x8003_0050 => 0x8004_0604u32 as i32,
        0x8003_0070 => v::DISK_FULL,
        0x8003_00fb | 0x8003_0109 => v::CORRUPT,
        0x8003_00ff => UNKNOWN_FLAGS,
        0x8003_0101 => 0x8004_0109u32 as i32,
        _ => code,
    }
}

pub(crate) unsafe extern "win64" fn OpenIMsgOnIStg(
    session: LPVOID,
    alloc: LPVOID,
    more: LPVOID,
    free: LPVOID,
    malloc: LPVOID,
    support: LPVOID,
    storage: LPVOID,
    callback: LPVOID,
    caller_data: u32,
    flags: u32,
    result: *mut LPVOID,
) -> HRESULT {
    if !out(result) || malloc.is_null() || storage.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(result);
    if flags & !(NO_COMMIT | MAPI_UNICODE) != 0 {
        return UNKNOWN_FLAGS;
    }
    if !support.is_null() {
        return MAPI_E_NO_SUPPORT;
    }
    if !callback.is_null() && validate_function(callback as usize).is_err() {
        return E_INVALIDARG;
    }
    let alloc = match Allocators::new(alloc, more, free) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let session_id = session as usize;
    let session = registry().sessions.get(&session_id).cloned();
    if session_id != 0 && session.is_none() {
        return E_INVALIDARG;
    }
    let flags = flags | session.as_ref().map_or(0, |s| s.flags);
    let Ok(malloc) = v::retain(malloc) else {
        return E_INVALIDARG;
    };
    let Ok(storage) = v::retain(storage) else {
        return E_INVALIDARG;
    };
    let mut state = match store::load(storage.as_ptr()) {
        Ok(s) => s,
        Err(e) => return MapStorageSCode(e),
    };
    if flags & MAPI_UNICODE != 0 && state.writable {
        let mask = state
            .get(SUPPORT_MASK)
            .map_or(0, |i| i.property.borrowed().u4())
            | STORE_UNICODE_OK;
        let property = match Property::new(SUPPORT_MASK, mask.to_le_bytes().to_vec()) {
            Ok(p) => p,
            Err(e) => return e,
        };
        state.properties.insert(
            prop_id(SUPPORT_MASK),
            Item {
                property,
                flags: READABLE,
            },
        );
    }
    let core = Arc::new(Core {
        flags,
        alloc,
        resources: Mutex::new(Some(Arc::new(Resources {
            storage,
            _malloc: malloc,
        }))),
        state: Mutex::new(state),
    });
    let mut reg = registry();
    if let Some(s) = session.as_ref() {
        if !reg
            .sessions
            .get(&session_id)
            .is_some_and(|v| Arc::ptr_eq(v, s))
        {
            return INVALID_OBJECT;
        }
        let mut children = s.messages.lock().unwrap_or_else(|e| e.into_inner());
        children.retain(|m| m.strong_count() != 0);
        children.push(Arc::downgrade(&core));
    }
    let value = ComObj::new(
        table(),
        Message {
            core: core.clone(),
            callback: callback as usize,
            caller_data,
        },
    );
    reg.messages.insert(value as usize, Arc::downgrade(&core));
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(result, value.cast());
    S_OK
}

pub(crate) unsafe extern "win64" fn GetAttribIMsgOnIStg(
    object: LPVOID,
    requested: *const SPropTagArray,
    result: *mut *mut u32,
) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    let core = match lookup(object) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let tags = match v::tags(requested) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let attributes: Vec<_> = {
        let state = core.state.lock().unwrap_or_else(|e| e.into_inner());
        tags.iter()
            .map(|&tag| state.get(tag).map_or(NOT_PRESENT, |item| item.flags))
            .collect()
    };
    let buf = match core.alloc.tag_array(&attributes) {
        Ok(p) => p,
        Err(e) => return e,
    };
    ptr::write_unaligned(result, buf.into_raw().cast());
    S_OK
}

fn problem(index: usize, tag: u32, scode: HRESULT) -> SPropProblem {
    SPropProblem {
        ulIndex: index as u32,
        ulPropTag: tag,
        scode,
    }
}

pub(crate) unsafe extern "win64" fn SetAttribIMsgOnIStg(
    object: LPVOID,
    requested: *const SPropTagArray,
    attrs: *const u32,
    results: *mut *mut SPropProblemArray,
) -> HRESULT {
    if !results.is_null() && !out(results) {
        return E_INVALIDARG;
    }
    let core = match lookup(object) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let tags = match v::tags(requested) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let attrs = match v::tags(attrs.cast()) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if tags.len() != attrs.len() || attrs.iter().any(|a| a & !7 != 0) {
        return E_INVALIDARG;
    }
    write_null_out(results);
    let mut problems = Vec::new();
    {
        let mut state = core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = state.modify() {
            return e;
        }
        for (i, (tag, flags)) in tags.into_iter().zip(attrs).enumerate() {
            if let Some(item) = state
                .properties
                .get_mut(&prop_id(tag))
                .filter(|i| i.property.matches(tag))
            {
                item.flags = flags;
            } else {
                problems.push(problem(i, tag, MAPI_E_NOT_FOUND));
            }
        }
    }
    core.alloc.finish_problems(&problems, results)
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, result: *mut LPVOID) -> HRESULT {
    if !out(result) {
        return E_POINTER;
    }
    write_null_out(result);
    if !mailbox::readable(iid) {
        return E_INVALIDARG;
    }
    let iid = ptr::read_unaligned(iid);
    if iid != IID_IUnknown && iid != IID_IMAPIProp && iid != IID_MESSAGE {
        return E_NOINTERFACE;
    }
    if add_ref(this) == 0 {
        return INVALID_OBJECT;
    }
    ptr::write_unaligned(result, this.cast());
    S_OK
}

unsafe extern "win64" fn add_ref(this: This) -> u32 {
    (*this)
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            if n == 0 {
                None
            } else {
                n.checked_add(1)
            }
        })
        .map_or(0, |n| n + 1)
}

unsafe extern "win64" fn release(this: This) -> u32 {
    let Ok(old) = (*this)
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
    else {
        return 0;
    };
    if old != 1 {
        return old - 1;
    }
    registry().messages.remove(&(this as usize));
    let inner = ComObj::inner(this);
    inner.core.close();
    if inner.callback != 0 && validate_function(inner.callback).is_ok() {
        crate::call_guest8(
            inner.callback,
            inner.caller_data as u64,
            this as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
    }
    drop(Box::from_raw(this));
    MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    0
}

unsafe extern "win64" fn save_changes(this: This, flags: u32) -> HRESULT {
    if flags & !7 != 0 || flags & 3 == 3 {
        return UNKNOWN_FLAGS;
    }
    let core = &ComObj::inner(this).core;
    let Ok(resources) = core.active() else {
        return INVALID_OBJECT;
    };
    let (props, previous) = {
        let mut s = core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = s.modify() {
            return e;
        }
        s.saving = true;
        (s.properties.clone(), s.streams.clone())
    };
    let result = store::save(
        resources.storage.as_ptr(),
        &props,
        &previous,
        core.flags & NO_COMMIT == 0,
    );
    let mut s = core.state.lock().unwrap_or_else(|e| e.into_inner());
    s.saving = false;
    match result {
        Ok(streams) => {
            s.streams = streams;
            s.writable = flags & 2 != 0;
            S_OK
        }
        Err(e) => MapStorageSCode(e),
    }
}

unsafe extern "win64" fn get_props(
    this: This,
    requested: *const SPropTagArray,
    flags: u32,
    count: *mut u32,
    result: *mut *mut SPropValue,
) -> HRESULT {
    if !out(count) || !out(result) {
        return E_INVALIDARG;
    }
    if flags & !MAPI_UNICODE != 0 {
        return UNKNOWN_FLAGS;
    }
    let core = match lookup(this.cast()) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let wanted = if requested.is_null() {
        None
    } else {
        match v::tags(requested) {
            Ok(t) => Some(t),
            Err(e) => return e,
        }
    };
    let snapshot: Vec<_> = {
        let s = core.state.lock().unwrap_or_else(|e| e.into_inner());
        let list = wanted.unwrap_or_else(|| {
            s.properties
                .values()
                .map(|item| item.property.tag)
                .collect()
        });
        list.into_iter()
            .map(|tag| {
                let value = match s.get(tag) {
                    None => Err(MAPI_E_NOT_FOUND),
                    Some(item) if item.flags & READABLE == 0 => Err(MAPI_E_NO_ACCESS),
                    Some(item) => Ok(item.property.clone()),
                };
                (tag, value)
            })
            .collect()
    };
    let buf = match core
        .alloc
        .allocate(snapshot.len() * size_of::<SPropValue>())
    {
        Ok(b) => b,
        Err(e) => return e,
    };
    let mut hr = S_OK;
    for (i, (tag, entry)) in snapshot.iter().enumerate() {
        let value = match entry {
            Ok(p) => match buf.copy(p) {
                Ok(value) => value,
                Err(e) => return e,
            },
            Err(e) => {
                hr = MAPI_W_ERRORS_RETURNED;
                v::error_value(*tag, *e)
            }
        };
        ptr::write_unaligned(buf.p.cast::<SPropValue>().add(i), value);
    }
    ptr::write_unaligned(count, snapshot.len() as u32);
    ptr::write_unaligned(result, buf.into_raw().cast());
    hr
}

unsafe extern "win64" fn get_prop_list(
    this: This,
    flags: u32,
    result: *mut *mut SPropTagArray,
) -> HRESULT {
    if flags & !MAPI_UNICODE != 0 {
        return UNKNOWN_FLAGS;
    }
    if !out(result) {
        return E_INVALIDARG;
    }
    let core = match lookup(this.cast()) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let tags: Vec<_> = core
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .properties
        .values()
        .map(|i| i.property.tag)
        .collect();
    let buf = match core.alloc.tag_array(&tags) {
        Ok(b) => b,
        Err(e) => return e,
    };
    ptr::write_unaligned(result, buf.into_raw().cast());
    S_OK
}

unsafe extern "win64" fn set_props(
    this: This,
    count: u32,
    values: *const SPropValue,
    results: *mut *mut SPropProblemArray,
) -> HRESULT {
    if !results.is_null() && !out(results) {
        return E_INVALIDARG;
    }
    write_null_out(results);
    let core = match lookup(this.cast()) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let values = match Property::array(values, count) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if values
        .iter()
        .any(|p| prop_id(p.tag) >= 0x8000 || prop_type(p.tag) == PT_ERROR)
    {
        return MAPI_E_NO_SUPPORT;
    }
    let mut problems = Vec::new();
    {
        let mut s = core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = s.modify() {
            return e;
        }
        for (i, property) in values.into_iter().enumerate() {
            let id = prop_id(property.tag);
            let flags = s
                .properties
                .get(&id)
                .map_or(READABLE | WRITABLE, |p| p.flags);
            if flags & WRITABLE == 0 {
                problems.push(problem(i, property.tag, MAPI_E_NO_ACCESS));
            } else {
                s.properties.insert(id, Item { property, flags });
            }
        }
    }
    core.alloc.finish_problems(&problems, results)
}

unsafe extern "win64" fn delete_props(
    this: This,
    requested: *const SPropTagArray,
    results: *mut *mut SPropProblemArray,
) -> HRESULT {
    if !results.is_null() && !out(results) {
        return E_INVALIDARG;
    }
    write_null_out(results);
    let core = match lookup(this.cast()) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let tags = match v::tags(requested) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut problems = Vec::new();
    {
        let mut s = core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = s.modify() {
            return e;
        }
        for (i, tag) in tags.into_iter().enumerate() {
            if let Some(item) = s.get(tag) {
                if item.flags & (MANDATORY | WRITABLE) != WRITABLE {
                    problems.push(problem(i, tag, MAPI_E_NO_ACCESS));
                } else {
                    s.properties.remove(&prop_id(tag));
                }
            }
        }
    }
    core.alloc.finish_problems(&problems, results)
}

unsafe extern "win64" fn set_read_flag(this: This, flags: u32) -> HRESULT {
    if flags & !5 != 0 {
        return MAPI_E_NO_SUPPORT;
    }
    let core = match lookup(this.cast()) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let mut s = core.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = s.modify() {
        return e;
    }
    let item = s.get(MESSAGE_FLAGS);
    let attributes = item.map_or(READABLE | WRITABLE, |i| i.flags);
    if attributes & WRITABLE == 0 {
        return MAPI_E_NO_ACCESS;
    }
    let current = item.map_or(0, |i| i.property.borrowed().u4());
    let bits = if flags & 4 != 0 {
        current & !1
    } else {
        current | 1
    };
    let property = match Property::new(MESSAGE_FLAGS, bits.to_le_bytes().to_vec()) {
        Ok(p) => p,
        Err(e) => return e,
    };
    s.properties.insert(
        prop_id(MESSAGE_FLAGS),
        Item {
            property,
            flags: attributes,
        },
    );
    S_OK
}

unsafe extern "win64" fn subtable(_this: This, _flags: u32, result: *mut LPVOID) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    write_null_out(result);
    MAPI_E_NO_SUPPORT
}
unsafe extern "win64" fn open_attach(
    _this: This,
    _n: u32,
    _id: *const Guid,
    _flags: u32,
    result: *mut LPVOID,
) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    write_null_out(result);
    MAPI_E_NOT_FOUND
}
unsafe extern "win64" fn create_attach(
    _this: This,
    _id: *const Guid,
    _flags: u32,
    _n: *mut u32,
    result: *mut LPVOID,
) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    write_null_out(result);
    MAPI_E_NO_SUPPORT
}
unsafe extern "win64" fn delete_attach(
    _this: This,
    _n: u32,
    _ui: u32,
    _progress: LPVOID,
    _flags: u32,
) -> HRESULT {
    MAPI_E_NOT_FOUND
}
unsafe extern "win64" fn modify_recipients(_this: This, _flags: u32, _list: LPVOID) -> HRESULT {
    MAPI_E_NO_SUPPORT
}
unsafe extern "win64" fn submit(_this: This, _flags: u32) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

fn table() -> *const usize {
    // The shared unsupported IMAPIProp methods do not dereference 'this'.
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            iprop_get_last_error as *const () as usize,
            save_changes as *const () as usize,
            get_props as *const () as usize,
            get_prop_list as *const () as usize,
            iprop_open_property as *const () as usize,
            set_props as *const () as usize,
            delete_props as *const () as usize,
            iprop_copy_to as *const () as usize,
            iprop_copy_props as *const () as usize,
            iprop_get_names_from_ids as *const () as usize,
            iprop_get_ids_from_names as *const () as usize,
            subtable as *const () as usize,
            open_attach as *const () as usize,
            create_attach as *const () as usize,
            delete_attach as *const () as usize,
            subtable as *const () as usize,
            modify_recipients as *const () as usize,
            submit as *const () as usize,
            set_read_flag as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_codes_and_session_reject_invalid_inputs() {
        unsafe {
            assert_eq!(MapStorageSCode(S_FALSE), S_FALSE);
            assert_eq!(MapStorageSCode(0x8003_0070u32 as i32), v::DISK_FULL);
            assert_eq!(MapStorageSCode(0x8003_0002u32 as i32), MAPI_E_NOT_FOUND);
            let sentinel = 0x7777usize as LPVOID;
            let mut output = sentinel;
            assert_eq!(
                OpenIMsgSession(ptr::null_mut(), 0, &mut output),
                E_INVALIDARG
            );
            assert_eq!(output, sentinel);
            let mut attrs = sentinel.cast();
            assert_eq!(
                GetAttribIMsgOnIStg(sentinel, ptr::null(), &mut attrs),
                INVALID_OBJECT
            );
            assert_eq!(attrs, sentinel.cast());
        }
    }
}
