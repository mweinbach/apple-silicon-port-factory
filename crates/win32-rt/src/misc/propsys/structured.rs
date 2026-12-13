// IPropertySetStorage ↔ IPropertyStore. Based on the Windows propsys.h
// contract and Wine 12.0-rc2 include/propidl.idl (Copyright 2002 Ove Kaaven,
// 2004 Francois Gouget, 2005 Juan Lang) and dlls/propsys/tests/propsys.c
// (Copyright 2006 Paul Vriens, 2010 Andrew Nguyen, 2012 Vincent Povirk).
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_call_slot, com_call_slot_raw, ComPtr};
use std::collections::HashSet;
use std::ptr::null_mut;

pub(super) const IID_SETS: Guid = guid("0000013a-0000-0000-c000-000000000046");
pub(super) const STG_E_FILENOTFOUND: HRESULT = 0x8003_0002u32 as i32;
const STG_E_INVALIDHEADER: HRESULT = 0x8003_00fbu32 as i32;
const STGM_SHARE_EXCLUSIVE: u32 = 0x10;
const STGM_READWRITE: u32 = 2;

type Pending = (PropertyKey, Arc<OwnedPropVariant>);

struct FromSets {
    source: ComPtr,
    mode: u32,
    pending: Mutex<Vec<Pending>>,
    committing: std::sync::atomic::AtomicBool,
}
type SetsPtr = *mut ComObj<FromSets>;

