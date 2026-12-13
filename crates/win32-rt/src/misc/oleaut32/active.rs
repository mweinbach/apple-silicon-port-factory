//! Active objects use the shared OLE running object table. Adapted from
//! Wine 12.0-rc2 dlls/oleaut32/oleaut.c, copyright 1999 and 2000 Marcus
//! Meissner. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{com_call_slot_raw, ComPtr, Guid};
use crate::kernel32::memory::inaccessible;
use crate::misc::ole32::{CreateItemMoniker, GetRunningObjectTable};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;

unsafe fn table() -> Result<ComPtr, HRESULT> {
    let mut ptr = null_mut();
    let hr = GetRunningObjectTable(0, &mut ptr);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(ptr).ok_or(E_FAIL)
}

unsafe fn item(clsid: *const Guid) -> Result<ComPtr, HRESULT> {
    if clsid.is_null() || inaccessible(clsid as usize, 16, false).is_some() {
        return Err(E_INVALIDARG);
    }
    let class = crate::misc::guid_string(clsid.cast());
    let text = crate::strings::to_wide_z(&class);
    let mut ptr = null_mut();
    let hr = CreateItemMoniker([33u16, 0].as_ptr(), text.as_ptr(), &mut ptr);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(ptr).ok_or(E_FAIL)
}

pub unsafe extern "win64" fn RegisterActiveObject(
    object: *mut c_void,
    clsid: *const Guid,
    flags: u32,
    cookie: *mut u32,
) -> HRESULT {
    let item = match item(clsid) {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };
    let table = match table() {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };
    const ACTIVEOBJECT_WEAK: u32 = 1;
    let keep_alive = u64::from(flags != ACTIVEOBJECT_WEAK);
    com_call_slot_raw(
        table.as_ptr(),
        3,
        &[
            keep_alive,
            object as u64,
            item.as_ptr() as u64,
            cookie as u64,
        ],
    )
    .map_or(E_FAIL, |r| r as i32)
}

pub unsafe extern "win64" fn RevokeActiveObject(cookie: u32, _reserved: *mut c_void) -> HRESULT {
    let table = match table() {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };
    match com_call_slot_raw(table.as_ptr(), 4, &[cookie as u64]).map_or(E_FAIL, |r| r as i32) {
        hr if hr < 0 => hr,
        _ => S_OK,
    }
}

pub unsafe extern "win64" fn GetActiveObject(
    clsid: *const Guid,
    _reserved: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let item = match item(clsid) {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };
    let table = match table() {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };
    com_call_slot_raw(table.as_ptr(), 6, &[item.as_ptr() as u64, out as u64])
        .map_or(E_FAIL, |r| r as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, guid};
    use crate::misc::ole32::{CoInitialize, CoUninitialize, CreateStreamOnHGlobal};

    const CLASS: Guid = guid("5fa10d00-c110-4a4b-8866-fae4259b60bc");
    const UNAVAILABLE: HRESULT = 0x8004_01e3u32 as i32;

    #[test]
    fn active_object_references_and_duplicate_cookies_share_the_rot() {
        unsafe {
            assert!(CoInitialize(null_mut()) >= 0);
            let mut objects = [null_mut(); 2];
            let mut bytes = [0xa5u8; 10];
            let cookies = bytes.as_mut_ptr().add(1).cast::<u32>();
            for (index, object) in objects.iter_mut().enumerate() {
                assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, object), S_OK);
                assert_eq!(
                    RegisterActiveObject(*object, &CLASS, 0, cookies.add(index)),
                    if index == 0 { S_OK } else { 0x401e7 }
                );
                assert_eq!(com_call_release(*object), 1);
            }
            assert_ne!(cookies.read_unaligned(), cookies.add(1).read_unaligned());
            for (index, object) in objects.iter().enumerate() {
                let mut result = null_mut();
                assert_eq!(GetActiveObject(&CLASS, null_mut(), &mut result), S_OK);
                assert_eq!(*object, result);
                let id = cookies.add(index).read_unaligned();
                assert_eq!(RevokeActiveObject(id, null_mut()), S_OK);
                assert_eq!(RevokeActiveObject(id, null_mut()), E_INVALIDARG);
                assert_eq!(com_call_release(result), 0);
            }
            let mut result = 1usize as *mut c_void;
            assert_eq!(
                GetActiveObject(&CLASS, null_mut(), &mut result),
                UNAVAILABLE
            );
            assert!(result.is_null());
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            CoUninitialize();
        }
    }

    #[test]
    fn active_object_registration_retired_by_explicit_termination() {
        unsafe {
            let mut stream = null_mut();
            assert_eq!(CoInitialize(null_mut()), S_OK);
            assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut stream), S_OK);
            let mut cookie = 0u32;
            assert_eq!(RegisterActiveObject(stream, &CLASS, 0, &mut cookie), S_OK);
            CoUninitialize();
            assert_eq!(com_call_release(stream), 0);
            assert_eq!(CoInitialize(null_mut()), S_OK);
            let mut result = null_mut();
            assert_eq!(
                GetActiveObject(&CLASS, null_mut(), &mut result),
                UNAVAILABLE
            );
            assert_eq!(RevokeActiveObject(cookie, null_mut()), E_INVALIDARG);
            CoUninitialize();
            for (slot, name, ptr) in [
                (
                    33,
                    "RegisterActiveObject",
                    RegisterActiveObject as *const (),
                ),
                (34, "RevokeActiveObject", RevokeActiveObject as *const ()),
                (35, "GetActiveObject", GetActiveObject as *const ()),
            ] {
                assert_eq!(crate::lookup("oleaut32.dll", name), Some(ptr));
                assert_eq!(crate::lookup_ordinal("oleaut32.dll", slot), Some(ptr));
            }
        }
    }
}
