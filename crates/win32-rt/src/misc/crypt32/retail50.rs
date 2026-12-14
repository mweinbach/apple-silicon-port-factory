//! Verified guest-local retail exports for `crypt32.dll` (Wine 12 exception batch 50).
//!
//! Static ABI and behavior evidence from SHA256-verified Microsoft `crypt32.dll` x64
//! (`c756a6326da30558c103d191fccb41ff0d976624d31c36d045e34e9fe47c9bf2`, ImageBase `0x180000000`):
//! - `CryptLoadSip` (ordinal 1189, RVA `0x1098f0`, 5 B):
//!   Direct tail jump (`jmp 0x180059a50`) to `CryptSIPLoad(const GUID *pgSubject, DWORD dwFlags,
//!   SIP_DISPATCH_INFO *pSipDispatch) -> BOOL`. Validates `pgSubject` (16 B readable),
//!   `dwFlags == 0`, and `pSipDispatch` (56 B writable, `cbSize == 0 || cbSize >= 56`), delegates
//!   to the existing `CryptSIPLoad` provider (builtin PE/Cabinet/Catalog or WinTrust-registered),
//!   and writes `hSIP = NULL` plus the 5 executable dispatch pointers at `+0x08..+0x38`.
//! - `I_CryptGetDefaultCryptProvForEncrypt` (ordinal 1280, RVA `0xe5d60..0xe5eda`, 378 B;
//!   algorithm-list init helper `0xe5824..0xe59a5`):
//!   `HCRYPTPROV WINAPI(ALG_ID aiPubKey, ALG_ID aiEncrypt, DWORD dwBitLen)`.
//!   - If `aiPubKey` is `CALG_DH_SF` (`0xaa01`) or `CALG_DH_EPHEM` (`0xaa02`), acquires
//!     `PROV_DSS_DH` (`13`, `pszProvName = NULL`, `CRYPT_VERIFYCONTEXT`).
//!   - Otherwise inspects encryption algorithms supported by the default `PROV_RSA_AES` (`24`)
//!     provider (`Microsoft Enhanced RSA and AES Cryptographic Provider`); defaults `dwBitLen == 0`
//!     to `40` for `CALG_RC2`/`CALG_RC4` during lookup. Matches return `PROV_RSA_AES`.
//!   - On fallback: `aiEncrypt == 0` or unrecognized returns `PROV_RSA_AES`; `CALG_DES`,
//!     `CALG_3DES`, `CALG_3DES_112` select `PROV_RSA_FULL` (`1`) with
//!     `Microsoft Enhanced Cryptographic Provider v1.0`; `CALG_RC2`/`CALG_RC4` select
//!     `Microsoft Enhanced Cryptographic Provider v1.0` when `dwBitLen > 40`, else
//!     `Microsoft Base Cryptographic Provider v1.0`.
//! - LRU Cache family (`I_CryptInsertLruEntry` ordinal 1286 RVA `0x11e80..0x11f55`,
//!   `I_CryptReleaseLruEntry` ordinal 1291 RVA `0x1b980..0x1b997`, entry destructor `0x35b68..0x35bda`,
//!   eviction helper `0x85898..0x859a0`, plus companion `I_CryptCreateLruCache` `0x1ab20`,
//!   `I_CryptCreateLruEntry` `0x12020`, `I_CryptFindLruEntry` `0x87bf0`,
//!   `I_CryptFindLruEntryData` `0xa82a0` / `0x16ac0`, `I_CryptFlushLruCache` `0x35a40`,
//!   `I_CryptFreeLruCache` `0x190d0` / `0x18eb4` / `0x18fc8`):
//!   - `CRYPT_LRU_CACHE_PARA` (x64, `0x28` B): `+0x00 dwFlags` (`0x1` NO_SERIALIZE, `0x2`
//!     NO_COPY_IDENTIFIER), `+0x08 pfnFree(pvData)`, `+0x10 pfnHash(pIdentifier) -> DWORD`,
//!     `+0x18 pfnOnRemoval(pvData, pvRemovalContext)`, `+0x20 cBuckets`, `+0x24 cMaxEntries`.
//!   - `I_CryptCreateLruEntry` allocates an entry (`cRef = 1`), hashes via `pfnHash`, copies or
//!     borrows `CRYPT_DATA_BLOB`, and returns `HLRUENTRY`.
//!   - `I_CryptInsertLruEntry(hEntry, pvRemovalContext)` increments `cRef`, evicts the oldest
//!     entry (lowest `dwTouch`) when `cMaxEntries != 0 && cEntries == cMaxEntries` (invoking
//!     `pfnOnRemoval` then releasing cache ref), links at bucket head, and stamps `dwTouch`.
//!   - `I_CryptReleaseLruEntry(hEntry)` decrements `cRef`; at zero invokes `pfnFree(pvData)` and
//!     frees the entry while preserving `LastError`.
//!   - `I_CryptFindLruEntry` adds a ref without touching `dwTouch`; `I_CryptFindLruEntryData`
//!     adds a ref, updates `dwTouch`, writes `*phEntry`, and returns `pvData`.
//!   - `I_CryptFlushLruCache` / `I_CryptFreeLruCache` unlink all entries, invoke `pfnOnRemoval`
//!     (suppressed by `dwFlags & 0x4`; `FreeLruCache` passes `NULL` context when `dwFlags == 0`),
//!     and release cache references. All callbacks are validated for executable guest slots and
//!     dispatched with internal locks released so callbacks are safely reentrant.

use crate::advapi32;
use crate::kernel32::threadpool::valid_callback;
use crate::misc::wintrust::guest::Guest;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{err, BOOL, E_OUTOFMEMORY, FALSE, GUID, HANDLE, TRUE};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

const SIP_DISPATCH_SIZE: usize = 56;

const CALG_DES: u32 = 0x0000_6601;
const CALG_RC2: u32 = 0x0000_6602;
const CALG_3DES: u32 = 0x0000_6603;
const CALG_3DES_112: u32 = 0x0000_6609;
const CALG_AES_128: u32 = 0x0000_660E;
const CALG_AES_192: u32 = 0x0000_660F;
const CALG_AES_256: u32 = 0x0000_6610;
const CALG_AES: u32 = 0x0000_6611;
const CALG_RC4: u32 = 0x0000_6801;
const CALG_DH_SF: u32 = 0x0000_AA01;
const CALG_DH_EPHEM: u32 = 0x0000_AA02;

const PROV_RSA_FULL: u32 = 1;
const PROV_DSS_DH: u32 = 13;
const PROV_RSA_AES: u32 = 24;
const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;

const PROV_NAME_RSA_AES: &str = "Microsoft Enhanced RSA and AES Cryptographic Provider";
const PROV_NAME_ENHANCED: &str = "Microsoft Enhanced Cryptographic Provider v1.0";
const PROV_NAME_BASE: &str = "Microsoft Base Cryptographic Provider v1.0";

