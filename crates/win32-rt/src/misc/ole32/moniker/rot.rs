//! Local IRunningObjectTable. Adapted from Wine 12.0-rc2
//! dlls/ole32/moniker.c and include/{objidl,wtypes}.idl.
//! Copyright 1998 Marcus Meissner, 1999 Noomen Hamza, 2005 Robert
//! Shearman for CodeWeavers and 2007 Robert Shearman.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Objects and monikers are retained in their owning COM apartment. An MTA
//! shares its entries across threads. No guest callback or final Release
//! runs while holding the table lock.

use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use crate::misc::combase::com150;

const IID_ROT: Guid = guid("00000010-0000-0000-c000-000000000046");
const IID_WEAK_REFERENCE_SOURCE: Guid = guid("00000038-0000-0000-c000-000000000046");
const ALREADY_REGISTERED: HRESULT = 0x0004_01e7;
const ROT_COMPARE_MAX: usize = 2048;
const KEEP_ALIVE: u32 = 1;
const ALLOW_ANY_CLIENT: u32 = 2;

enum Target {
    Strong(ComPtr),
    Weak(ComPtr),
}

impl Target {
    unsafe fn new(object: Interface, flags: u32) -> Hr<Self> {
        if flags & KEEP_ALIVE != 0 {
            return query(object, &IID_IUnknown).map(Self::Strong);
        }
        // A raw non-owning COM pointer can outlive the guest object. Use
        // an actual IWeakReferenceSource when available, never AddRef an
        // object behind a weak registration or dereference a dead pointer.
        let source = match query(object, &IID_WEAK_REFERENCE_SOURCE) {
            Err(E_NOINTERFACE) => {
                log::warn!("IRunningObjectTable::Register cannot observe weak lifetime without IWeakReferenceSource (flags {flags:#x})");
                return Err(E_NOTIMPL);
            }
            other => other?,
        };
        let mut weak = null_mut();
        let hr = call(source.as_ptr(), 3, &[(&mut weak) as Output as u64]);
        owned(hr, weak).map(Self::Weak)
    }

    unsafe fn resolve(&self) -> Hr<ComPtr> {
        match self {
            Self::Strong(object) => Ok(object.clone()),
            Self::Weak(reference) => {
                let mut result = null_mut();
                succeeds(call(
                    reference.as_ptr(),
                    3,
                    &[
                        (&IID_IUnknown) as *const _ as u64,
                        (&mut result) as Output as u64,
                    ],
                ))?;
                ComPtr::from_raw(result).ok_or(MK_E_UNAVAILABLE)
            }
        }
    }
}

struct Registration {
    apartment: ApartmentId,
    cookie: u32,
    moniker: Arc<ComPtr>,
    key: Vec<u8>,
    target: Target,
    changed: AtomicU64,
}

static REGISTRATIONS: Mutex<Vec<Arc<Registration>>> = Mutex::new(Vec::new());
static CREATED: AtomicBool = AtomicBool::new(false);

pub(in crate::misc) fn uninitialize(id: ApartmentId) {
    let removed = {
        let mut entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
        let mut removed = Vec::new();
        let mut index = 0;
        while index < entries.len() {
            if entries[index].apartment == id {
                removed.push(entries.remove(index));
            } else {
                index += 1;
            }
        }
        removed
    };
    drop(removed);
}

unsafe fn reduce(moniker: Interface, ctx: Interface) -> Hr<ComPtr> {
    let mut result = null_mut();
    let hr = call(
        moniker,
        10,
        &[ctx as u64, 0, 0, (&mut result) as Output as u64],
    );
    owned(hr, result)
}