unsafe fn enumerator(source: &ComPtr, slot: usize) -> Result<ComPtr, HRESULT> {
    let mut ptr = null_mut::<c_void>();
    let hr = com_call_slot(source.as_ptr(), slot, (&raw mut ptr) as u64, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(ptr).ok_or(E_FAIL)
}

unsafe fn next(enumerator: &ComPtr, stat: *mut u8) -> Result<bool, HRESULT> {
    let mut fetched = 0u32;
    let hr = com_call_slot(
        enumerator.as_ptr(),
        3,
        1,
        stat as u64,
        (&raw mut fetched) as u64,
    );
    match (hr, fetched) {
        (h, _) if h < 0 => Err(h),
        (S_FALSE, 0) => Ok(false),
        (_, 1) => Ok(true),
        _ => Err(STG_E_INVALIDHEADER),
    }
}

unsafe fn open_set(sets: &ComPtr, fmtid: &Guid, write: bool) -> Result<ComPtr, HRESULT> {
    let mut ptr = null_mut::<c_void>();
    let flags = STGM_SHARE_EXCLUSIVE | if write { STGM_READWRITE } else { 0 };
    let hr = com_call_slot(
        sets.as_ptr(),
        4,
        fmtid as *const Guid as u64,
        flags as u64,
        (&raw mut ptr) as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(ptr).ok_or(E_FAIL)
}

unsafe fn create_set(sets: &ComPtr, fmtid: &Guid) -> Result<ComPtr, HRESULT> {
    let mut ptr = null_mut::<c_void>();
    let hr = com_call_slot_raw(
        sets.as_ptr(),
        3,
        &[
            fmtid as *const Guid as u64,
            0,
            0,
            (STGM_SHARE_EXCLUSIVE | STGM_READWRITE) as u64,
            (&raw mut ptr) as u64,
        ],
    )
    .map_or(E_NOTIMPL, |r| r as HRESULT);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(ptr).ok_or(E_FAIL)
}

impl FromSets {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Pending>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe fn keys(&self) -> Result<Vec<PropertyKey>, HRESULT> {
        let mut keys = Vec::new();
        let mut formats = HashSet::new();
        let mut ids = HashSet::new();
        let sets = enumerator(&self.source, 6)?;
        // STATPROPSETSTG is 64 bytes. STATPROPSTG is 16 bytes and transfers
        // ownership of the optional name on every successful Next.
        let mut set = [0u64; 8];
        while next(&sets, set.as_mut_ptr().cast())? {
            let fmtid = set.as_ptr().cast::<Guid>().read_unaligned();
            if !formats.insert(fmtid) {
                return Err(STG_E_INVALIDHEADER);
            }
            let storage = open_set(&self.source, &fmtid, false)?;
            let props = enumerator(&storage, 11)?;
            loop {
                let mut stat = [0u64; 2];
                if !next(&props, stat.as_mut_ptr().cast())? {
                    break;
                }
                if stat[0] != 0 {
                    CoTaskMemFree(stat[0] as *mut c_void);
                }
                let pid = stat[1] as u32;
                let key = PropertyKey { fmtid, pid };
                if !ids.insert(key) {
                    return Err(STG_E_INVALIDHEADER);
                }
                if (2..0x8000_0000).contains(&pid) {
                    keys.push(key);
                }
            }
        }
        let pending = self.lock().clone();
        for (key, value) in pending {
            if pv_vt(value.raw.as_ptr()) == VT_EMPTY {
                keys.retain(|k| k != &key);
            } else if ids.insert(key) {
                keys.push(key);
            }
        }
        Ok(keys)
    }

    unsafe fn get(&self, key: PropertyKey, out: *mut u8) -> HRESULT {
        pv_init(out);
        let pending = self
            .lock()
            .iter()
            .find(|(id, _)| *id == key)
            .map(|(_, v)| Arc::clone(v));
        if let Some(value) = pending {
            return PropVariantCopy(out, value.raw.as_ptr());
        }
        let storage = match open_set(&self.source, &key.fmtid, false) {
            Ok(storage) => storage,
            Err(STG_E_FILENOTFOUND | TYPE_E_ELEMENTNOTFOUND) => return S_OK,
            Err(hr) => return hr,
        };
        let spec = [1u64, key.pid as u64];
        let mut result = OwnedPropVariant { raw: [0; 24] };
        let hr = com_call_slot(
            storage.as_ptr(),
            3,
            1,
            spec.as_ptr() as u64,
            result.raw.as_mut_ptr() as u64,
        );
        if hr < 0 {
            return hr;
        }
        serialization::transfer(result, out);
        S_OK
    }

    unsafe fn commit_set(&self, fmtid: Guid, snapshot: &[Pending]) -> Result<(), HRESULT> {
        let mut writes = Vec::new();
        let mut values = Vec::new();
        let mut deletes = Vec::new();
        for (key, value) in snapshot.iter().filter(|(k, _)| k.fmtid == fmtid) {
            let spec = [1u64, key.pid as u64];
            if pv_vt(value.raw.as_ptr()) == VT_EMPTY {
                deletes.push(spec);
            } else {
                writes.push(spec);
                // This array is borrowed by WriteMultiple. The Arc snapshot
                // owns all referenced data until the COM call has returned.
                values.push(value.raw);
            }
        }
        let storage = match open_set(&self.source, &fmtid, true) {
            Ok(storage) => storage,
            Err(STG_E_FILENOTFOUND) if writes.is_empty() => return Ok(()),
            Err(STG_E_FILENOTFOUND) => create_set(&self.source, &fmtid)?,
            Err(hr) => return Err(hr),
        };
        if !writes.is_empty() {
            let hr = com_call_slot_raw(
                storage.as_ptr(),
                4,
                &[
                    writes.len() as u64,
                    writes.as_ptr() as u64,
                    values.as_ptr() as u64,
                    2,
                ],
            )
            .map_or(E_NOTIMPL, |r| r as HRESULT);
            if hr < 0 {
                return Err(hr);
            }
        }
        if !deletes.is_empty() {
            let hr = com_call_slot(
                storage.as_ptr(),
                5,
                deletes.len() as u64,
                deletes.as_ptr() as u64,
                0,
            );
            if hr < 0 {
                return Err(hr);
            }
        }
        let hr = com_call_slot(storage.as_ptr(), 9, 0, 0, 0);
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    unsafe fn commit_all(&self) -> HRESULT {
        let snapshot = self.lock().clone();
        let mut done = HashSet::new();
        for (key, _) in &snapshot {
            if !done.insert(key.fmtid) {
                continue;
            }
            if let Err(hr) = self.commit_set(key.fmtid, &snapshot) {
                return hr;
            }
            // Leave changes submitted during the callbacks dirty. The
            // snapshot holds references to every entry removed here.
            self.lock().retain(|(k, value)| {
                k.fmtid != key.fmtid
                    || !snapshot
                        .iter()
                        .any(|(id, v)| id == k && Arc::ptr_eq(v, value))
            });
        }
        S_OK
    }
}

unsafe extern "win64" fn query(this: SetsPtr, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, out, &[IID_IPropertyStore])
}

unsafe extern "win64" fn count(this: SetsPtr, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match ComObj::inner(this).keys() {
        Ok(keys) => {
            let Ok(n) = u32::try_from(keys.len()) else {
                return HRESULT_ARITHMETIC_OVERFLOW;
            };
            out.write_unaligned(n);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn at(this: SetsPtr, i: u32, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match ComObj::inner(this).keys() {
        Ok(keys) => match keys.get(i as usize) {
            Some(&pk) => {
                write_pkey(out, pk);
                S_OK
            }
            None => E_INVALIDARG,
        },
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn read(this: SetsPtr, key: *const u8, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(pk) = read_pkey(key) else {
        return E_POINTER;
    };
    ComObj::inner(this).get(pk, out)
}

unsafe extern "win64" fn write(this: SetsPtr, key: *const u8, value: *const u8) -> HRESULT {
    let Some(pk) = read_pkey(key) else {
        return E_POINTER;
    };
    if value.is_null() {
        return E_POINTER;
    }
    let store = ComObj::inner(this);
    // PSCreatePropertyStoreFromPropertySetStorage documents STGM_READ as
    // the cache-enabled mode. The source still enforces access on Commit.
    if store.mode != 0 {
        return STG_E_ACCESSDENIED;
    }
    if pv_vt(value) & VT_BYREF != 0 || !(2..0x8000_0000).contains(&pk.pid) {
        return E_INVALIDARG;
    }
    let mut raw = [0u8; 24];
    let hr = PropVariantCopy(raw.as_mut_ptr(), value);
    if hr < 0 {
        return hr;
    }
    let replacement = Arc::new(OwnedPropVariant { raw });
    let old = {
        let mut pending = store.lock();
        if let Some((_, v)) = pending.iter_mut().find(|(k, _)| *k == pk) {
            Some(std::mem::replace(v, replacement))
        } else {
            pending.push((pk, replacement));
            None
        }
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn commit(this: SetsPtr) -> HRESULT {
    let store = ComObj::inner(this);
    if store.mode != 0 {
        return STG_E_ACCESSDENIED;
    }
    if store.committing.swap(true, Ordering::AcqRel) {
        return E_FAIL;
    }
    let hr = store.commit_all();
    store.committing.store(false, Ordering::Release);
    hr
}

pub unsafe extern "win64" fn PSCreatePropertyStoreFromPropertySetStorage(
    storage: *mut c_void,
    mode: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let Some(source) = ComPtr::retain(storage) else {
        return E_POINTER;
    };
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    let vt = register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<FromSets> as *const () as usize,
            com_release::<FromSets> as *const () as usize,
            count as *const () as usize,
            at as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
            commit as *const () as usize,
        ]
    });
    let obj = ComObj::new(
        vt,
        FromSets {
            source,
            mode,
            pending: Mutex::new(Vec::new()),
            committing: std::sync::atomic::AtomicBool::new(false),
        },
    );
    let hr = query(obj, riid.cast(), out);
    com_release(obj);
    hr
}
