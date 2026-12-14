//! Local `IHashTable` COM implementation (`MimeOleCreateHashTable`, `CLSID_IHashTable`).
//!
//! Interface IID, CLSID, `HF_NO_DUPLICATES`, and exact 9-slot vtable layout from
//! Microsoft Windows 10 SDK `10.0.16299.0/um/mimeole.idl` (lines 196, 2494-2532,
//! 3610-3613) and Microsoft Learn `IHashTable` / `MimeOleCreateHashTable`.
//! Stores in-memory byte-string keys mapped to caller-owned opaque `LPVOID` values.
//! Strictly local: no network or external I/O.

use super::table::writable;
use super::*;
use crate::kernel32::memory::read_terminated_bytes;
use crate::types::E_FAIL;
use std::mem::size_of;
use std::sync::MutexGuard;

pub(super) const CLSID_IHASH_TABLE: Guid = guid("64577982-86d7-11d1-bdfc-00c04fa31009");
pub(super) const IID_IHASH_TABLE: Guid = guid("64577981-86d7-11d1-bdfc-00c04fa31009");

const HF_NO_DUPLICATES: DWORD = 0x0000_0001;
const MAX_ENTRIES: usize = 1 << 20;
const MAX_INITIAL_RESERVE: usize = 65_536;

struct HashEntry {
    key: Vec<u8>,
    value: usize,
}

#[derive(Default)]
struct HashTableState {
    initialized: bool,
    dupe_keys: bool,
    entries: Vec<HashEntry>,
    cursor: usize,
}

struct HashTableInner {
    state: Mutex<HashTableState>,
}

impl HashTableInner {
    fn lock(&self) -> MutexGuard<'_, HashTableState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

type This = *mut ComObj<HashTableInner>;

unsafe fn read_key(psz: LPCSTR) -> Result<Vec<u8>, HRESULT> {
    if psz.is_null() {
        return Err(E_INVALIDARG);
    }
    read_terminated_bytes::<1>(psz as usize, strings::DEFAULT_MAX_STR_LEN).map_err(|_| E_INVALIDARG)
}

unsafe extern "win64" fn ht_qi(this: This, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IHASH_TABLE])
}

unsafe extern "win64" fn ht_init(this: This, dw_size: DWORD, f_dupe_keys: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let reserve = (dw_size as usize).min(MAX_INITIAL_RESERVE);
    let mut entries = Vec::new();
    if reserve > 0 && entries.try_reserve(reserve).is_err() {
        return E_OUTOFMEMORY;
    }
    let mut state = (*this).inner.lock();
    state.entries = entries;
    state.dupe_keys = f_dupe_keys != 0;
    state.cursor = 0;
    state.initialized = true;
    S_OK
}

unsafe extern "win64" fn ht_insert(
    this: This,
    psz: LPCSTR,
    pv: LPVOID,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let key = match read_key(psz) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let mut state = (*this).inner.lock();
    if !state.initialized {
        return MIME_E_NOT_INITIALIZED;
    }
    if let Some(existing) = state.entries.iter_mut().find(|e| e.key == key) {
        if (dw_flags & HF_NO_DUPLICATES) != 0 {
            existing.value = pv as usize;
            return S_OK;
        }
        if !state.dupe_keys {
            return E_FAIL;
        }
    }
    if state.entries.len() >= MAX_ENTRIES || state.entries.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    state.entries.push(HashEntry {
        key,
        value: pv as usize,
    });
    S_OK
}

unsafe extern "win64" fn ht_replace(this: This, psz: LPCSTR, pv: LPVOID) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let key = match read_key(psz) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let mut state = (*this).inner.lock();
    if !state.initialized {
        return MIME_E_NOT_INITIALIZED;
    }
    if let Some(existing) = state.entries.iter_mut().find(|e| e.key == key) {
        existing.value = pv as usize;
        S_OK
    } else {
        MIME_E_NOT_FOUND
    }
}

unsafe extern "win64" fn ht_find(
    this: This,
    psz: LPCSTR,
    f_remove: BOOL,
    ppv: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !writable(ppv) {
        return E_INVALIDARG;
    }
    ppv.write_unaligned(ptr::null_mut());
    let key = match read_key(psz) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let mut state = (*this).inner.lock();
    if !state.initialized {
        return MIME_E_NOT_INITIALIZED;
    }
    let Some(idx) = state.entries.iter().position(|e| e.key == key) else {
        return MIME_E_NOT_FOUND;
    };
    let val = state.entries[idx].value as LPVOID;
    if f_remove != 0 {
        state.entries.remove(idx);
        if idx < state.cursor {
            state.cursor -= 1;
        }
    }
    ppv.write_unaligned(val);
    S_OK
}

