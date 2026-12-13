// Property handlers. Windows propsys.h and shobjidl_core.h contracts,
// Wine 12.0-rc2 include/propsys.idl (Copyright 2009 Maarten Lankhorst)
// and include/shobjidl.idl. Registration is guest HKLM only.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_call_slot, com_call_slot_raw, ComPtr, IID_IShellItem, IID_IShellItem2};
use std::ptr::{null, null_mut};

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const HANDLER_ROOT: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\PropertySystem\PropertyHandlers";
const IID_CREATE: Guid = guid("75121952-e0d0-43e5-9380-1d80483acf72");
const IID_INIT_STREAM: Guid = guid("b824b49d-22ac-4161-ac8a-9916e8fa3f7f");
const IID_INIT_FILE: Guid = guid("b7d14566-0509-4cce-a71f-0a554233bd9b");
const IID_INIT_ITEM: Guid = guid("7f73be3f-fb79-493c-a6c7-7ee14e245841");
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;
const CO_E_CLASSSTRING: HRESULT = 0x8004_01f3u32 as i32;
pub(crate) const NO_PROPERTY_HANDLER: HRESULT = 0x8007_0002u32 as i32;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

pub(crate) unsafe fn property_handler_registration(path: &str) -> Result<Guid, HRESULT> {
    let bytes = path.as_bytes();
    let absolute = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    if !absolute && !path.starts_with(r"\\") && !path.starts_with("//") {
        return Err(E_INVALIDARG);
    }
    let leaf = path.rsplit(['\\', '/']).next().ok_or(E_INVALIDARG)?;
    let Some(dot) = leaf.rfind('.') else {
        return Err(NO_PROPERTY_HANDLER);
    };
    if dot + 1 == leaf.len() || leaf[dot..].contains([':', '\0']) {
        return Err(NO_PROPERTY_HANDLER);
    }
    let key = strings::to_wide_z(&format!(r"{}\{}", HANDLER_ROOT, &leaf[dot..]));
    let mut buf = [0u16; GUIDSTRING_MAX];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let error = crate::advapi32::RegGetValueW(
        HKLM,
        key.as_ptr(),
        null(),
        2,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut size,
    );
    if error != 0 {
        return Err((0x8007_0000u32 | (error & 0xffff)) as HRESULT);
    }
    if size != (GUIDSTRING_MAX * 2) as u32 || buf[GUID_STR_LEN] != 0 {
        return Err(CO_E_CLASSSTRING);
    }
    parse_braced_guid_u16(&buf).ok_or(CO_E_CLASSSTRING)
}