const CRYPT_LRU_CACHE_NO_SERIALIZE: u32 = 0x0000_0001;
const CRYPT_LRU_CACHE_NO_COPY_IDENTIFIER: u32 = 0x0000_0002;
const CRYPT_LRU_CACHE_PARA_KNOWN_FLAGS: u32 =
    CRYPT_LRU_CACHE_NO_SERIALIZE | CRYPT_LRU_CACHE_NO_COPY_IDENTIFIER;
const CRYPT_LRU_CACHE_NO_ON_REMOVAL_FLAG: u32 = 0x0000_0004;

const CRYPT_LRU_CACHE_PARA_SIZE: usize = 0x28;
const CRYPT_DATA_BLOB_SIZE: usize = 0x10;
const MAX_LRU_BUCKETS: u32 = 65_536;
const MAX_IDENTIFIER_BYTES: usize = 16 * 1024 * 1024;

const CACHE_HANDLE_BASE: usize = 0x4352_5500;
const ENTRY_HANDLE_BASE: usize = 0x4352_6500;

#[derive(Clone, Copy)]
struct CachePara {
    dw_flags: u32,
    pfn_free: usize,
    pfn_hash: usize,
    pfn_on_removal: usize,
    c_buckets: u32,
    c_max_entries: u32,
}

enum EntryIdentifier {
    Owned(Vec<u8>),
    Borrowed { pb_data: usize, cb_data: u32 },
}

struct LruCacheState {
    para: CachePara,
    buckets: Vec<VecDeque<usize>>,
    total_entries: u32,
    touch_count: u32,
}

struct LruEntryState {
    ref_count: u32,
    cache_handle: usize,
    bucket_idx: usize,
    identifier: EntryIdentifier,
    pv_data: usize,
    pfn_free: usize,
    touch: u32,
    inserted: bool,
}

struct LruStore {
    next_cache: usize,
    next_entry: usize,
    caches: HashMap<usize, LruCacheState>,
    entries: HashMap<usize, LruEntryState>,
}

impl LruStore {
    fn new() -> Self {
        Self {
            next_cache: CACHE_HANDLE_BASE,
            next_entry: ENTRY_HANDLE_BASE,
            caches: HashMap::new(),
            entries: HashMap::new(),
        }
    }

    fn alloc_cache_handle(&mut self) -> Option<usize> {
        let mut h = self.next_cache;
        for _ in 0..0x0010_0000 {
            if h != 0 && !self.caches.contains_key(&h) && !self.entries.contains_key(&h) {
                self.next_cache = h.wrapping_add(4);
                if self.next_cache < CACHE_HANDLE_BASE {
                    self.next_cache = CACHE_HANDLE_BASE;
                }
                return Some(h);
            }
            h = h.wrapping_add(4);
            if h < CACHE_HANDLE_BASE {
                h = CACHE_HANDLE_BASE;
            }
        }
        None
    }

    fn alloc_entry_handle(&mut self) -> Option<usize> {
        let mut h = self.next_entry;
        for _ in 0..0x0010_0000 {
            if h != 0 && !self.entries.contains_key(&h) && !self.caches.contains_key(&h) {
                self.next_entry = h.wrapping_add(4);
                if self.next_entry < ENTRY_HANDLE_BASE {
                    self.next_entry = ENTRY_HANDLE_BASE;
                }
                return Some(h);
            }
            h = h.wrapping_add(4);
            if h < ENTRY_HANDLE_BASE {
                h = ENTRY_HANDLE_BASE;
            }
        }
        None
    }
}

enum PendingCallback {
    OnRemoval {
        pfn: usize,
        pv_data: usize,
        pv_context: usize,
    },
    Free {
        pfn: usize,
        pv_data: usize,
    },
}

fn lru_store() -> &'static Mutex<LruStore> {
    static STORE: OnceLock<Mutex<LruStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(LruStore::new()))
}

unsafe fn invoke_callbacks(callbacks: Vec<PendingCallback>) {
    for cb in callbacks {
        match cb {
            PendingCallback::OnRemoval {
                pfn,
                pv_data,
                pv_context,
            } => {
                if pfn != 0 && valid_callback(pfn) {
                    crate::call_guest8(pfn, pv_data as u64, pv_context as u64, 0, 0, 0, 0, 0, 0);
                } else if pfn != 0 {
                    log::warn!("crypt32 LRU pfnOnRemoval slot {pfn:#x} is no longer executable");
                }
            }
            PendingCallback::Free { pfn, pv_data } => {
                if pfn != 0 && valid_callback(pfn) {
                    crate::call_guest8(pfn, pv_data as u64, 0, 0, 0, 0, 0, 0, 0);
                } else if pfn != 0 {
                    log::warn!("crypt32 LRU pfnFree slot {pfn:#x} is no longer executable");
                }
            }
        }
    }
}

unsafe fn read_cache_para(ptr: *const c_void) -> Result<CachePara, u32> {
    let raw = Guest::new(ptr).read::<CRYPT_LRU_CACHE_PARA_SIZE>(0)?;
    let dw_flags = u32::from_le_bytes(raw[0x00..0x04].try_into().unwrap());
    let pfn_free = usize::from_le_bytes(raw[0x08..0x10].try_into().unwrap());
    let pfn_hash = usize::from_le_bytes(raw[0x10..0x18].try_into().unwrap());
    let pfn_on_removal = usize::from_le_bytes(raw[0x18..0x20].try_into().unwrap());
    let c_buckets = u32::from_le_bytes(raw[0x20..0x24].try_into().unwrap());
    let c_max_entries = u32::from_le_bytes(raw[0x24..0x28].try_into().unwrap());

    if dw_flags & !CRYPT_LRU_CACHE_PARA_KNOWN_FLAGS != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if c_buckets == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if c_buckets > MAX_LRU_BUCKETS {
        return Err(E_OUTOFMEMORY as u32);
    }
    if !valid_callback(pfn_hash) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if pfn_free != 0 && !valid_callback(pfn_free) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if pfn_on_removal != 0 && !valid_callback(pfn_on_removal) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(CachePara {
        dw_flags,
        pfn_free,
        pfn_hash,
        pfn_on_removal,
        c_buckets,
        c_max_entries,
    })
}

unsafe fn read_identifier_blob(ptr: *const c_void) -> Result<(u32, usize, Vec<u8>), u32> {
    let raw = Guest::new(ptr).read::<CRYPT_DATA_BLOB_SIZE>(0)?;
    let cb_data = u32::from_le_bytes(raw[0x00..0x04].try_into().unwrap());
    let pb_data = usize::from_le_bytes(raw[0x08..0x10].try_into().unwrap());
    if cb_data == 0 {
        return Ok((0, pb_data, Vec::new()));
    }
    let bytes = Guest::new(pb_data as *const u8).bytes(cb_data as usize, MAX_IDENTIFIER_BYTES)?;
    Ok((cb_data, pb_data, bytes))
}

