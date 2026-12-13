// InMemoryPropertyStore IPropertyBag. ABI from Wine 12.0-rc2
// include/oaidl.idl and include/objidl.idl, Copyright 2002 Ove Kaaven.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_call_slot, ComPtr, IID_IDispatch};
use crate::misc::ole32::{CreateStreamOnHGlobal, OleLoadFromStream, OleSaveToStream};
use crate::misc::oleaut32::{VariantChangeType, VariantClear, VariantCopy, VariantCopyInd};

pub(in crate::misc::propsys) const IID: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
const VT_DISPATCH: u16 = 9;
const VT_UNKNOWN: u16 = 13;
const VT_BLOB_OBJECT: u16 = 70;

unsafe fn object(this: *mut c_void) -> *mut MemoryPropertyStoreObj {
    let offset = std::mem::offset_of!(MemoryPropertyStoreObj, vtbl_bag);
    this.cast::<u8>().sub(offset).cast()
}

unsafe fn named(this: *mut c_void) -> *mut c_void {
    std::ptr::addr_of_mut!((*object(this)).vtbl_named).cast()
}

unsafe extern "win64" fn qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    propstore_qi(object(this), riid, out)
}
unsafe extern "win64" fn add_ref(this: *mut c_void) -> u32 {
    propstore_add_ref(object(this))
}
unsafe extern "win64" fn release(this: *mut c_void) -> u32 {
    propstore_release(object(this))
}