pub unsafe extern "win64" fn PSLookupPropertyHandlerCLSID(path: LPCWSTR, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.cast::<Guid>().write_unaligned(Guid::default());
    if path.is_null() {
        return E_POINTER;
    }
    match property_handler_registration(&strings::from_wide(path)) {
        Ok(clsid) => {
            out.cast::<Guid>().write_unaligned(clsid);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn query(item: *mut c_void, riid: &Guid) -> Result<ComPtr, HRESULT> {
    let mut out = null_mut::<c_void>();
    let hr = com_call_qi(item, riid, &mut out);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(out).ok_or(E_NOINTERFACE)
}

unsafe fn activate(clsid: Guid, creator: *mut c_void) -> Result<ComPtr, HRESULT> {
    let mut ptr = null_mut::<c_void>();
    let hr = if creator.is_null() {
        // In-process activation via the runtime's own COM registry.
        crate::misc::ole32::CoCreateInstance(
            clsid.to_bytes().as_ptr(),
            null_mut(),
            1,
            IID_IUnknown.to_bytes().as_ptr(),
            &mut ptr,
        )
    } else {
        let factory = query(creator, &IID_CREATE)?;
        com_call_slot_raw(
            factory.as_ptr(),
            3,
            &[
                (&raw const clsid) as u64,
                0,
                &IID_IUnknown as *const Guid as u64,
                (&raw mut ptr) as u64,
            ],
        )
        .map_or(E_NOTIMPL, |r| r as HRESULT)
    };
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(ptr).ok_or(E_FAIL)
}

// Prefer stream initialization. The stream is opened on an existing guest
// file, with the same requested access as the handler, never created here.
// Only legacy handlers lacking this interface get item/file initialization.
unsafe fn initialize(handler: &ComPtr, item: *mut c_void, name: LPCWSTR, mode: u32) -> HRESULT {
    match handler.query_interface(&IID_INIT_STREAM) {
        Ok(init) => {
            let mut stream = null_mut::<c_void>();
            let share = if mode == 2 { 0x20 } else { 0x40 };
            let hr = crate::misc::shcore::SHCreateStreamOnFileW(name, mode | share, &mut stream);
            if hr < 0 {
                return hr;
            }
            let Some(stream) = ComPtr::from_raw(stream) else {
                return E_FAIL;
            };
            return com_call_slot(init.as_ptr(), 3, stream.as_ptr() as u64, mode as u64, 0);
        }
        Err(E_NOINTERFACE) => {}
        Err(hr) => return hr,
    }
    match handler.query_interface(&IID_INIT_ITEM) {
        Ok(init) => return com_call_slot(init.as_ptr(), 3, item as u64, mode as u64, 0),
        Err(E_NOINTERFACE) => {}
        Err(hr) => return hr,
    }
    match handler.query_interface(&IID_INIT_FILE) {
        Ok(init) => com_call_slot(init.as_ptr(), 3, name as u64, mode as u64, 0),
        Err(hr) => hr,
    }
}

pub(crate) unsafe fn open_registered_property_handler(
    item: *mut c_void,
    name: &str,
    clsid: Guid,
    writable: bool,
    creator: *mut c_void,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if item.is_null() || riid.is_null() || out.is_null() {
        return E_POINTER;
    }
    if crate::misc::combase::current_apartment_id().is_none() {
        return CO_E_NOTINITIALIZED;
    }
    let handler = match activate(clsid, creator) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    let path = strings::to_wide_z(name);
    let hr = initialize(&handler, item, path.as_ptr(), if writable { 2 } else { 0 });
    if hr < 0 {
        return hr;
    }
    com_call_qi(handler.as_ptr(), riid.cast(), out)
}

unsafe fn get_handler(
    item: *mut c_void,
    writable: BOOL,
    creator: *mut c_void,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if item.is_null() || riid.is_null() || out.is_null() {
        return E_POINTER;
    }
    if crate::misc::combase::current_apartment_id().is_none() {
        return CO_E_NOTINITIALIZED;
    }
    // IShellItem2 may represent a virtual namespace with no file path.
    // Delegate the exact handler-only request through the guest bridge.
    match query(item, &IID_IShellItem2) {
        Ok(item2) => {
            let flags = if writable != FALSE { 3u64 } else { 1u64 };
            let hr = if creator.is_null() {
                com_call_slot(item2.as_ptr(), 8, flags, riid as u64, out as u64)
            } else {
                com_call_slot_raw(
                    item2.as_ptr(),
                    9,
                    &[flags, creator as u64, riid as u64, out as u64],
                )
                .map_or(E_NOTIMPL, |v| v as HRESULT)
            };
            return if hr >= 0 && out.read_unaligned().is_null() {
                E_FAIL
            } else {
                hr
            };
        }
        Err(E_NOINTERFACE) => {}
        Err(hr) => return hr,
    }
    let shell = match query(item, &IID_IShellItem) {
        Ok(shell) => shell,
        Err(hr) => return hr,
    };
    let mut path = null_mut::<u16>();
    let hr = com_call_slot(
        shell.as_ptr(),
        5,
        SIGDN_FILESYSPATH as u64,
        (&raw mut path) as u64,
        0,
    );
    if hr < 0 {
        return hr;
    }
    if path.is_null() {
        return E_FAIL;
    }
    let name = strings::from_wide(path);
    CoTaskMemFree(path.cast());
    let clsid = match property_handler_registration(&name) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    open_registered_property_handler(
        shell.as_ptr(),
        &name,
        clsid,
        writable != FALSE,
        creator,
        riid,
        out,
    )
}

pub unsafe extern "win64" fn PSGetItemPropertyHandler(
    item: *mut c_void,
    writable: BOOL,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    get_handler(item, writable, null_mut(), riid, out)
}

pub unsafe extern "win64" fn PSGetItemPropertyHandlerWithCreateObject(
    item: *mut c_void,
    writable: BOOL,
    creator: *mut c_void,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    get_handler(item, writable, creator, riid, out)
}