unsafe fn identifier_matches(stored: &EntryIdentifier, target: &[u8]) -> bool {
    match stored {
        EntryIdentifier::Owned(bytes) => bytes.as_slice() == target,
        EntryIdentifier::Borrowed { pb_data, cb_data } => {
            let len = *cb_data as usize;
            if len != target.len() {
                return false;
            }
            if len == 0 {
                return true;
            }
            Guest::new(*pb_data as *const u8)
                .bytes(len, MAX_IDENTIFIER_BYTES)
                .is_ok_and(|bytes| bytes.as_slice() == target)
        }
    }
}

fn drain_cache_entries(
    store: &mut LruStore,
    buckets: Vec<VecDeque<usize>>,
    pfn_on_removal: usize,
    call_on_removal: bool,
    removal_ctx: usize,
) -> Vec<PendingCallback> {
    let mut callbacks = Vec::new();
    for mut bucket in buckets {
        while let Some(entry_handle) = bucket.pop_front() {
            let Some(entry) = store.entries.get_mut(&entry_handle) else {
                continue;
            };
            entry.inserted = false;
            let pv_data = entry.pv_data;
            let pfn_free = entry.pfn_free;
            if call_on_removal && pfn_on_removal != 0 {
                callbacks.push(PendingCallback::OnRemoval {
                    pfn: pfn_on_removal,
                    pv_data,
                    pv_context: removal_ctx,
                });
            }
            entry.ref_count = entry.ref_count.saturating_sub(1);
            if entry.ref_count == 0 {
                store.entries.remove(&entry_handle);
                if pfn_free != 0 {
                    callbacks.push(PendingCallback::Free {
                        pfn: pfn_free,
                        pv_data,
                    });
                }
            }
        }
    }
    callbacks
}

unsafe fn find_lru_entry_impl(
    h_cache: HANDLE,
    p_identifier: *const c_void,
    touch: bool,
) -> Option<(usize, usize)> {
    let (_, _, id_bytes) = match read_identifier_blob(p_identifier) {
        Ok(v) => v,
        Err(code) => {
            set_last_error(code);
            return None;
        }
    };
    let (pfn_hash, c_buckets) = {
        let store = lru_store().lock().unwrap();
        let Some(cache) = store.caches.get(&(h_cache as usize)) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return None;
        };
        (cache.para.pfn_hash, cache.para.c_buckets)
    };
    if !valid_callback(pfn_hash) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return None;
    }
    let hash = crate::call_guest8(pfn_hash, p_identifier as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
    let bucket_idx = (hash % c_buckets) as usize;

    let mut store = lru_store().lock().unwrap();
    let Some(bucket_handles) = store
        .caches
        .get(&(h_cache as usize))
        .and_then(|c| c.buckets.get(bucket_idx))
        .cloned()
    else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return None;
    };

    let mut matched = None;
    for handle in bucket_handles {
        if let Some(entry) = store.entries.get(&handle) {
            if identifier_matches(&entry.identifier, &id_bytes) {
                matched = Some(handle);
                break;
            }
        }
    }

    let entry_handle = matched?;
    let next_touch = if touch {
        let cache = store.caches.get_mut(&(h_cache as usize))?;
        cache.touch_count = cache.touch_count.wrapping_add(1);
        Some(cache.touch_count)
    } else {
        None
    };

    let entry = store.entries.get_mut(&entry_handle)?;
    entry.ref_count = entry.ref_count.saturating_add(1);
    if let Some(t) = next_touch {
        entry.touch = t;
    }
    Some((entry_handle, entry.pv_data))
}