unsafe extern "win64" fn ht_reset(this: This) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut state = (*this).inner.lock();
    if !state.initialized {
        return MIME_E_NOT_INITIALIZED;
    }
    state.cursor = 0;
    S_OK
}

unsafe extern "win64" fn ht_next(
    this: This,
    c_fetch: ULONG,
    prgpv: *mut *mut LPVOID,
    pc_fetched: *mut ULONG,
) -> HRESULT {
    if this.is_null() || !writable(prgpv) || !writable(pc_fetched) {
        return E_INVALIDARG;
    }
    prgpv.write_unaligned(ptr::null_mut());
    pc_fetched.write_unaligned(0);
    let mut state = (*this).inner.lock();
    if !state.initialized {
        return MIME_E_NOT_INITIALIZED;
    }
    if c_fetch == 0 {
        return S_OK;
    }
    let remaining = state.entries.len().saturating_sub(state.cursor);
    if remaining == 0 {
        return E_FAIL;
    }
    let count = (c_fetch as usize).min(remaining);
    let Some(byte_len) = count.checked_mul(size_of::<LPVOID>()) else {
        return E_OUTOFMEMORY;
    };
    let arr = CoTaskMemAlloc(byte_len).cast::<LPVOID>();
    if arr.is_null() {
        return E_OUTOFMEMORY;
    }
    for i in 0..count {
        arr.add(i)
            .write_unaligned(state.entries[state.cursor + i].value as LPVOID);
    }
    state.cursor += count;
    prgpv.write_unaligned(arr);
    pc_fetched.write_unaligned(count as ULONG);
    if count == c_fetch as usize {
        S_OK
    } else {
        S_FALSE
    }
}

fn ht_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ht_qi as *const () as usize,
            com_add_ref::<HashTableInner> as *const () as usize,
            com_release::<HashTableInner> as *const () as usize,
            ht_init as *const () as usize,
            ht_insert as *const () as usize,
            ht_replace as *const () as usize,
            ht_find as *const () as usize,
            ht_reset as *const () as usize,
            ht_next as *const () as usize,
        ]
    })
}

pub(super) unsafe fn create_uninitialized(pp_hash_table: *mut LPVOID) -> HRESULT {
    if !writable(pp_hash_table) {
        return E_INVALIDARG;
    }
    pp_hash_table.write_unaligned(ptr::null_mut());
    let obj = ComObj::new(
        ht_vtbl(),
        HashTableInner {
            state: Mutex::new(HashTableState::default()),
        },
    );
    pp_hash_table.write_unaligned(obj.cast());
    S_OK
}