pub(super) unsafe fn key(moniker: Interface, ctx: Interface) -> Hr<Vec<u8>> {
    if objref_target(moniker).is_some() {
        // GetDisplayName would issue a fresh single-use COM transfer on
        // every lookup. It cannot act as a durable ROT comparison key.
        log::warn!("IRunningObjectTable cannot key a live OBJREF display name");
        return Err(MK_E_NOTBINDABLE);
    }
    if let Ok(data) = query(moniker, &IID_IROT_DATA) {
        let mut bytes = vec![0; ROT_COMPARE_MAX];
        let mut len = 0u32;
        let hr = call(
            data.as_ptr(),
            3,
            &[
                bytes.as_mut_ptr() as u64,
                ROT_COMPARE_MAX as u64,
                (&mut len) as *mut _ as u64,
            ],
        );
        succeeds(hr)?;
        if hr != S_OK || len == 0 || len as usize > bytes.len() {
            return Err(E_FAIL);
        }
        bytes.truncate(len as usize);
        return Ok(bytes);
    }
    let display = display_name(moniker, ctx)?;
    let mut clsid = Guid::ZERO;
    succeeds(call(moniker, 3, &[(&mut clsid) as *mut _ as u64]))?;
    Ok(name_key(clsid, &display, false))
}

fn apartment() -> Hr<ApartmentId> {
    current_apartment_id().ok_or(CO_E_NOTINITIALIZED)
}

unsafe fn find(moniker: Interface) -> Hr<Arc<Registration>> {
    if moniker.is_null() {
        return Err(E_INVALIDARG);
    }
    let owner = apartment()?;
    let ctx = context()?;
    let reduced = reduce(moniker, ctx.as_ptr())?;
    let key = key(reduced.as_ptr(), ctx.as_ptr())?;
    let entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
    entries
        .iter()
        .find(|e| e.apartment == owner && e.key == key)
        .cloned()
        .ok_or(MK_E_UNAVAILABLE)
}

pub(super) unsafe fn get(moniker: Interface) -> Hr<ComPtr> {
    find(moniker)?.target.resolve()
}

pub(super) unsafe fn changed(moniker: Interface) -> Hr<FILETIME> {
    Ok(FILETIME::from_u64(
        find(moniker)?.changed.load(Ordering::Acquire),
    ))
}

unsafe fn insert(
    flags: u32,
    object: Interface,
    moniker: Interface,
    cookie: *mut u32,
) -> Hr<HRESULT> {
    if !writable(cookie) {
        return Err(E_INVALIDARG);
    }
    cookie.write_unaligned(0);
    if flags & !(KEEP_ALIVE | ALLOW_ANY_CLIENT) != 0 || object.is_null() || moniker.is_null() {
        return Err(E_INVALIDARG);
    }
    if flags & ALLOW_ANY_CLIENT != 0 {
        // ROTFLAGS_ALLOWANYCLIENT requires a LocalService or RunAs AppID.
        // An in-process guest is neither of these server registrations.
        log::warn!(
            "IRunningObjectTable::Register rejected ROTFLAGS_ALLOWANYCLIENT for a local guest"
        );
        return Err(E_INVALIDARG);
    }
    let owner = apartment()?;
    let target = Target::new(object, flags)?;
    let ctx = context()?;
    let moniker = reduce(moniker, ctx.as_ptr())?;
    let mut changed = FILETIME::default();
    if call(
        moniker.as_ptr(),
        16,
        &[ctx.as_ptr() as u64, 0, (&mut changed) as *mut _ as u64],
    ) < 0
    {
        succeeds(crate::misc::combase::CoFileTimeNow(&mut changed))?;
    }
    let key = key(moniker.as_ptr(), ctx.as_ptr())?;
    if apartment()? != owner {
        return Err(CO_E_NOTINITIALIZED);
    }
    if !writable(cookie) {
        return Err(E_POINTER);
    }

    static NEXT: AtomicU32 = AtomicU32::new(1);
    let mut entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let id = loop {
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        if next != 0 && !entries.iter().any(|r| r.cookie == next) {
            break next;
        }
    };
    let duplicate = entries.iter().any(|e| e.apartment == owner && e.key == key);
    entries.push(Arc::new(Registration {
        apartment: owner,
        cookie: id,
        moniker: Arc::new(moniker),
        key,
        target,
        changed: AtomicU64::new(changed.to_u64()),
    }));
    cookie.write_unaligned(id);
    Ok(if duplicate { ALREADY_REGISTERED } else { S_OK })
}

