//! In-process OLE class servers. Adapted from Wine 12.0-rc2
//! dlls/ole32/{oleproxy,git,compobj}.c and include/objidlbase.idl.
//! Copyright 1995 Martin von Loewis, 1998 Justin Bradford, 1999 Francis
//! Beaudet and Sylvain St-Germain, 2001 Ove Kåven (TransGaming Technologies),
//! 2002 Marcus Meissner, 2003-04 Mike Hearn, 2005-06 Robert Shearman (CodeWeavers).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_UNEXPECTED};
use crate::com::{guid, register_vtable_once, ComPtr, Guid, IID_IUnknown};
use crate::kernel32::{memory::inaccessible, process::GetLastError, threads};
use crate::misc::combase::{self, current_apartment_id, ApartmentId};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

type Interface = *mut c_void;
type Output = *mut Interface;
const GLOBAL_TABLE: Guid = guid("00000323-0000-0000-c000-000000000046");
const MANUAL_EVENT: Guid = guid("0000032c-0000-0000-c000-000000000046");
const IID_GLOBAL_TABLE: Guid = guid("00000146-0000-0000-c000-000000000046");
const IID_SYNCHRONIZE: Guid = guid("00000030-0000-0000-c000-000000000046");
const IID_SYNCHRONIZE_HANDLE: Guid = guid("00000031-0000-0000-c000-000000000046");
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;
const RPC_E_INVALID_OBJREF: HRESULT = 0x8001_011du32 as i32;

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), true).is_none()
}

unsafe fn read_id(p: *const Guid) -> Option<Guid> {
    (!p.is_null() && inaccessible(p as usize, size_of::<Guid>(), false).is_none())
        .then(|| p.read_unaligned())
}

unsafe fn clear(out: Output) -> bool {
    if !writable(out) {
        return false;
    }
    out.write_unaligned(null_mut());
    true
}

pub(super) fn known_class(clsid: Guid) -> bool {
    clsid == GLOBAL_TABLE || clsid == MANUAL_EVENT
}