pub unsafe extern "win64" fn MimeOleCreateHashTable(
    dw_size: DWORD,
    f_dupe_keys: BOOL,
    pp_hash_table: *mut LPVOID,
) -> HRESULT {
    if !writable(pp_hash_table) {
        return E_INVALIDARG;
    }
    pp_hash_table.write_unaligned(ptr::null_mut());
    let mut obj_raw: LPVOID = ptr::null_mut();
    let hr = create_uninitialized(&mut obj_raw);
    if hr < 0 {
        return hr;
    }
    let init_hr = ht_init(obj_raw.cast(), dw_size, f_dupe_keys);
    if init_hr < 0 {
        com_call_release(obj_raw);
        return init_hr;
    }
    pp_hash_table.write_unaligned(obj_raw);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_table_insert_replace_find_remove_and_enumerate() {
        unsafe {
            assert_eq!(
                MimeOleCreateHashTable(16, FALSE, ptr::null_mut()),
                E_INVALIDARG
            );

            let mut ht_raw: LPVOID = ptr::null_mut();
            assert_eq!(MimeOleCreateHashTable(8, FALSE, &mut ht_raw), S_OK);
            assert!(!ht_raw.is_null());
            let ht = ht_raw.cast::<ComObj<HashTableInner>>();

            // QueryInterface checks
            let mut qi_out: LPVOID = ptr::null_mut();
            assert_eq!(ht_qi(ht, &IID_IHASH_TABLE, &mut qi_out), S_OK);
            assert_eq!(qi_out, ht_raw);
            com_call_release(qi_out);
            assert_eq!(ht_qi(ht, &IID_IStream, &mut qi_out), E_NOINTERFACE);
            assert!(qi_out.is_null());

            // Insert, duplicate rejection when fDupeKeys == FALSE, HF_NO_DUPLICATES replacement
            assert_eq!(ht_insert(ht, ptr::null(), 0x1 as LPVOID, 0), E_INVALIDARG);
            assert_eq!(ht_insert(ht, b"alpha\0".as_ptr(), 0x101 as LPVOID, 0), S_OK);
            assert_eq!(ht_insert(ht, b"beta\0".as_ptr(), 0x202 as LPVOID, 0), S_OK);
            assert_eq!(
                ht_insert(ht, b"alpha\0".as_ptr(), 0x999 as LPVOID, 0),
                E_FAIL
            );
            assert_eq!(
                ht_insert(ht, b"alpha\0".as_ptr(), 0x111 as LPVOID, HF_NO_DUPLICATES),
                S_OK
            );

            // Find without removal, Replace, missing key
            let mut val: LPVOID = ptr::null_mut();
            assert_eq!(ht_find(ht, b"alpha\0".as_ptr(), FALSE, &mut val), S_OK);
            assert_eq!(val as usize, 0x111);
            assert_eq!(ht_replace(ht, b"beta\0".as_ptr(), 0x222 as LPVOID), S_OK);
            assert_eq!(
                ht_replace(ht, b"missing\0".as_ptr(), 0x333 as LPVOID),
                MIME_E_NOT_FOUND
            );
            assert_eq!(
                ht_find(ht, b"missing\0".as_ptr(), FALSE, &mut val),
                MIME_E_NOT_FOUND
            );
            assert!(val.is_null());

            // Enumerate with Reset + Next (batched + short read + exhausted E_FAIL)
            assert_eq!(ht_insert(ht, b"gamma\0".as_ptr(), 0x333 as LPVOID, 0), S_OK);
            assert_eq!(ht_reset(ht), S_OK);
            let mut batch: *mut LPVOID = ptr::null_mut();
            let mut fetched: ULONG = 0;
            assert_eq!(ht_next(ht, 2, &mut batch, &mut fetched), S_OK);
            assert_eq!(fetched, 2);
            assert_eq!(batch.add(0).read_unaligned() as usize, 0x111);
            assert_eq!(batch.add(1).read_unaligned() as usize, 0x222);
            CoTaskMemFree(batch.cast());

            assert_eq!(ht_next(ht, 2, &mut batch, &mut fetched), S_FALSE);
            assert_eq!(fetched, 1);
            assert_eq!(batch.add(0).read_unaligned() as usize, 0x333);
            CoTaskMemFree(batch.cast());

            assert_eq!(ht_next(ht, 1, &mut batch, &mut fetched), E_FAIL);
            assert_eq!(fetched, 0);
            assert!(batch.is_null());

            // Remove via Find(fRemove = TRUE)
            assert_eq!(ht_find(ht, b"beta\0".as_ptr(), TRUE, &mut val), S_OK);
            assert_eq!(val as usize, 0x222);
            assert_eq!(
                ht_find(ht, b"beta\0".as_ptr(), FALSE, &mut val),
                MIME_E_NOT_FOUND
            );

            // Re-init with duplicate keys allowed
            assert_eq!(ht_init(ht, 4, TRUE), S_OK);
            assert_eq!(ht_insert(ht, b"dup\0".as_ptr(), 0xA as LPVOID, 0), S_OK);
            assert_eq!(ht_insert(ht, b"dup\0".as_ptr(), 0xB as LPVOID, 0), S_OK);
            assert_eq!(ht_find(ht, b"dup\0".as_ptr(), TRUE, &mut val), S_OK);
            assert_eq!(val as usize, 0xA);
            assert_eq!(ht_find(ht, b"dup\0".as_ptr(), TRUE, &mut val), S_OK);
            assert_eq!(val as usize, 0xB);
            assert_eq!(
                ht_find(ht, b"dup\0".as_ptr(), FALSE, &mut val),
                MIME_E_NOT_FOUND
            );

            assert_eq!(com_call_release(ht_raw), 0);
        }
    }

    #[test]
    fn hash_table_uninitialized_rejects_operations_until_init() {
        unsafe {
            let mut ht_raw: LPVOID = ptr::null_mut();
            assert_eq!(create_uninitialized(&mut ht_raw), S_OK);
            let ht = ht_raw.cast::<ComObj<HashTableInner>>();

            let mut val: LPVOID = ptr::null_mut();
            assert_eq!(
                ht_insert(ht, b"k\0".as_ptr(), 0x1 as LPVOID, 0),
                MIME_E_NOT_INITIALIZED
            );
            assert_eq!(
                ht_find(ht, b"k\0".as_ptr(), FALSE, &mut val),
                MIME_E_NOT_INITIALIZED
            );
            assert_eq!(ht_reset(ht), MIME_E_NOT_INITIALIZED);

            assert_eq!(ht_init(ht, 4, FALSE), S_OK);
            assert_eq!(ht_insert(ht, b"k\0".as_ptr(), 0x42 as LPVOID, 0), S_OK);
            assert_eq!(ht_find(ht, b"k\0".as_ptr(), FALSE, &mut val), S_OK);
            assert_eq!(val as usize, 0x42);

            assert_eq!(com_call_release(ht_raw), 0);
        }
    }
}