unsafe extern "win64" fn qi(this: Interface, iid: *const Guid, out: Output) -> HRESULT {
    if prepare(out).is_err() {
        return E_INVALIDARG;
    }
    if !readable(iid) {
        return E_POINTER;
    }
    if !matches!(iid.read_unaligned(), IID_ROT | IID_IUnknown) {
        return E_NOINTERFACE;
    }
    out.write_unaligned(this);
    add_ref(this);
    S_OK
}

// The singleton has permanent process identity, like Wine's static ROT.
unsafe extern "win64" fn add_ref(_this: Interface) -> u32 {
    2
}
unsafe extern "win64" fn release(_this: Interface) -> u32 {
    1
}

unsafe extern "win64" fn register(
    _this: Interface,
    flags: u32,
    object: Interface,
    moniker: Interface,
    cookie: *mut u32,
) -> HRESULT {
    insert(flags, object, moniker, cookie).unwrap_or_else(|hr| hr)
}

unsafe extern "win64" fn revoke(_this: Interface, cookie: u32) -> HRESULT {
    let Ok(owner) = apartment() else {
        return CO_E_NOTINITIALIZED;
    };
    let removed = {
        let mut entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = entries
            .iter()
            .position(|r| r.cookie == cookie && r.apartment == owner)
        else {
            return E_INVALIDARG;
        };
        entries.remove(index)
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn is_running(_this: Interface, moniker: Interface) -> HRESULT {
    match get(moniker) {
        Ok(_) => S_OK,
        Err(MK_E_UNAVAILABLE) => S_FALSE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn get_object(_this: Interface, moniker: Interface, out: Output) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    finish(out, get(moniker))
}

unsafe extern "win64" fn note_change(
    _this: Interface,
    cookie: u32,
    time: *const FILETIME,
) -> HRESULT {
    if !readable(time) {
        return E_INVALIDARG;
    }
    let Ok(owner) = apartment() else {
        return CO_E_NOTINITIALIZED;
    };
    let entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = entries
        .iter()
        .find(|r| r.cookie == cookie && r.apartment == owner)
    else {
        return E_INVALIDARG;
    };
    entry
        .changed
        .store(time.read_unaligned().to_u64(), Ordering::Release);
    S_OK
}

unsafe extern "win64" fn time_of_change(
    _this: Interface,
    moniker: Interface,
    time: *mut FILETIME,
) -> HRESULT {
    if !writable(time) {
        return E_INVALIDARG;
    }
    match changed(moniker) {
        Ok(value) => {
            time.write_unaligned(value);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn enum_running(_this: Interface, out: Output) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    let Ok(owner) = apartment() else {
        return CO_E_NOTINITIALIZED;
    };
    let items = {
        let entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .iter()
            .filter(|e| e.apartment == owner)
            .map(|e| Arc::clone(&e.moniker))
            .collect()
    };
    out.write_unaligned(make_enum(Arc::new(items), 0));
    S_OK
}

pub unsafe extern "win64" fn GetRunningObjectTable(reserved: u32, out: Output) -> HRESULT {
    if reserved != 0 {
        return E_UNEXPECTED;
    }
    if let Err(hr) = apartment() {
        return hr;
    }
    if let Err(hr) = prepare(out) {
        return hr;
    }
    static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
    static OBJECT: OnceLock<usize> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            qi as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            register as *const () as usize,
            revoke as *const () as usize,
            is_running as *const () as usize,
            get_object as *const () as usize,
            note_change as *const () as usize,
            time_of_change as *const () as usize,
            enum_running as *const () as usize,
        ]
    });
    let object = OBJECT.get_or_init(|| table as usize) as *const usize as Interface;
    {
        let _entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
        if !CREATED.swap(true, Ordering::Relaxed) {
            com150::on_rot_created();
        }
    }
    out.write_unaligned(object);
    add_ref(object);
    S_OK
}

/// The returned collection owns the final Releases. Drop it outside all locks.
pub(in crate::misc) fn detach_table() -> impl Sized {
    let mut entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
    com150::on_rot_destroyed();
    CREATED.store(false, Ordering::Relaxed);
    std::mem::take(&mut *entries)
}

pub unsafe extern "win64" fn DestroyRunningObjectTable() {
    drop(detach_table());
}
