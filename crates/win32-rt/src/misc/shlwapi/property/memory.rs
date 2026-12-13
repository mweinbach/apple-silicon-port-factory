//! Volatile IPropertyBag. Behavior based on ReactOS
//! dll/win32/shlwapi/propbag.cpp and modules/rostests/apitests/shlwapi/
//! SHPropertyBag.cpp, Copyright 2023 Katayama Hirofumi MZ.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{units, Variant, VT_EMPTY};
use crate::com::{self, guid, ComObj, Guid, IID_IUnknown};
use crate::misc::oleaut32 as ole;
use crate::misc::shell32::accessible;
use crate::types::*;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};

const IID_BAG: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
const ACCESS_DENIED: HRESULT = 0x8007_0005u32 as i32;

struct Bag {
    mode: u32,
    values: Mutex<HashMap<String, Arc<Variant>>>,
}

type Object = *mut ComObj<Bag>;

unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    if !accessible(iid, 1, false) || !accessible(out, 1, true) {
        return E_POINTER;
    }
    com::qi_helper(this, iid, out, &[IID_BAG])
}

unsafe fn key(name: LPCWSTR) -> Result<String, HRESULT> {
    let raw = units(name)?;
    String::from_utf16(&raw)
        .map(|s| s.to_lowercase())
        .map_err(|_| E_INVALIDARG)
}

unsafe extern "win64" fn read(
    this: Object,
    name: LPCWSTR,
    dst: *mut u8,
    _errors: LPVOID,
) -> HRESULT {
    if !accessible(dst, 24, true) {
        return E_INVALIDARG;
    }
    let vt = dst.cast::<u16>().read_unaligned();
    ole::VariantInit(dst);
    let bag = ComObj::inner(this);
    if bag.mode == 1 {
        return ACCESS_DENIED;
    }
    let key = match key(name) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    let source = bag
        .values
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned();
    let Some(source) = source else {
        return E_FAIL;
    };
    // VariantCopy can call AddRef, including guest AddRef. Never hold
    // the bag mutex across that call or the final Release of a value.
    let mut output = Variant::default();
    let hr = source.assign(&mut output, vt);
    if hr >= 0 {
        output.into_raw(dst);
    }
    hr
}

unsafe extern "win64" fn write(this: Object, name: LPCWSTR, src: *const u8) -> HRESULT {
    let bag = ComObj::inner(this);
    if bag.mode == 0 {
        return ACCESS_DENIED;
    }
    if !accessible(src, 24, false) {
        return E_INVALIDARG;
    }
    let key = match key(name) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    let value = if src.cast::<u16>().read_unaligned() == VT_EMPTY {
        None
    } else {
        let mut owned = Variant::default();
        let hr = ole::VariantCopyInd(owned.0.as_mut_ptr().cast(), src);
        if hr < 0 {
            return hr;
        }
        Some(Arc::new(owned))
    };
    let replaced = {
        let mut values = bag.values.lock().unwrap_or_else(|e| e.into_inner());
        match value {
            Some(new) => {
                if values.try_reserve(1).is_err() {
                    drop(values);
                    return E_OUTOFMEMORY;
                }
                values.insert(key, new)
            }
            None => values.remove(&key),
        }
    };
    drop(replaced);
    S_OK
}

pub(in crate::misc::shlwapi) unsafe extern "win64" fn SHCreatePropertyBagOnMemory(
    mode: u32,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    let iid = iid.read_unaligned();
    if iid != IID_BAG && iid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let table = com::register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com::com_add_ref::<Bag> as *const () as usize,
            com::com_release::<Bag> as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
        ]
    });
    // Windows Vista and later ignore STGM_* for a memory-only bag.
    let modern = crate::kernel32::sysinfo::GetVersion() & 255 >= 6;
    let mode = if modern { 2 } else { mode & 3 };
    out.write_unaligned(
        ComObj::new(
            table,
            Bag {
                mode,
                values: Mutex::new(HashMap::new()),
            },
        )
        .cast(),
    );
    S_OK
}