pub unsafe extern "win64" fn Ole32DllGetClassObject(
    class: *const u8,
    iid: *const u8,
    out: Output,
) -> HRESULT {
    if !clear(out) {
        return E_POINTER;
    }
    let (Some(class), Some(iid)) = (read_id(class.cast()), read_id(iid.cast())) else {
        return E_INVALIDARG;
    };
    if !known_class(class) && class.to_bytes() != super::CLSID_INPROCFREEMARSHALER_BYTES {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    super::native_class_factory(class.to_bytes(), iid.to_bytes(), 1, out)
}

pub(super) unsafe fn factory_create(
    class: Guid,
    iid: *const Guid,
    outer: Interface,
    out: Output,
) -> HRESULT {
    if !clear(out) {
        return E_POINTER;
    }
    let Some(iid) = read_id(iid) else {
        return E_INVALIDARG;
    };
    create_instance(class, iid, outer, out).unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub(super) unsafe fn create_instance(
    class: Guid,
    iid: Guid,
    outer: Interface,
    out: Output,
) -> Option<HRESULT> {
    if !known_class(class) {
        return None;
    }
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    Some(if class == GLOBAL_TABLE {
        table_qi(table(), &iid, out)
    } else {
        event_create(iid, out)
    })
}

// A permanent identity, with no guest references on the object itself. Each
// registration owns one table-strong marshal packet through its private stream.
// Calls clone the stream so they cannot race on the cursor.
fn table() -> Interface {
    static TABLE: OnceLock<usize> = OnceLock::new();
    static VT: OnceLock<[usize; 6]> = OnceLock::new();
    std::ptr::from_ref(TABLE.get_or_init(|| {
        register_vtable_once(&VT, || {
            [
                table_qi as *const () as usize,
                table_ref as *const () as usize,
                table_ref as *const () as usize,
                register as *const () as usize,
                revoke as *const () as usize,
                get as *const () as usize,
            ]
        }) as usize
    }))
    .cast_mut()
    .cast()
}

unsafe extern "win64" fn table_qi(this: Interface, iid: *const Guid, out: Output) -> HRESULT {
    if !clear(out) {
        return E_POINTER;
    }
    let Some(iid) = read_id(iid) else {
        return E_INVALIDARG;
    };
    if iid != IID_IUnknown && iid != IID_GLOBAL_TABLE {
        return E_NOINTERFACE;
    }
    out.write_unaligned(this);
    S_OK
}

unsafe extern "win64" fn table_ref(_: Interface) -> u32 {
    1
}

struct Registration {
    owner: ApartmentId,
    stream: ComPtr,
}

static REGISTRATIONS: LazyLock<Mutex<HashMap<u32, Arc<Registration>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(in crate::misc) fn uninitialize(owner: ApartmentId) {
    // The COM packet registry retires the corresponding interface references
    // immediately after this. Do not invoke guest code during a locked drain.
    let retired: Vec<_> = REGISTRATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extract_if(|_, entry| entry.owner == owner)
        .collect();
    drop(retired);
}

unsafe extern "win64" fn register(
    _: Interface,
    object: Interface,
    iid: *const Guid,
    cookie: *mut u32,
) -> HRESULT {
    static NEXT: AtomicU32 = AtomicU32::new(0xf100);
    if !writable(cookie) {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    if object.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_id(iid) else {
        return E_INVALIDARG;
    };
    let Some(owner) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    let mut stream = null_mut();
    let hr = super::CreateStreamOnHGlobal(null_mut(), TRUE, &mut stream);
    if hr < 0 {
        return hr;
    }
    let Some(stream) = ComPtr::from_raw(stream) else {
        return E_UNEXPECTED;
    };
    let hr = combase::CoMarshalInterface(stream.as_ptr(), &iid, object, 3, null_mut(), 1);
    if hr < 0 {
        return hr;
    }
    // The stream is a private HGlobalStreamObj still owned solely by this call.
    (*stream.as_ptr().cast::<super::HGlobalStreamObj>())
        .pos
        .store(0, Ordering::Release);
    if !writable(cookie) {
        combase::CoReleaseMarshalData(stream.as_ptr());
        return E_POINTER;
    }
    let mut entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
    // An implicit MTA may be retired by the last explicit MTA user while
    // this thread is marshaling. Serialize publication with the drain.
    if current_apartment_id() != Some(owner) {
        drop(entries);
        combase::CoReleaseMarshalData(stream.as_ptr());
        return CO_E_NOTINITIALIZED;
    }
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        if id != 0 && !entries.contains_key(&id) {
            entries.insert(id, Arc::new(Registration { owner, stream }));
            cookie.write_unaligned(id);
            return S_OK;
        }
    }
}

unsafe fn lookup(cookie: u32) -> Result<(Arc<Registration>, ComPtr), HRESULT> {
    let entry = REGISTRATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cookie)
        .cloned()
        .ok_or(E_INVALIDARG)?;
    let mut stream = null_mut();
    let hr = super::stream_clone(entry.stream.as_ptr().cast(), &mut stream);
    if hr < 0 {
        return Err(hr);
    }
    Ok((entry, ComPtr::from_raw(stream).ok_or(E_UNEXPECTED)?))
}

unsafe extern "win64" fn revoke(_: Interface, cookie: u32) -> HRESULT {
    let (entry, stream) = match lookup(cookie) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    // Do not lose a valid registration if a non-agile object is revoked
    // from the wrong apartment. A previously disconnected packet is stale.
    let hr = combase::CoReleaseMarshalData(stream.as_ptr());
    if hr >= 0 || hr == RPC_E_INVALID_OBJREF {
        let mut entries = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
        if entries
            .get(&cookie)
            .is_some_and(|live| Arc::ptr_eq(&entry, live))
        {
            entries.remove(&cookie);
        }
    }
    hr
}

unsafe extern "win64" fn get(_: Interface, cookie: u32, iid: *const Guid, out: Output) -> HRESULT {
    if !clear(out) {
        return E_POINTER;
    }
    match lookup(cookie) {
        Ok((_entry, stream)) => combase::CoUnmarshalInterface(stream.as_ptr(), iid, out),
        Err(hr) => hr,
    }
}

#[repr(C)]
struct Event {
    sync: *const usize,
    handle_view: *const usize,
    refs: AtomicU32,
    handle: HANDLE,
}

unsafe fn event_create(iid: Guid, out: Output) -> HRESULT {
    static SYNC: OnceLock<[usize; 6]> = OnceLock::new();
    static HANDLE_VIEW: OnceLock<[usize; 4]> = OnceLock::new();
    let handle = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
    if handle.is_null() {
        return event_error();
    }
    let event = Box::into_raw(Box::new(Event {
        sync: register_vtable_once(&SYNC, || {
            [
                event_qi as *const () as usize,
                event_add_ref as *const () as usize,
                event_release as *const () as usize,
                wait as *const () as usize,
                signal as *const () as usize,
                reset as *const () as usize,
            ]
        }),
        handle_view: register_vtable_once(&HANDLE_VIEW, || {
            [
                handle_qi as *const () as usize,
                handle_add_ref as *const () as usize,
                handle_release as *const () as usize,
                get_handle as *const () as usize,
            ]
        }),
        refs: AtomicU32::new(1),
        handle,
    }));
    let hr = event_qi(event, &iid, out);
    event_release(event);
    hr
}

unsafe fn event_error() -> HRESULT {
    let error = GetLastError();
    if error == 0 {
        E_FAIL
    } else {
        (0x8007_0000 | (error & 0xffff)) as i32
    }
}

unsafe extern "win64" fn event_qi(this: *mut Event, iid: *const Guid, out: Output) -> HRESULT {
    if !clear(out) {
        return E_POINTER;
    }
    let Some(iid) = read_id(iid) else {
        return E_INVALIDARG;
    };
    let view = if iid == IID_IUnknown || iid == IID_SYNCHRONIZE {
        this.cast()
    } else if iid == IID_SYNCHRONIZE_HANDLE {
        std::ptr::addr_of_mut!((*this).handle_view).cast()
    } else {
        return E_NOINTERFACE;
    };
    event_add_ref(this);
    out.write_unaligned(view);
    S_OK
}

unsafe extern "win64" fn event_add_ref(this: *mut Event) -> u32 {
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn event_release(this: *mut Event) -> u32 {
    let remaining = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if remaining == 0 {
        threads::CloseHandle((*this).handle);
        drop(Box::from_raw(this));
    }
    remaining
}

unsafe extern "win64" fn wait(this: *mut Event, flags: u32, timeout: u32) -> HRESULT {
    let handle = (*this).handle;
    let mut index = 0;
    combase::CoWaitForMultipleHandles(flags, timeout, 1, &handle, &mut index)
}

unsafe extern "win64" fn signal(this: *mut Event) -> HRESULT {
    if threads::SetEvent((*this).handle) == FALSE {
        event_error()
    } else {
        S_OK
    }
}

unsafe extern "win64" fn reset(this: *mut Event) -> HRESULT {
    if threads::ResetEvent((*this).handle) == FALSE {
        event_error()
    } else {
        S_OK
    }
}

unsafe fn parent(this: Interface) -> *mut Event {
    this.cast::<u8>()
        .sub(std::mem::offset_of!(Event, handle_view))
        .cast()
}

unsafe extern "win64" fn handle_qi(this: Interface, iid: *const Guid, out: Output) -> HRESULT {
    event_qi(parent(this), iid, out)
}
unsafe extern "win64" fn handle_add_ref(this: Interface) -> u32 {
    event_add_ref(parent(this))
}
unsafe extern "win64" fn handle_release(this: Interface) -> u32 {
    event_release(parent(this))
}
unsafe extern "win64" fn get_handle(this: Interface, out: *mut HANDLE) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned((*parent(this)).handle);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, IID_IClassFactory};
    use crate::misc::ole32::{CoCreateInstance, CoInitializeEx, CoUninitialize};

    unsafe fn create(class: Guid, iid: Guid) -> Interface {
        let mut result = null_mut();
        assert_eq!(
            CoCreateInstance(
                class.to_bytes().as_ptr(),
                null_mut(),
                1,
                iid.to_bytes().as_ptr(),
                &mut result
            ),
            S_OK
        );
        assert!(!result.is_null());
        result
    }

    #[test]
    fn manual_reset_event_shares_kernel_handle_and_identity() {
        unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            let event = create(MANUAL_EVENT, IID_SYNCHRONIZE);
            let mut view = null_mut();
            let mut same = null_mut();
            assert_eq!(com_call_qi(event, &IID_SYNCHRONIZE_HANDLE, &mut view), S_OK);
            assert_ne!(view, event);
            assert_eq!(com_call_qi(view, &IID_IUnknown, &mut same), S_OK);
            assert_eq!(same, event);
            assert_eq!(com_call_release(same), 2);
            let mut bytes = [0xa5u8; 10];
            let slot = bytes.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(get_handle(view, slot), S_OK);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            let handle = slot.read_unaligned();
            assert!(!handle.is_null());
            assert_eq!(wait(event.cast(), 0, 0), 0x8001_0115u32 as i32);
            assert_eq!(signal(event.cast()), S_OK);
            assert_eq!(wait(event.cast(), 0, 0), S_OK);
            assert_eq!(wait(event.cast(), 0, 0), S_OK);
            assert_eq!(reset(event.cast()), S_OK);
            assert_eq!(wait(event.cast(), 0, 0), 0x8001_0115u32 as i32);
            assert_eq!(threads::SetEvent(handle), TRUE);
            assert_eq!(wait(event.cast(), 0, 0), S_OK);
            assert_eq!(com_call_release(view), 1);
            assert_eq!(com_call_release(event), 0);
            CoUninitialize();
        }
    }

    #[test]
    fn table_owns_repeatable_packet_and_retires_with_owner() {
        unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            let t = create(GLOBAL_TABLE, IID_GLOBAL_TABLE);
            let same = create(GLOBAL_TABLE, IID_IUnknown);
            assert_eq!(same, t);
            assert_eq!(com_call_release(same), 1);
            let event = create(MANUAL_EVENT, IID_SYNCHRONIZE);
            let mut id = 0;
            assert_eq!(register(t, event, &IID_SYNCHRONIZE, &mut id), S_OK);
            assert_ne!(id, 0);
            assert_eq!(com_call_release(event), 1);
            let mut result = std::ptr::dangling_mut::<c_void>();
            assert_eq!(get(t, id, &IID_IClassFactory, &mut result), E_NOINTERFACE);
            assert!(result.is_null());
            for _ in 0..2 {
                assert_eq!(get(t, id, &IID_IUnknown, &mut result), S_OK);
                assert_eq!(result, event);
                assert_eq!(com_call_release(result), 1);
            }
            assert_eq!(revoke(t, id), S_OK);
            assert_eq!(revoke(t, id), E_INVALIDARG);
            assert_eq!(get(t, id, &IID_IUnknown, &mut result), E_INVALIDARG);
            assert!(result.is_null());
            let other = create(MANUAL_EVENT, IID_IUnknown);
            assert_eq!(register(t, other, &IID_IUnknown, &mut id), S_OK);
            assert_eq!(com_call_release(other), 1);
            CoUninitialize();
            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            assert_eq!(get(t, id, &IID_IUnknown, &mut result), E_INVALIDARG);
            assert_eq!(com_call_release(t), 1);
            CoUninitialize();
        }
    }

    #[test]
    fn ole_server_restricts_class_and_factory_requests() {
        unsafe {
            let cls = MANUAL_EVENT.to_bytes();
            let iid = IID_IClassFactory.to_bytes();
            let mut out = std::ptr::dangling_mut::<c_void>();
            assert_eq!(
                Ole32DllGetClassObject(Guid::ZERO.to_bytes().as_ptr(), iid.as_ptr(), &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
            assert_eq!(
                Ole32DllGetClassObject(cls.as_ptr(), IID_SYNCHRONIZE.to_bytes().as_ptr(), &mut out),
                E_NOINTERFACE
            );
            assert_eq!(
                Ole32DllGetClassObject(cls.as_ptr(), iid.as_ptr(), &mut out),
                S_OK
            );
            let mut obj = null_mut();
            assert_eq!(
                factory_create(MANUAL_EVENT, &IID_SYNCHRONIZE, out, &mut obj),
                CLASS_E_NOAGGREGATION
            );
            assert!(obj.is_null());
            assert_eq!(com_call_release(out), 0);
        }
    }
}
