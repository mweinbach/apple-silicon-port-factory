//! IEnumString views over a live registry handle, with independent cursor
//! state for each clone. COM method layout from the SDK objidl.h.

use super::{
    accessible, com, guid, null_mut, reg, win32, Arc, ComObj, Guid, Key, Object, OnceLock,
};
use crate::misc::{ole32::CoTaskMemFree, shcore::SHStrDupW};
use crate::types::*;
use std::sync::Mutex;

const ENUM_STRING: Guid = guid("00000101-0000-0000-c000-000000000046");

struct Names {
    key: Arc<Key>,
    values: bool,
    at: Mutex<u32>,
}

type Enum = *mut ComObj<Names>;

unsafe extern "win64" fn query(this: Enum, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    com::qi_helper(this, iid, out, &[ENUM_STRING])
}

impl Names {
    // Advance under the cursor lock. Never keep it across COM allocation.
    unsafe fn take(&self, buffer: &mut [u16]) -> HRESULT {
        let mut at = self.at.lock().unwrap();
        let mut len = buffer.len() as u32;
        let status = if self.values {
            reg::RegEnumValueW(
                self.key.raw(),
                *at,
                buffer.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        } else {
            reg::RegEnumKeyExW(
                self.key.raw(),
                *at,
                buffer.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        match status {
            0 => {
                *at = at.saturating_add(1);
                S_OK
            }
            259 => S_FALSE, // ERROR_NO_MORE_ITEMS
            error => win32(error),
        }
    }
}

unsafe extern "win64" fn next(
    this: Enum,
    count: u32,
    names: *mut LPWSTR,
    fetched: *mut u32,
) -> HRESULT {
    if !fetched.is_null() {
        if !accessible(fetched, 1, true) {
            return E_POINTER;
        }
        fetched.write_unaligned(0);
    }
    if (fetched.is_null() && count > 1) || names.is_null() {
        return E_INVALIDARG;
    }
    if count > 0 && !accessible(names, count as usize, true) {
        return E_POINTER;
    }
    let mut buffer = vec![0u16; 16384];
    let mut n = 0;
    let mut hr = S_OK;
    while n < count {
        hr = ComObj::inner(this).take(&mut buffer);
        if hr != S_OK {
            break;
        }
        hr = SHStrDupW(buffer.as_ptr(), names.add(n as usize));
        if hr < 0 {
            break;
        }
        n += 1;
    }
    if hr < 0 {
        for i in 0..n {
            let slot = names.add(i as usize);
            CoTaskMemFree(slot.read_unaligned().cast());
            slot.write_unaligned(null_mut());
        }
    } else if !fetched.is_null() {
        fetched.write_unaligned(n);
    }
    hr
}

unsafe extern "win64" fn skip(this: Enum, count: u32) -> HRESULT {
    let mut buffer = vec![0u16; 16384];
    for _ in 0..count {
        let hr = ComObj::inner(this).take(&mut buffer);
        if hr != S_OK {
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn reset(this: Enum) -> HRESULT {
    *ComObj::inner(this).at.lock().unwrap() = 0;
    S_OK
}

unsafe extern "win64" fn clone_enum(this: Enum, out: *mut LPVOID) -> HRESULT {
    let state = ComObj::inner(this);
    let cursor = *state.at.lock().unwrap();
    make(state.key.clone(), state.values, cursor, out)
}

unsafe fn make(key: Arc<Key>, values: bool, at: u32, out: *mut LPVOID) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let table = com::register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com::com_add_ref::<Names> as *const () as usize,
            com::com_release::<Names> as *const () as usize,
            next as *const () as usize,
            skip as *const () as usize,
            reset as *const () as usize,
            clone_enum as *const () as usize,
        ]
    });
    let obj = ComObj::new(
        table,
        Names {
            key,
            values,
            at: Mutex::new(at),
        },
    );
    out.write_unaligned(obj.cast());
    S_OK
}

pub(super) unsafe extern "win64" fn values(this: Object, out: *mut LPVOID) -> HRESULT {
    make(ComObj::inner(this).key.clone(), true, 0, out)
}

pub(super) unsafe extern "win64" fn sources(this: Object, out: *mut LPVOID) -> HRESULT {
    make(ComObj::inner(this).key.clone(), false, 0, out)
}