fn default_rsa_aes_supports_encrypt(ai_encrypt: u32, eff_bits: u32) -> bool {
    let range = match ai_encrypt {
        CALG_RC2 | CALG_RC4 => Some((40, 128)),
        CALG_DES => Some((56, 56)),
        CALG_3DES_112 => Some((112, 112)),
        CALG_3DES => Some((168, 168)),
        CALG_AES_128 => Some((128, 128)),
        CALG_AES_192 => Some((192, 192)),
        CALG_AES_256 => Some((256, 256)),
        CALG_AES => Some((128, 256)),
        _ => None,
    };
    match range {
        Some((min, max)) => eff_bits == 0 || (min..=max).contains(&eff_bits),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 crypt32.dll retail functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CryptLoadSip(
    pg_subject: *const GUID,
    dw_flags: u32,
    p_sip_dispatch: *mut c_void,
) -> BOOL {
    if dw_flags != 0 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Ok(guid_bytes) = Guest::new(pg_subject).read::<16>(0) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Ok(cb_size_bytes) = Guest::new(p_sip_dispatch).read::<4>(0) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if Guest::new(p_sip_dispatch)
        .span(SIP_DISPATCH_SIZE, true)
        .is_err()
    {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let guid = GUID {
        data1: u32::from_le_bytes(guid_bytes[0..4].try_into().unwrap()),
        data2: u16::from_le_bytes(guid_bytes[4..6].try_into().unwrap()),
        data3: u16::from_le_bytes(guid_bytes[6..8].try_into().unwrap()),
        data4: guid_bytes[8..16].try_into().unwrap(),
    };
    let mut staged = [0u8; SIP_DISPATCH_SIZE];
    staged[0..4].copy_from_slice(&cb_size_bytes);
    if super::CryptSIPLoad(&guid, dw_flags, staged.as_mut_ptr().cast()) == FALSE {
        return FALSE;
    }
    // Preserve caller's cbSize (+0x00) and padding (+0x04), writing hSIP..pfRemove (+0x08..+0x38).
    if Guest::new(p_sip_dispatch).write(8, &staged[8..]).is_err() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn I_CryptGetDefaultCryptProvForEncrypt(
    ai_pub_key: u32,
    ai_encrypt: u32,
    dw_bit_len: u32,
) -> usize {
    let (prov_type, prov_name): (u32, Option<&'static str>) =
        if matches!(ai_pub_key, CALG_DH_SF | CALG_DH_EPHEM) {
            (PROV_DSS_DH, None)
        } else {
            let eff_bits = if dw_bit_len == 0 && matches!(ai_encrypt, CALG_RC2 | CALG_RC4) {
                40
            } else {
                dw_bit_len
            };
            if ai_encrypt == 0 || default_rsa_aes_supports_encrypt(ai_encrypt, eff_bits) {
                (PROV_RSA_AES, Some(PROV_NAME_RSA_AES))
            } else {
                match ai_encrypt {
                    CALG_DES | CALG_3DES | CALG_3DES_112 => {
                        (PROV_RSA_FULL, Some(PROV_NAME_ENHANCED))
                    }
                    CALG_RC2 | CALG_RC4 => {
                        if dw_bit_len > 40 {
                            (PROV_RSA_FULL, Some(PROV_NAME_ENHANCED))
                        } else {
                            (PROV_RSA_FULL, Some(PROV_NAME_BASE))
                        }
                    }
                    _ => (PROV_RSA_AES, Some(PROV_NAME_RSA_AES)),
                }
            }
        };

    let saved_error = last_error();
    let wide_name = prov_name.map(to_wide_z);
    let name_ptr = wide_name.as_ref().map_or(null(), |w| w.as_ptr());
    let mut handle = 0usize;
    if advapi32::CryptAcquireContextW(
        &mut handle,
        null(),
        name_ptr,
        prov_type,
        CRYPT_VERIFYCONTEXT,
    ) == FALSE
    {
        return 0;
    }
    set_last_error(saved_error);
    handle
}

pub unsafe extern "win64" fn I_CryptCreateLruCache(
    p_para: *const c_void,
    ph_cache: *mut HANDLE,
) -> BOOL {
    if Guest::new(ph_cache)
        .span(size_of::<HANDLE>(), true)
        .is_err()
    {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if Guest::new(ph_cache)
        .write(0, &0usize.to_le_bytes())
        .is_err()
    {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let para = match read_cache_para(p_para) {
        Ok(p) => p,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let mut buckets = Vec::new();
    if buckets.try_reserve_exact(para.c_buckets as usize).is_err() {
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    }
    buckets.resize_with(para.c_buckets as usize, VecDeque::new);

    let handle = {
        let mut store = lru_store().lock().unwrap();
        let Some(h) = store.alloc_cache_handle() else {
            set_last_error(E_OUTOFMEMORY as u32);
            return FALSE;
        };
        store.caches.insert(
            h,
            LruCacheState {
                para,
                buckets,
                total_entries: 0,
                touch_count: 0,
            },
        );
        h
    };
    if Guest::new(ph_cache)
        .write(0, &handle.to_le_bytes())
        .is_err()
    {
        lru_store().lock().unwrap().caches.remove(&handle);
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn I_CryptCreateLruEntry(
    h_cache: HANDLE,
    p_identifier: *const c_void,
    pv_data: *mut c_void,
    ph_entry: *mut HANDLE,
) -> BOOL {
    if Guest::new(ph_entry)
        .span(size_of::<HANDLE>(), true)
        .is_err()
    {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let (cb_data, pb_data, id_bytes) = match read_identifier_blob(p_identifier) {
        Ok(v) => v,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let para = {
        let store = lru_store().lock().unwrap();
        let Some(cache) = store.caches.get(&(h_cache as usize)) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        };
        cache.para
    };
    if !valid_callback(para.pfn_hash) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let hash = crate::call_guest8(para.pfn_hash, p_identifier as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
    let bucket_idx = (hash % para.c_buckets) as usize;
    let identifier = if (para.dw_flags & CRYPT_LRU_CACHE_NO_COPY_IDENTIFIER) != 0 {
        EntryIdentifier::Borrowed { pb_data, cb_data }
    } else {
        EntryIdentifier::Owned(id_bytes)
    };

    let entry_handle = {
        let mut store = lru_store().lock().unwrap();
        // Verify cache still exists after reentrant pfnHash callback.
        if !store.caches.contains_key(&(h_cache as usize)) {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        }
        let Some(h) = store.alloc_entry_handle() else {
            set_last_error(E_OUTOFMEMORY as u32);
            return FALSE;
        };
        store.entries.insert(
            h,
            LruEntryState {
                ref_count: 1,
                cache_handle: h_cache as usize,
                bucket_idx,
                identifier,
                pv_data: pv_data as usize,
                pfn_free: para.pfn_free,
                touch: 0,
                inserted: false,
            },
        );
        h
    };
    if Guest::new(ph_entry)
        .write(0, &entry_handle.to_le_bytes())
        .is_err()
    {
        lru_store().lock().unwrap().entries.remove(&entry_handle);
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn I_CryptInsertLruEntry(
    h_entry: HANDLE,
    pv_removal_context: *mut c_void,
) {
    if h_entry.is_null() {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return;
    }
    let callbacks = {
        let mut store = lru_store().lock().unwrap();
        let entry_key = h_entry as usize;
        let (cache_handle, bucket_idx) = match store.entries.get(&entry_key) {
            None => {
                set_last_error(err::ERROR_INVALID_HANDLE);
                return;
            }
            Some(entry) if entry.inserted => {
                set_last_error(err::ERROR_INVALID_PARAMETER);
                return;
            }
            Some(entry) => (entry.cache_handle, entry.bucket_idx),
        };

        let Some(cache_meta) = store.caches.get(&cache_handle).map(|c| {
            (
                c.para.c_max_entries,
                c.para.pfn_on_removal,
                c.total_entries,
                bucket_idx < c.buckets.len(),
            )
        }) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return;
        };
        let (c_max_entries, pfn_on_removal, total_entries, bucket_ok) = cache_meta;
        if !bucket_ok {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return;
        }

        let mut pending = Vec::new();
        if c_max_entries != 0 && total_entries >= c_max_entries {
            // Find globally least-recently-used entry (strictly smallest touch counter).
            let mut oldest: Option<(usize, usize, u32)> = None;
            if let Some(cache) = store.caches.get(&cache_handle) {
                for (b_idx, bucket) in cache.buckets.iter().enumerate() {
                    for &candidate in bucket {
                        if let Some(ce) = store.entries.get(&candidate) {
                            if oldest.map_or(true, |(_, _, min_t)| ce.touch < min_t) {
                                oldest = Some((b_idx, candidate, ce.touch));
                            }
                        }
                    }
                }
            }
            if let Some((evict_bucket, victim_handle, _)) = oldest {
                if let Some(cache) = store.caches.get_mut(&cache_handle) {
                    if let Some(pos) = cache.buckets[evict_bucket]
                        .iter()
                        .position(|&h| h == victim_handle)
                    {
                        cache.buckets[evict_bucket].remove(pos);
                        cache.total_entries = cache.total_entries.saturating_sub(1);
                    }
                }
                if let Some(victim) = store.entries.get_mut(&victim_handle) {
                    victim.inserted = false;
                    let pv_data = victim.pv_data;
                    let pfn_free = victim.pfn_free;
                    if pfn_on_removal != 0 {
                        pending.push(PendingCallback::OnRemoval {
                            pfn: pfn_on_removal,
                            pv_data,
                            pv_context: pv_removal_context as usize,
                        });
                    }
                    victim.ref_count = victim.ref_count.saturating_sub(1);
                    if victim.ref_count == 0 {
                        store.entries.remove(&victim_handle);
                        if pfn_free != 0 {
                            pending.push(PendingCallback::Free {
                                pfn: pfn_free,
                                pv_data,
                            });
                        }
                    }
                }
            }
        }

        let new_touch = {
            let cache = store.caches.get_mut(&cache_handle).unwrap();
            cache.buckets[bucket_idx].push_front(entry_key);
            cache.touch_count = cache.touch_count.wrapping_add(1);
            cache.total_entries = cache.total_entries.saturating_add(1);
            cache.touch_count
        };
        if let Some(entry) = store.entries.get_mut(&entry_key) {
            entry.ref_count = entry.ref_count.saturating_add(1);
            entry.touch = new_touch;
            entry.inserted = true;
        }
        pending
    };
    invoke_callbacks(callbacks);
}

pub unsafe extern "win64" fn I_CryptReleaseLruEntry(h_entry: HANDLE) {
    if h_entry.is_null() {
        return;
    }
    let free_cb = {
        let mut store = lru_store().lock().unwrap();
        let entry_key = h_entry as usize;
        let Some(entry) = store.entries.get_mut(&entry_key) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return;
        };
        entry.ref_count = entry.ref_count.saturating_sub(1);
        if entry.ref_count == 0 {
            let removed = store.entries.remove(&entry_key).unwrap();
            if removed.inserted {
                if let Some(cache) = store.caches.get_mut(&removed.cache_handle) {
                    if let Some(bucket) = cache.buckets.get_mut(removed.bucket_idx) {
                        if let Some(pos) = bucket.iter().position(|&h| h == entry_key) {
                            bucket.remove(pos);
                            cache.total_entries = cache.total_entries.saturating_sub(1);
                        }
                    }
                }
            }
            if removed.pfn_free != 0 {
                Some(PendingCallback::Free {
                    pfn: removed.pfn_free,
                    pv_data: removed.pv_data,
                })
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some(cb) = free_cb {
        invoke_callbacks(vec![cb]);
    }
}

pub unsafe extern "win64" fn I_CryptFindLruEntry(
    h_cache: HANDLE,
    p_identifier: *const c_void,
) -> HANDLE {
    match find_lru_entry_impl(h_cache, p_identifier, false) {
        Some((entry_handle, _)) => entry_handle as HANDLE,
        None => null_mut(),
    }
}

pub unsafe extern "win64" fn I_CryptFindLruEntryData(
    h_cache: HANDLE,
    p_identifier: *const c_void,
    ph_entry: *mut HANDLE,
) -> *mut c_void {
    if Guest::new(ph_entry)
        .span(size_of::<HANDLE>(), true)
        .is_err()
    {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if Guest::new(ph_entry)
        .write(0, &0usize.to_le_bytes())
        .is_err()
    {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some((entry_handle, pv_data)) = find_lru_entry_impl(h_cache, p_identifier, true) else {
        return null_mut();
    };
    if Guest::new(ph_entry)
        .write(0, &entry_handle.to_le_bytes())
        .is_err()
    {
        I_CryptReleaseLruEntry(entry_handle as HANDLE);
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    pv_data as *mut c_void
}

pub unsafe extern "win64" fn I_CryptFlushLruCache(
    h_cache: HANDLE,
    dw_flags: u32,
    pv_removal_context: *mut c_void,
) -> u32 {
    let callbacks = {
        let mut store = lru_store().lock().unwrap();
        let cache_key = h_cache as usize;
        let Some(cache) = store.caches.get_mut(&cache_key) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return 0;
        };
        let pfn_on_removal = cache.para.pfn_on_removal;
        let c_buckets = cache.buckets.len();
        let taken = std::mem::replace(
            &mut cache.buckets,
            (0..c_buckets).map(|_| VecDeque::new()).collect(),
        );
        cache.total_entries = 0;
        let call_on_removal = (dw_flags & CRYPT_LRU_CACHE_NO_ON_REMOVAL_FLAG) == 0;
        drain_cache_entries(
            &mut store,
            taken,
            pfn_on_removal,
            call_on_removal,
            pv_removal_context as usize,
        )
    };
    invoke_callbacks(callbacks);
    0
}

pub unsafe extern "win64" fn I_CryptFreeLruCache(
    h_cache: HANDLE,
    dw_flags: u32,
    pv_removal_context: *mut c_void,
) -> HANDLE {
    if h_cache.is_null() {
        return null_mut();
    }
    let callbacks = {
        let mut store = lru_store().lock().unwrap();
        let Some(cache) = store.caches.remove(&(h_cache as usize)) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return null_mut();
        };
        let (call_on_removal, removal_ctx) = if dw_flags != 0 {
            (
                (dw_flags & CRYPT_LRU_CACHE_NO_ON_REMOVAL_FLAG) == 0,
                pv_removal_context as usize,
            )
        } else {
            (true, 0)
        };
        drain_cache_entries(
            &mut store,
            cache.buckets,
            cache.para.pfn_on_removal,
            call_on_removal,
            removal_ctx,
        )
    };
    invoke_callbacks(callbacks);
    h_cache
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::sip::{Subject, UNKNOWN};
    use std::sync::Mutex as StdMutex;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TestBlob {
        cb_data: u32,
        _pad: u32,
        pb_data: *const u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TestLruPara {
        dw_flags: u32,
        _pad: u32,
        pfn_free: usize,
        pfn_hash: usize,
        pfn_on_removal: usize,
        c_buckets: u32,
        c_max_entries: u32,
    }

    const _: () = assert!(size_of::<TestBlob>() == CRYPT_DATA_BLOB_SIZE);
    const _: () = assert!(size_of::<TestLruPara>() == CRYPT_LRU_CACHE_PARA_SIZE);

    fn log_events() -> &'static StdMutex<Vec<(&'static str, usize, usize)>> {
        static EVENTS: OnceLock<StdMutex<Vec<(&'static str, usize, usize)>>> = OnceLock::new();
        EVENTS.get_or_init(|| StdMutex::new(Vec::new()))
    }

    fn test_lock() -> &'static StdMutex<()> {
        static LOCK: OnceLock<StdMutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| StdMutex::new(()))
    }

    unsafe extern "win64" fn test_hash_cb(p_id: *const TestBlob) -> u32 {
        let blob = std::ptr::read_unaligned(p_id);
        let mut h = 2166136261u32;
        if blob.cb_data > 0 && !blob.pb_data.is_null() {
            for i in 0..blob.cb_data as usize {
                let b = std::ptr::read_unaligned(blob.pb_data.add(i));
                h ^= u32::from(b);
                h = h.wrapping_mul(16777619);
            }
        }
        h
    }

    unsafe extern "win64" fn test_free_cb(pv_data: *mut c_void) {
        log_events()
            .lock()
            .unwrap()
            .push(("free", pv_data as usize, 0));
    }

    unsafe extern "win64" fn test_removal_cb(pv_data: *mut c_void, pv_ctx: *mut c_void) {
        log_events()
            .lock()
            .unwrap()
            .push(("remove", pv_data as usize, pv_ctx as usize));
    }

    unsafe extern "win64" fn test_reentrant_removal_cb(pv_data: *mut c_void, pv_ctx: *mut c_void) {
        log_events()
            .lock()
            .unwrap()
            .push(("reenter_remove", pv_data as usize, pv_ctx as usize));
        // Reentrantly probe the cache passed via pv_ctx to prove no lock is held.
        if !pv_ctx.is_null() {
            let key = b"probe-reenter";
            let blob = TestBlob {
                cb_data: key.len() as u32,
                _pad: 0,
                pb_data: key.as_ptr(),
            };
            let found = I_CryptFindLruEntry(pv_ctx as HANDLE, (&blob as *const TestBlob).cast());
            if !found.is_null() {
                I_CryptReleaseLruEntry(found);
            }
        }
    }

    #[test]
    fn retail50_crypt32_exports_registered_and_not_wine_stubs() {
        for (name, expected) in [
            ("CryptLoadSip", CryptLoadSip as *const ()),
            (
                "I_CryptGetDefaultCryptProvForEncrypt",
                I_CryptGetDefaultCryptProvForEncrypt as *const (),
            ),
            ("I_CryptInsertLruEntry", I_CryptInsertLruEntry as *const ()),
            (
                "I_CryptReleaseLruEntry",
                I_CryptReleaseLruEntry as *const (),
            ),
        ] {
            let ptr = crate::lookup("crypt32.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }
    }

    #[test]
    fn crypt_load_sip_matches_crypt_sip_load_and_checks_unaligned_memory() {
        unsafe {
            for subject in [Subject::Image, Subject::Cabinet, Subject::Catalog] {
                let guid = subject.guid();
                let mut guid_unaligned = [0x5Au8; 18];
                std::ptr::write_unaligned(guid_unaligned.as_mut_ptr().add(1).cast::<GUID>(), guid);

                let mut disp_load = [0xA5u8; 58];
                let disp_ptr = disp_load.as_mut_ptr().add(1).cast::<c_void>();
                std::ptr::write_unaligned(disp_ptr.cast::<u32>(), 56u32);
                assert_eq!(
                    CryptLoadSip(guid_unaligned.as_ptr().add(1).cast::<GUID>(), 0, disp_ptr),
                    TRUE
                );
                assert_eq!((disp_load[0], disp_load[57]), (0xA5, 0xA5));
                assert_eq!(std::ptr::read_unaligned(disp_ptr.cast::<u32>()), 56);
                assert_eq!(
                    std::ptr::read_unaligned(disp_load.as_ptr().add(9).cast::<usize>()),
                    0
                );

                let mut disp_ref = [0u8; 56];
                std::ptr::write_unaligned(disp_ref.as_mut_ptr().cast::<u32>(), 56u32);
                assert_eq!(
                    super::super::CryptSIPLoad(&guid, 0, disp_ref.as_mut_ptr().cast()),
                    TRUE
                );
                assert_eq!(&disp_load[9..57], &disp_ref[8..56]);
            }

            // cbSize == 0 is accepted and preserved.
            let pe_guid = Subject::Image.guid();
            let mut disp0 = [0xCCu8; 56];
            std::ptr::write_unaligned(disp0.as_mut_ptr().cast::<u32>(), 0u32);
            assert_eq!(CryptLoadSip(&pe_guid, 0, disp0.as_mut_ptr().cast()), TRUE);
            assert_eq!(std::ptr::read_unaligned(disp0.as_ptr().cast::<u32>()), 0);
            assert_eq!(
                std::ptr::read_unaligned(disp0.as_ptr().add(8).cast::<usize>()),
                0
            );

            // Unknown GUID leaves output untouched and sets TRUST_E_SUBJECT_FORM_UNKNOWN.
            let mut unknown_guid = pe_guid;
            unknown_guid.data1 ^= 0x1234_5678;
            let saved = disp0;
            assert_eq!(
                CryptLoadSip(&unknown_guid, 0, disp0.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(last_error(), UNKNOWN);
            assert_eq!(disp0, saved);

            // Invalid flags, small cbSize, null/unmapped pointers fail with ERROR_INVALID_PARAMETER.
            assert_eq!(CryptLoadSip(&pe_guid, 1, disp0.as_mut_ptr().cast()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CryptLoadSip(null(), 0, disp0.as_mut_ptr().cast()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CryptLoadSip(&pe_guid, 0, null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            std::ptr::write_unaligned(disp0.as_mut_ptr().cast::<u32>(), 55u32);
            assert_eq!(CryptLoadSip(&pe_guid, 0, disp0.as_mut_ptr().cast()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn default_crypt_prov_for_encrypt_selects_and_encrypts_across_providers() {
        unsafe {
            let cases: &[(u32, u32, u32, u32, &str)] = &[
                (0xA400, CALG_AES_256, 256, PROV_RSA_AES, PROV_NAME_RSA_AES),
                (0xA400, CALG_AES_128, 0, PROV_RSA_AES, PROV_NAME_RSA_AES),
                (0xA400, CALG_3DES, 168, PROV_RSA_AES, PROV_NAME_RSA_AES),
                (0xA400, CALG_3DES, 192, PROV_RSA_FULL, PROV_NAME_ENHANCED),
                (0xA400, CALG_DES, 64, PROV_RSA_FULL, PROV_NAME_ENHANCED),
                (0xA400, CALG_RC2, 0, PROV_RSA_AES, PROV_NAME_RSA_AES),
                (0xA400, CALG_RC2, 32, PROV_RSA_FULL, PROV_NAME_BASE),
                (0xA400, CALG_RC4, 256, PROV_RSA_FULL, PROV_NAME_ENHANCED),
                (0, 0, 0, PROV_RSA_AES, PROV_NAME_RSA_AES),
                (
                    CALG_DH_SF,
                    CALG_3DES,
                    0,
                    PROV_DSS_DH,
                    "Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider",
                ),
                (
                    CALG_DH_EPHEM,
                    CALG_DES,
                    56,
                    PROV_DSS_DH,
                    "Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider",
                ),
            ];

            for &(pub_alg, enc_alg, bits, want_type, want_name) in cases {
                set_last_error(0x3141);
                let h = I_CryptGetDefaultCryptProvForEncrypt(pub_alg, enc_alg, bits);
                assert_ne!(h, 0, "pub={pub_alg:#x} enc={enc_alg:#x} bits={bits}");
                assert_eq!(last_error(), 0x3141);

                let mut name_buf = [0xFFu8; 128];
                let mut name_len = name_buf.len() as u32;
                assert_eq!(
                    advapi32::CryptGetProvParam(h, 4, name_buf.as_mut_ptr(), &mut name_len, 0),
                    TRUE
                );
                let mut expected_name = want_name.as_bytes().to_vec();
                expected_name.push(0);
                assert_eq!(&name_buf[..name_len as usize], expected_name.as_slice());

                let mut ptype = 0u32;
                let mut ptype_len = 4u32;
                assert_eq!(
                    advapi32::CryptGetProvParam(
                        h,
                        16,
                        (&mut ptype as *mut u32).cast(),
                        &mut ptype_len,
                        0
                    ),
                    TRUE
                );
                assert_eq!((ptype_len, ptype), (4, want_type));

                // Perform a genuine symmetric encrypt/decrypt round-trip on the acquired CSP.
                let sym = if enc_alg == 0 { CALG_AES_128 } else { enc_alg };
                let mut key = 0usize;
                assert_eq!(advapi32::CryptGenKey(h, sym, 0, &mut key), TRUE);
                assert_ne!(key, 0);
                let plain = b"crypt32 retail50 encrypt test";
                let mut buf = [0u8; 64];
                buf[..plain.len()].copy_from_slice(plain);
                let mut data_len = plain.len() as u32;
                assert_eq!(
                    advapi32::CryptEncrypt(
                        key,
                        0,
                        TRUE,
                        0,
                        buf.as_mut_ptr(),
                        &mut data_len,
                        buf.len() as u32,
                    ),
                    TRUE
                );
                assert_ne!(&buf[..plain.len()], plain);
                assert_eq!(
                    advapi32::CryptDecrypt(key, 0, TRUE, 0, buf.as_mut_ptr(), &mut data_len),
                    TRUE
                );
                assert_eq!(&buf[..data_len as usize], plain);
                assert_eq!(advapi32::CryptDestroyKey(key), TRUE);
                assert_eq!(advapi32::CryptReleaseContext(h, 0), TRUE);
            }
        }
    }

    #[test]
    fn lru_cache_lifecycle_eviction_refcounts_and_unaligned_access() {
        let _guard = test_lock().lock().unwrap();
        log_events().lock().unwrap().clear();

        unsafe {
            let para = TestLruPara {
                dw_flags: 0,
                _pad: 0,
                pfn_free: test_free_cb as *const () as usize,
                pfn_hash: test_hash_cb as *const () as usize,
                pfn_on_removal: test_removal_cb as *const () as usize,
                c_buckets: 7,
                c_max_entries: 2,
            };

            // Unaligned para & out handle with guard bytes.
            let mut para_buf = [0x33u8; CRYPT_LRU_CACHE_PARA_SIZE + 2];
            std::ptr::write_unaligned(para_buf.as_mut_ptr().add(1).cast::<TestLruPara>(), para);
            let mut handle_buf = [0x77u8; size_of::<HANDLE>() + 2];
            assert_eq!(
                I_CryptCreateLruCache(
                    para_buf.as_ptr().add(1).cast(),
                    handle_buf.as_mut_ptr().add(1).cast(),
                ),
                TRUE
            );
            assert_eq!(
                (handle_buf[0], handle_buf[size_of::<HANDLE>() + 1]),
                (0x77, 0x77)
            );
            let cache: HANDLE =
                std::ptr::read_unaligned(handle_buf.as_ptr().add(1).cast::<HANDLE>());
            assert!(!cache.is_null());

            // Uninserted entry releases immediately on I_CryptReleaseLruEntry.
            let k0 = *b"orphan-key";
            let b0 = TestBlob {
                cb_data: k0.len() as u32,
                _pad: 0,
                pb_data: k0.as_ptr(),
            };
            let mut e0: HANDLE = null_mut();
            assert_eq!(
                I_CryptCreateLruEntry(
                    cache,
                    (&b0 as *const TestBlob).cast(),
                    0x1000 as *mut c_void,
                    &mut e0
                ),
                TRUE
            );
            assert!(!e0.is_null());
            set_last_error(0x2222);
            I_CryptReleaseLruEntry(e0);
            assert_eq!(last_error(), 0x2222);
            assert_eq!(
                log_events().lock().unwrap().as_slice(),
                &[("free", 0x1000, 0)]
            );
            // Second release fails cleanly without double-free.
            I_CryptReleaseLruEntry(e0);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(log_events().lock().unwrap().len(), 1);
            log_events().lock().unwrap().clear();

            // Copied identifier mode: mutating caller buffer after CreateLruEntry keeps original key.
            let mut k1 = *b"alpha";
            let b1_orig = TestBlob {
                cb_data: k1.len() as u32,
                _pad: 0,
                pb_data: k1.as_ptr(),
            };
            let mut e1_buf = [0x99u8; size_of::<HANDLE>() + 2];
            assert_eq!(
                I_CryptCreateLruEntry(
                    cache,
                    (&b1_orig as *const TestBlob).cast(),
                    0x2001 as *mut c_void,
                    e1_buf.as_mut_ptr().add(1).cast(),
                ),
                TRUE
            );
            assert_eq!((e1_buf[0], e1_buf[size_of::<HANDLE>() + 1]), (0x99, 0x99));
            let e1: HANDLE = std::ptr::read_unaligned(e1_buf.as_ptr().add(1).cast());
            k1.copy_from_slice(b"ZZZZZ");
            I_CryptInsertLruEntry(e1, null_mut());
            // Double insert is rejected without corrupting bucket or refcount.
            I_CryptInsertLruEntry(e1, null_mut());
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            I_CryptReleaseLruEntry(e1); // cache still owns 1 ref
            assert!(log_events().lock().unwrap().is_empty());

            // Insert entry 2 ("beta"), release caller ref.
            let k2 = *b"beta!";
            let b2 = TestBlob {
                cb_data: k2.len() as u32,
                _pad: 0,
                pb_data: k2.as_ptr(),
            };
            let mut e2: HANDLE = null_mut();
            assert_eq!(
                I_CryptCreateLruEntry(
                    cache,
                    (&b2 as *const TestBlob).cast(),
                    0x2002 as *mut c_void,
                    &mut e2
                ),
                TRUE
            );
            I_CryptInsertLruEntry(e2, null_mut());
            I_CryptReleaseLruEntry(e2);

            // Touch entry 1 ("alpha") via I_CryptFindLruEntryData so entry 2 becomes oldest.
            let alpha_literal = *b"alpha";
            let b1_lookup = TestBlob {
                cb_data: alpha_literal.len() as u32,
                _pad: 0,
                pb_data: alpha_literal.as_ptr(),
            };
            let mut found_e1: HANDLE = null_mut();
            let found_data = I_CryptFindLruEntryData(
                cache,
                (&b1_lookup as *const TestBlob).cast(),
                &mut found_e1,
            );
            assert_eq!(found_data as usize, 0x2001);
            assert_eq!(found_e1, e1);
            I_CryptReleaseLruEntry(found_e1);

            // Insert entry 3 ("gamma") with cMaxEntries = 2 -> evicts e2 (0x2002) with context 0xCAFE!
            let k3 = *b"gamma";
            let b3 = TestBlob {
                cb_data: k3.len() as u32,
                _pad: 0,
                pb_data: k3.as_ptr(),
            };
            let mut e3: HANDLE = null_mut();
            assert_eq!(
                I_CryptCreateLruEntry(
                    cache,
                    (&b3 as *const TestBlob).cast(),
                    0x2003 as *mut c_void,
                    &mut e3
                ),
                TRUE
            );
            I_CryptInsertLruEntry(e3, 0xCAFE as *mut c_void);
            assert_eq!(
                log_events().lock().unwrap().as_slice(),
                &[("remove", 0x2002, 0xCAFE), ("free", 0x2002, 0)]
            );
            log_events().lock().unwrap().clear();
            // e2 is gone; e1 and e3 are present.
            assert!(I_CryptFindLruEntry(cache, (&b2 as *const TestBlob).cast()).is_null());
            let f1 = I_CryptFindLruEntry(cache, (&b1_lookup as *const TestBlob).cast());
            assert_eq!(f1, e1);
            I_CryptReleaseLruEntry(f1);

            // Keep caller's ref on e3 across I_CryptFreeLruCache(cache, 0, ...):
            // e1 gets remove(NULL) + free; e3 gets remove(NULL) only until caller releases e3!
            assert_eq!(I_CryptFreeLruCache(cache, 0, 0xBEEF as *mut c_void), cache);
            {
                let ev = log_events().lock().unwrap();
                assert!(ev.contains(&("remove", 0x2001, 0)));
                assert!(ev.contains(&("free", 0x2001, 0)));
                assert!(ev.contains(&("remove", 0x2003, 0)));
                assert!(!ev.iter().any(|&(kind, d, _)| kind == "free" && d == 0x2003));
            }
            log_events().lock().unwrap().clear();

            // Orphaned e3 cannot be re-inserted into freed cache, and final release invokes pfnFree.
            I_CryptInsertLruEntry(e3, null_mut());
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            I_CryptReleaseLruEntry(e3);
            assert_eq!(
                log_events().lock().unwrap().as_slice(),
                &[("free", 0x2003, 0)]
            );
            assert!(I_CryptFreeLruCache(cache, 0, null_mut()).is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn lru_cache_reentrant_callback_flags_and_validation_guards() {
        let _guard = test_lock().lock().unwrap();
        log_events().lock().unwrap().clear();

        unsafe {
            // Non-executable data pointer rejected for pfnHash, pfnFree, pfnOnRemoval.
            let data_slot = [0xC3u8; 16];
            let mut out = 0x1234 as HANDLE;
            let bad_hash = TestLruPara {
                dw_flags: 0,
                _pad: 0,
                pfn_free: 0,
                pfn_hash: data_slot.as_ptr() as usize,
                pfn_on_removal: 0,
                c_buckets: 4,
                c_max_entries: 0,
            };
            assert_eq!(
                I_CryptCreateLruCache((&bad_hash as *const TestLruPara).cast(), &mut out),
                FALSE
            );
            assert!(out.is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            let zero_buckets = TestLruPara {
                dw_flags: 0,
                _pad: 0,
                pfn_free: 0,
                pfn_hash: test_hash_cb as *const () as usize,
                pfn_on_removal: 0,
                c_buckets: 0,
                c_max_entries: 0,
            };
            assert_eq!(
                I_CryptCreateLruCache((&zero_buckets as *const TestLruPara).cast(), &mut out),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            let bad_flags = TestLruPara {
                dw_flags: 0x8000,
                _pad: 0,
                pfn_free: 0,
                pfn_hash: test_hash_cb as *const () as usize,
                pfn_on_removal: 0,
                c_buckets: 4,
                c_max_entries: 0,
            };
            assert_eq!(
                I_CryptCreateLruCache((&bad_flags as *const TestLruPara).cast(), &mut out),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // NO_COPY_IDENTIFIER + reentrant pfnOnRemoval + NO_ON_REMOVAL_FLAG (0x4).
            let para = TestLruPara {
                dw_flags: CRYPT_LRU_CACHE_NO_SERIALIZE | CRYPT_LRU_CACHE_NO_COPY_IDENTIFIER,
                _pad: 0,
                pfn_free: test_free_cb as *const () as usize,
                pfn_hash: test_hash_cb as *const () as usize,
                pfn_on_removal: test_reentrant_removal_cb as *const () as usize,
                c_buckets: 5,
                c_max_entries: 0,
            };
            let mut cache: HANDLE = null_mut();
            assert_eq!(
                I_CryptCreateLruCache((&para as *const TestLruPara).cast(), &mut cache),
                TRUE
            );
            let k1 = b"borrowed-key-1";
            let b1 = TestBlob {
                cb_data: k1.len() as u32,
                _pad: 0,
                pb_data: k1.as_ptr(),
            };
            let mut e1: HANDLE = null_mut();
            assert_eq!(
                I_CryptCreateLruEntry(
                    cache,
                    (&b1 as *const TestBlob).cast(),
                    0x5001 as *mut c_void,
                    &mut e1
                ),
                TRUE
            );
            I_CryptInsertLruEntry(e1, null_mut());
            I_CryptReleaseLruEntry(e1);

            // Flush with dwFlags = 0 invokes reentrant pfnOnRemoval(0x5001, cache) then pfnFree(0x5001).
            assert_eq!(I_CryptFlushLruCache(cache, 0, cache), 0);
            assert_eq!(
                log_events().lock().unwrap().as_slice(),
                &[
                    ("reenter_remove", 0x5001, cache as usize),
                    ("free", 0x5001, 0),
                ]
            );
            log_events().lock().unwrap().clear();

            // Re-insert and free with CRYPT_LRU_CACHE_NO_ON_REMOVAL_FLAG (0x4): skips pfnOnRemoval, runs pfnFree.
            let mut e2: HANDLE = null_mut();
            assert_eq!(
                I_CryptCreateLruEntry(
                    cache,
                    (&b1 as *const TestBlob).cast(),
                    0x5002 as *mut c_void,
                    &mut e2
                ),
                TRUE
            );
            I_CryptInsertLruEntry(e2, null_mut());
            I_CryptReleaseLruEntry(e2);
            assert_eq!(
                I_CryptFreeLruCache(
                    cache,
                    CRYPT_LRU_CACHE_NO_ON_REMOVAL_FLAG,
                    0x9999 as *mut c_void
                ),
                cache
            );
            assert_eq!(
                log_events().lock().unwrap().as_slice(),
                &[("free", 0x5002, 0)]
            );
            log_events().lock().unwrap().clear();

            // Free with dwFlags = 1 (non-zero, bit 0x4 clear) forwards caller's pvRemovalContext.
            let mut cache2: HANDLE = null_mut();
            let para2 = TestLruPara {
                dw_flags: 0,
                _pad: 0,
                pfn_free: 0,
                pfn_hash: test_hash_cb as *const () as usize,
                pfn_on_removal: test_removal_cb as *const () as usize,
                c_buckets: 3,
                c_max_entries: 0,
            };
            assert_eq!(
                I_CryptCreateLruCache((&para2 as *const TestLruPara).cast(), &mut cache2),
                TRUE
            );
            let mut e3: HANDLE = null_mut();
            assert_eq!(
                I_CryptCreateLruEntry(
                    cache2,
                    (&b1 as *const TestBlob).cast(),
                    0x5003 as *mut c_void,
                    &mut e3,
                ),
                TRUE
            );
            I_CryptInsertLruEntry(e3, null_mut());
            I_CryptReleaseLruEntry(e3);
            assert_eq!(
                I_CryptFreeLruCache(cache2, 1, 0x7788 as *mut c_void),
                cache2
            );
            assert_eq!(
                log_events().lock().unwrap().as_slice(),
                &[("remove", 0x5003, 0x7788)]
            );
        }
    }
}