unsafe fn memory_stream() -> Result<ComPtr, HRESULT> {
    let mut raw = null_mut();
    let hr = CreateStreamOnHGlobal(null_mut(), TRUE, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(raw).ok_or(E_FAIL)
}

unsafe fn rewind(stream: &ComPtr) -> Result<(), HRESULT> {
    let hr = com_call_slot(stream.as_ptr(), 5, 0, 0, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

// VT_BLOB_OBJECT is the OLE object stream (CLSID and initialization data)
// in a counted blob. No interface pointer is stored in serialized data.
unsafe fn save_object(raw: *mut c_void) -> Result<OwnedPropVariant, HRESULT> {
    let source = ComPtr::retain(raw).ok_or(E_POINTER)?;
    let persist = source.query_interface(&crate::misc::olepro32::IID_IPersistStream)?;
    let stream = memory_stream()?;
    let hr = OleSaveToStream(persist.as_ptr(), stream.as_ptr());
    if hr < 0 {
        return Err(hr);
    }
    let mut n = 0u64;
    let hr = com_call_slot(stream.as_ptr(), 5, 0, 1, (&raw mut n) as u64);
    if hr < 0 {
        return Err(hr);
    }
    let n = u32::try_from(n).map_err(|_| HRESULT_ARITHMETIC_OVERFLOW)?;
    if n < 16 {
        return Err(INVALID_DATA);
    }
    rewind(&stream)?;
    let data = CoTaskMemAlloc(n as usize).cast::<u8>();
    if data.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let mut blob = OwnedPropVariant { raw: [0; 24] };
    let p = blob.raw.as_mut_ptr();
    pv_set_vt(p, VT_BLOB_OBJECT);
    p.add(8).cast::<u32>().write_unaligned(n);
    p.add(16).cast::<*mut u8>().write_unaligned(data);
    std::ptr::write_bytes(data, 0, n as usize);
    stream::read_exact(
        stream.as_ptr(),
        std::slice::from_raw_parts_mut(data, n as usize),
    )?;
    Ok(blob)
}

unsafe fn load_object(blob: *const u8, requested: u16, variant: *mut u8) -> Result<(), HRESULT> {
    let (vt, iid) = match requested {
        VT_EMPTY | VT_UNKNOWN => (VT_UNKNOWN, IID_IUnknown),
        VT_DISPATCH => (VT_DISPATCH, IID_IDispatch),
        _ => return Err(DISP_E_TYPEMISMATCH),
    };
    let n = blob.add(8).cast::<u32>().read_unaligned();
    let p = blob.add(16).cast::<*const u8>().read_unaligned();
    if n < 16 || p.is_null() {
        return Err(INVALID_DATA);
    }
    let stream = memory_stream()?;
    stream::write_exact(stream.as_ptr(), std::slice::from_raw_parts(p, n as usize))?;
    rewind(&stream)?;
    let mut result = null_mut();
    let hr = OleLoadFromStream(stream.as_ptr(), iid.to_bytes().as_ptr(), &mut result);
    if hr < 0 {
        return Err(hr);
    }
    if result.is_null() {
        return Err(E_FAIL);
    }
    pv_set_vt(variant, vt);
    variant.add(8).cast::<*mut c_void>().write_unaligned(result);
    Ok(())
}

unsafe fn read_value(this: *mut c_void, name: LPCWSTR, variant: *mut u8) -> HRESULT {
    let requested = pv_vt(variant);
    if requested & (VT_BYREF | VT_VECTOR | VT_RESERVED) != 0 {
        return DISP_E_BADVARTYPE;
    }
    let mut property = OwnedPropVariant { raw: [0; 24] };
    let hr = named_get_value(named(this), name, property.raw.as_mut_ptr());
    if hr < 0 {
        return hr;
    }
    let p = property.raw.as_ptr();
    let mut temp = [0u8; 24];
    let v = temp.as_mut_ptr();
    let hr = match pv_vt(p) {
        VT_EMPTY => return E_INVALIDARG,
        VT_BLOB_OBJECT => match load_object(p, requested, v) {
            Ok(()) => S_OK,
            Err(hr) => return hr,
        },
        _ => PropVariantToVariant(p, v),
    };
    if hr < 0 {
        return hr;
    }
    let hr = if requested == VT_EMPTY || requested == pv_vt(v) {
        VariantCopy(variant, v)
    } else {
        VariantChangeType(variant, v, 0, requested)
    };
    let _ = VariantClear(v);
    hr
}

unsafe extern "win64" fn read(
    this: *mut c_void,
    name: LPCWSTR,
    variant: *mut u8,
    errors: *mut c_void,
) -> HRESULT {
    if name.is_null() || variant.is_null() {
        return E_POINTER;
    }
    let hr = read_value(this, name, variant);
    if hr < 0 && !errors.is_null() {
        // Win64 EXCEPINFO is 64 bytes. wCode remains zero when scode is used.
        let mut ex = [0u64; 8];
        ex[7] = hr as u32 as u64;
        let _ = com_call_slot(errors, 3, name as u64, ex.as_mut_ptr() as u64, 0);
    }
    hr
}

unsafe extern "win64" fn write(this: *mut c_void, name: LPCWSTR, value: *const u8) -> HRESULT {
    if name.is_null() || value.is_null() {
        return E_POINTER;
    }
    if (*object(this))
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .readonly
    {
        return STG_E_ACCESSDENIED;
    }
    // A BYREF VARIANT is caller-owned and must not outlive Write.
    let mut temp = [0u8; 24];
    let v = temp.as_mut_ptr();
    let hr = VariantCopyInd(v, value);
    if hr < 0 {
        return hr;
    }
    let hr = match pv_vt(v) {
        VT_UNKNOWN | VT_DISPATCH => {
            match save_object(v.add(8).cast::<*mut c_void>().read_unaligned()) {
                Ok(blob) => named_set_value(named(this), name, blob.raw.as_ptr()),
                Err(hr) => hr,
            }
        }
        _ => named_set_value(named(this), name, v),
    };
    let _ = VariantClear(v);
    hr
}

pub(in crate::misc::propsys) fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            qi as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn create(iid: Guid) -> ComPtr {
        let mut p = null_mut();
        assert_eq!(create_memory_property_store(&iid, &mut p), S_OK);
        ComPtr::from_raw(p).unwrap()
    }

    #[repr(C)]
    struct Log {
        vtable: *const usize,
        last: HRESULT,
    }

    unsafe extern "win64" fn add_error(this: *mut Log, name: LPCWSTR, ex: *const u8) -> HRESULT {
        if strings::from_wide(name) != "missing" {
            return E_INVALIDARG;
        }
        (*this).last = ex.add(56).cast::<HRESULT>().read_unaligned();
        S_OK
    }

    #[test]
    fn named_fields_are_shared_with_automation_and_converted_to_requested_type() {
        unsafe {
            let bag = create(IID);
            let named = bag.query_interface(&IID_INamedPropertyStore).unwrap();
            let name = strings::to_wide_z("Count");
            let mut integer = 431i32;
            let byref = [(VT_BYREF | VT_I4) as u64, (&raw mut integer) as u64, 0];
            assert_eq!(
                com_call_slot(
                    bag.as_ptr(),
                    4,
                    name.as_ptr() as u64,
                    byref.as_ptr() as u64,
                    0
                ),
                S_OK
            );
            integer = 99;
            assert_eq!(integer, 99);
            let mut bytes = [0u8; 25];
            let v = bytes.as_mut_ptr().add(1);
            assert_eq!(
                com_call_slot(named.as_ptr(), 3, name.as_ptr() as u64, v as u64, 0),
                S_OK
            );
            assert_eq!(pv_vt(v), VT_I4);
            assert_eq!(v.add(8).cast::<i32>().read_unaligned(), 431);
            pv_init(v);
            pv_set_vt(v, VT_BSTR);
            assert_eq!(
                com_call_slot(bag.as_ptr(), 3, name.as_ptr() as u64, v as u64, 0),
                S_OK
            );
            assert_eq!(pv_vt(v), VT_BSTR);
            assert_eq!(
                strings::from_wide(v.add(8).cast::<LPCWSTR>().read_unaligned()),
                "431"
            );
            assert_eq!(VariantClear(v), S_OK);
            static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
            let vtable =
                register_vtable_once(&TABLE, || [0, 0, 0, add_error as *const () as usize]);
            let mut log = Log { vtable, last: S_OK };
            let missing = strings::to_wide_z("missing");
            assert_eq!(
                com_call_slot(
                    bag.as_ptr(),
                    3,
                    missing.as_ptr() as u64,
                    v as u64,
                    (&raw mut log) as u64
                ),
                E_INVALIDARG
            );
            assert_eq!(log.last, E_INVALIDARG);
            let flags = bag.query_interface(&IID_PERSIST).unwrap();
            assert_eq!(com_call_slot(flags.as_ptr(), 3, 1, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(
                    bag.as_ptr(),
                    4,
                    name.as_ptr() as u64,
                    byref.as_ptr() as u64,
                    0
                ),
                STG_E_ACCESSDENIED
            );
        }
    }

    #[test]
    fn object_fields_are_persisted_and_recreated_instead_of_borrowing_interfaces() {
        unsafe {
            assert!(crate::misc::ole32::CoInitialize(null_mut()) >= 0);
            let bag = create(IID);
            let nested = create(IID_IPropertyStore);
            let key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 3,
            };
            let mut n = [VT_UI4 as u64, 22u64, 0];
            let set = |value: &[u64; 3]| {
                com_call_slot(
                    nested.as_ptr(),
                    6,
                    (&raw const key) as u64,
                    value.as_ptr() as u64,
                    0,
                )
            };
            assert_eq!(set(&n), S_OK);
            let name = strings::to_wide_z("Object");
            let v = [VT_UNKNOWN as u64, nested.as_usize() as u64, 0];
            assert_eq!(
                com_call_slot(bag.as_ptr(), 4, name.as_ptr() as u64, v.as_ptr() as u64, 0),
                S_OK
            );
            n[1] = 47;
            assert_eq!(set(&n), S_OK);
            let mut result = [VT_UNKNOWN as u64, 0, 0];
            assert_eq!(
                com_call_slot(
                    bag.as_ptr(),
                    3,
                    name.as_ptr() as u64,
                    result.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(result[0] as u16, VT_UNKNOWN);
            assert_ne!(result[1], nested.as_usize() as u64);
            let unknown = ComPtr::from_raw(result[1] as *mut c_void).unwrap();
            let restored = unknown.query_interface(&IID_IPropertyStore).unwrap();
            assert_eq!(
                com_call_slot(
                    restored.as_ptr(),
                    5,
                    (&raw const key) as u64,
                    n.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(n[1], 22);
            drop((restored, unknown, nested, bag));
            crate::misc::ole32::CoUninitialize();
        }
    }
}
