// IEnumSTATPROPSETSTG / IEnumSTATPROPSTG, Wine 12.0-rc2 include/propidl.idl.
// Copyright 2002 Ove Kaaven, 2004 Francois Gouget, 2005 Juan Lang.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const IID_ENUM_PROPERTIES: Guid = guid("00000139-0000-0000-c000-000000000046");
const IID_ENUM_SETS: Guid = guid("0000013b-0000-0000-c000-000000000046");

pub(super) enum Entries {
    Sets(Vec<[u8; 64]>),
    Properties(Vec<(u32, u16, Option<String>)>),
}

struct Enumerator {
    entries: Arc<Entries>,
    cursor: Mutex<usize>,
}

type EnumPtr = *mut ComObj<Enumerator>;

impl Entries {
    fn len(&self) -> usize {
        match self {
            Self::Sets(v) => v.len(),
            Self::Properties(v) => v.len(),
        }
    }

    pub(super) unsafe fn create(self, out: *mut *mut c_void) -> HRESULT {
        new(Arc::new(self), 0, out)
    }
}

unsafe extern "win64" fn query(this: EnumPtr, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let iid = match ComObj::inner(this).entries.as_ref() {
        Entries::Sets(_) => IID_ENUM_SETS,
        Entries::Properties(_) => IID_ENUM_PROPERTIES,
    };
    qi_helper(this, riid, out, &[iid])
}

unsafe extern "win64" fn next(
    this: EnumPtr,
    count: u32,
    out: *mut u8,
    fetched: *mut u32,
) -> HRESULT {
    if !fetched.is_null() {
        fetched.write_unaligned(0);
    } else if count != 1 {
        return E_POINTER;
    }
    if count != 0 && out.is_null() {
        return E_POINTER;
    }
    let iter = ComObj::inner(this);
    let mut cursor = iter.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let n = (count as usize).min(iter.entries.len() - *cursor);
    if n != 0 {
        let range = *cursor..*cursor + n;
        match iter.entries.as_ref() {
            Entries::Sets(entries) => {
                std::ptr::copy_nonoverlapping(entries[range].as_ptr().cast(), out, n * 64);
            }
            Entries::Properties(entries) => {
                // On Win64: LPOLESTR at 0, PROPID at 8, VARTYPE at 12.
                for (i, (id, vt, name)) in entries[range].iter().enumerate() {
                    let stat = out.add(i * 16);
                    let text = match name {
                        Some(s) => {
                            let text = alloc_cotask_wide(s);
                            if text.is_null() {
                                for index in 0..i {
                                    let p = out.add(index * 16).cast::<*mut c_void>();
                                    CoTaskMemFree(p.read_unaligned());
                                    p.write_unaligned(null_mut());
                                }
                                return E_OUTOFMEMORY;
                            }
                            text
                        }
                        None => null_mut(),
                    };
                    stat.cast::<*mut u16>().write_unaligned(text);
                    stat.add(8).cast::<u32>().write_unaligned(*id);
                    stat.add(12).cast::<u32>().write_unaligned(*vt as u32);
                }
            }
        }
        *cursor += n;
    }
    if !fetched.is_null() {
        fetched.write_unaligned(n as u32)
    }
    if n == count as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn skip(this: EnumPtr, count: u32) -> HRESULT {
    let iter = ComObj::inner(this);
    let mut cursor = iter.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let n = (count as usize).min(iter.entries.len() - *cursor);
    *cursor += n;
    if n == count as usize {
        S_OK
    } else {
        S_FALSE
    }
}
unsafe extern "win64" fn reset(this: EnumPtr) -> HRESULT {
    *ComObj::inner(this)
        .cursor
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}
unsafe extern "win64" fn clone_cursor(this: EnumPtr, out: *mut *mut c_void) -> HRESULT {
    let iter = ComObj::inner(this);
    let cursor = *iter.cursor.lock().unwrap_or_else(|e| e.into_inner());
    new(Arc::clone(&iter.entries), cursor, out)
}

unsafe fn new(entries: Arc<Entries>, cursor: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let vt = register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Enumerator> as *const () as usize,
            com_release::<Enumerator> as *const () as usize,
            next as *const () as usize,
            skip as *const () as usize,
            reset as *const () as usize,
            clone_cursor as *const () as usize,
        ]
    });
    let obj = ComObj::new(
        vt,
        Enumerator {
            entries,
            cursor: Mutex::new(cursor),
        },
    );
    out.write_unaligned(obj.cast());
    S_OK
}
