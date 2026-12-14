//! Process-local `IMFNetCredentialCache` and `IMFNetCredential` for `mf.dll`.
//!
//! Interface contracts follow Microsoft Media Foundation SDK `mfidl.h`
//! (`MFCreateCredentialCache`, `IMFNetCredentialCache`, `IMFNetCredential`,
//! `MFNetAuthenticationFlags`, `MFNetCredentialRequirements`,
//! `MFNetCredentialOptions`) and Wine 12.0-rc2 `include/mfplay.idl`.
//!
//! Strictly guest-local in-memory cache: never reads or writes host credentials,
//! OS keychains, Windows Credential Manager, or DPAPI encryption keys.

use std::ffi::c_void;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_release, guid, qi_helper,
    register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::mfplat::MF_E_NOT_FOUND;
use crate::strings::wide_vec_unaligned;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, HRESULT, S_OK, TRUE,
};

pub(super) const IID_IMFNetCredential: Guid = guid("5b87ef6a-7ed8-434f-ba0e-184fac1628d1");
pub(super) const IID_IMFNetCredentialCache: Guid = guid("5b87ef6c-7ed8-434f-ba0e-184fac1628d1");

// MFNetAuthenticationFlags (mfidl.h)
const MFNET_AUTHENTICATION_PROXY: u32 = 0x1;
const MFNET_AUTHENTICATION_CLEAR_TEXT: u32 = 0x2;
const MFNET_AUTHENTICATION_LOGGED_ON_USER: u32 = 0x4;

// MFNetCredentialRequirements (mfidl.h)
const REQUIRE_PROMPT: u32 = 0x1;
const REQUIRE_SAVE_SELECTED: u32 = 0x2;

// MFNetCredentialOptions (mfidl.h)
const MFNET_CREDENTIAL_SAVE: u32 = 0x1;
const MFNET_CREDENTIAL_DONT_CACHE: u32 = 0x2;
const MFNET_CREDENTIAL_ALLOW_CLEAR_TEXT: u32 = 0x4;
const MFNET_CREDENTIAL_VALID_OPTIONS: u32 =
    MFNET_CREDENTIAL_SAVE | MFNET_CREDENTIAL_DONT_CACHE | MFNET_CREDENTIAL_ALLOW_CLEAR_TEXT;

// HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER)
const HRESULT_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as HRESULT;

struct SecretBuffer {
    bytes: Vec<u8>,
    encrypted: bool,
}

impl SecretBuffer {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            encrypted: false,
        }
    }

    fn zeroize(&mut self) {
        for b in &mut self.bytes {
            *b = 0;
        }
        self.bytes.clear();
    }

    fn replace(&mut self, data: Vec<u8>, encrypted: bool) {
        self.zeroize();
        self.bytes = data;
        self.encrypted = encrypted;
    }
}

impl Drop for SecretBuffer {
    fn drop(&mut self) {
        self.zeroize();
    }
}

struct NetCredentialState {
    user: SecretBuffer,
    password: SecretBuffer,
    logged_on_user: bool,
}

type NetCredentialInner = Mutex<NetCredentialState>;
type NetCredentialObj = ComObj<NetCredentialInner>;

unsafe extern "win64" fn cred_qi(
    this: *mut NetCredentialObj,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFNetCredential])
}

unsafe fn set_secret(
    this: *mut NetCredentialObj,
    pb_data: *const u8,
    cb_data: u32,
    f_data_is_encrypted: BOOL,
    is_password: bool,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pb_data.is_null() && cb_data > 0 {
        return E_POINTER;
    }
    let len = cb_data as usize;
    let mut data = Vec::new();
    if len > 0 {
        if data.try_reserve_exact(len).is_err() {
            return crate::types::E_OUTOFMEMORY;
        }
        data.resize(len, 0);
        copy_nonoverlapping(pb_data, data.as_mut_ptr(), len);
    }
    let mut st = NetCredentialObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let encrypted = f_data_is_encrypted != FALSE;
    if is_password {
        st.password.replace(data, encrypted);
    } else {
        st.user.replace(data, encrypted);
    }
    st.logged_on_user = false;
    S_OK
}

unsafe fn get_secret(
    this: *mut NetCredentialObj,
    pb_data: *mut u8,
    pcb_data: *mut u32,
    f_encrypt_data: BOOL,
    is_password: bool,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pcb_data.is_null() {
        return E_POINTER;
    }
    let st = NetCredentialObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let slot = if is_password { &st.password } else { &st.user };
    let required = slot.bytes.len();
    if required == 0 {
        pcb_data.write_unaligned(0);
        return S_OK;
    }
    let want_encrypted = f_encrypt_data != FALSE;
    if want_encrypted != slot.encrypted {
        // Converting between clear text and encrypted blobs requires host DPAPI.
        return E_NOTIMPL;
    }
    let req_u32 = required as u32;
    if pb_data.is_null() {
        pcb_data.write_unaligned(req_u32);
        return S_OK;
    }
    let cap = pcb_data.read_unaligned() as usize;
    pcb_data.write_unaligned(req_u32);
    if cap < required {
        return HRESULT_INSUFFICIENT_BUFFER;
    }
    copy_nonoverlapping(slot.bytes.as_ptr(), pb_data, required);
    S_OK
}

unsafe extern "win64" fn cred_set_user(
    this: *mut NetCredentialObj,
    pb_data: *const u8,
    cb_data: u32,
    f_data_is_encrypted: BOOL,
) -> HRESULT {
    set_secret(this, pb_data, cb_data, f_data_is_encrypted, false)
}

unsafe extern "win64" fn cred_set_password(
    this: *mut NetCredentialObj,
    pb_data: *const u8,
    cb_data: u32,
    f_data_is_encrypted: BOOL,
) -> HRESULT {
    set_secret(this, pb_data, cb_data, f_data_is_encrypted, true)
}

unsafe extern "win64" fn cred_get_user(
    this: *mut NetCredentialObj,
    pb_data: *mut u8,
    pcb_data: *mut u32,
    f_encrypt_data: BOOL,
) -> HRESULT {
    get_secret(this, pb_data, pcb_data, f_encrypt_data, false)
}

unsafe extern "win64" fn cred_get_password(
    this: *mut NetCredentialObj,
    pb_data: *mut u8,
    pcb_data: *mut u32,
    f_encrypt_data: BOOL,
) -> HRESULT {
    get_secret(this, pb_data, pcb_data, f_encrypt_data, true)
}

unsafe extern "win64" fn cred_logged_on_user(
    this: *mut NetCredentialObj,
    pf_logged_on_user: *mut BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pf_logged_on_user.is_null() {
        return E_POINTER;
    }
    let st = NetCredentialObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    pf_logged_on_user.write_unaligned(if st.logged_on_user { TRUE } else { FALSE });
    S_OK
}

fn cred_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            cred_qi as *const () as usize,
            com_add_ref::<NetCredentialInner> as *const () as usize,
            com_release::<NetCredentialInner> as *const () as usize,
            cred_set_user as *const () as usize,
            cred_set_password as *const () as usize,
            cred_get_user as *const () as usize,
            cred_get_password as *const () as usize,
            cred_logged_on_user as *const () as usize,
        ]
    })
}

fn create_credential(logged_on_user: bool) -> *mut c_void {
    NetCredentialObj::new(
        cred_vtable(),
        Mutex::new(NetCredentialState {
            user: SecretBuffer::new(),
            password: SecretBuffer::new(),
            logged_on_user,
        }),
    )
    .cast()
}

#[derive(Clone, PartialEq, Eq)]
struct CacheKey {
    url: String,
    realm: String,
    proxy: bool,
}

struct CacheEntry {
    key: CacheKey,
    cred: ComPtr,
    good: bool,
    options: u32,
}

type CacheInner = Mutex<Vec<CacheEntry>>;
type CacheObj = ComObj<CacheInner>;

unsafe fn canonical_unknown(obj: *mut c_void) -> Option<ComPtr> {
    if obj.is_null() {
        return None;
    }
    let mut unk: *mut c_void = null_mut();
    if com_call_qi(obj, &IID_IUnknown, &mut unk) < 0 {
        return None;
    }
    ComPtr::from_raw(unk)
}

unsafe extern "win64" fn cache_qi(
    this: *mut CacheObj,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFNetCredentialCache])
}

unsafe extern "win64" fn cache_get_credential(
    this: *mut CacheObj,
    psz_url: *const u16,
    psz_realm: *const u16,
    dw_authentication_flags: u32,
    pp_cred: *mut *mut c_void,
    pdw_requirements_flags: *mut u32,
) -> HRESULT {
    if !pp_cred.is_null() {
        write_null_out(pp_cred);
    }
    if !pdw_requirements_flags.is_null() {
        pdw_requirements_flags.write_unaligned(0);
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_cred.is_null() || pdw_requirements_flags.is_null() {
        return E_POINTER;
    }
    if psz_url.is_null() {
        return E_INVALIDARG;
    }
    let url_units = wide_vec_unaligned(psz_url);
    if url_units.is_empty() {
        return E_INVALIDARG;
    }
    let realm_units = if psz_realm.is_null() {
        Vec::new()
    } else {
        wide_vec_unaligned(psz_realm)
    };
    let key = CacheKey {
        url: String::from_utf16_lossy(&url_units).to_lowercase(),
        realm: String::from_utf16_lossy(&realm_units).to_lowercase(),
        proxy: (dw_authentication_flags & MFNET_AUTHENTICATION_PROXY) != 0,
    };

    let (cred_ptr, req_flags) = {
        let mut entries = CacheObj::inner(this)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = entries.iter().find(|e| e.key == key) {
            let mut req = 0u32;
            if !entry.good {
                req |= REQUIRE_PROMPT;
            }
            if (dw_authentication_flags & MFNET_AUTHENTICATION_CLEAR_TEXT) != 0
                && (entry.options & MFNET_CREDENTIAL_ALLOW_CLEAR_TEXT) == 0
            {
                req |= REQUIRE_PROMPT;
            }
            if (entry.options & MFNET_CREDENTIAL_SAVE) != 0 {
                req |= REQUIRE_SAVE_SELECTED;
            }
            let ptr = entry.cred.as_ptr();
            com_call_add_ref(ptr);
            (ptr, req)
        } else {
            let logged_on = (dw_authentication_flags & MFNET_AUTHENTICATION_LOGGED_ON_USER) != 0;
            let raw = create_credential(logged_on);
            // Retain one reference for the cache and return the initial reference to caller.
            let cached = ComPtr::retain(raw).expect("newly created IMFNetCredential is non-null");
            entries.push(CacheEntry {
                key,
                cred: cached,
                good: false,
                options: 0,
            });
            (raw, REQUIRE_PROMPT)
        }
    };

    pp_cred.write_unaligned(cred_ptr);
    pdw_requirements_flags.write_unaligned(req_flags);
    S_OK
}

unsafe extern "win64" fn cache_set_good(
    this: *mut CacheObj,
    p_cred: *mut c_void,
    f_good: BOOL,
) -> HRESULT {
    if this.is_null() || p_cred.is_null() {
        return E_INVALIDARG;
    }
    let Some(target) = canonical_unknown(p_cred) else {
        return E_INVALIDARG;
    };
    let mut entries = CacheObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = entries.iter_mut().find(|e| e.cred.as_ptr() == target.as_ptr()) {
        entry.good = f_good != FALSE;
        S_OK
    } else {
        MF_E_NOT_FOUND
    }
}

unsafe extern "win64" fn cache_set_user_options(
    this: *mut CacheObj,
    p_cred: *mut c_void,
    dw_options_flags: u32,
) -> HRESULT {
    if this.is_null() || p_cred.is_null() {
        return E_INVALIDARG;
    }
    if (dw_options_flags & !MFNET_CREDENTIAL_VALID_OPTIONS) != 0 {
        return E_INVALIDARG;
    }
    let Some(target) = canonical_unknown(p_cred) else {
        return E_INVALIDARG;
    };
    // Drop any evicted ComPtr outside the cache mutex.
    let evicted: Option<ComPtr>;
    let hr = {
        let mut entries = CacheObj::inner(this)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = entries.iter().position(|e| e.cred.as_ptr() == target.as_ptr()) {
            if (dw_options_flags & MFNET_CREDENTIAL_DONT_CACHE) != 0 {
                evicted = Some(entries.swap_remove(idx).cred);
            } else {
                entries[idx].options = dw_options_flags;
                evicted = None;
            }
            S_OK
        } else {
            evicted = None;
            MF_E_NOT_FOUND
        }
    };
    drop(evicted);
    hr
}

fn cache_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            cache_qi as *const () as usize,
            com_add_ref::<CacheInner> as *const () as usize,
            com_release::<CacheInner> as *const () as usize,
            cache_get_credential as *const () as usize,
            cache_set_good as *const () as usize,
            cache_set_user_options as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn MFCreateCredentialCache(pp_cache: *mut *mut c_void) -> HRESULT {
    if pp_cache.is_null() {
        return E_POINTER;
    }
    let obj = CacheObj::new(cache_vtable(), Mutex::new(Vec::new()));
    pp_cache.write_unaligned(obj.cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot, com_call_slot_raw};
    use crate::strings::to_wide_z;

    #[test]
    fn credential_cache_roundtrip_flags_eviction_and_unaligned_outputs() {
        unsafe {
            assert_eq!(MFCreateCredentialCache(null_mut()), E_POINTER);

            // Unaligned output pointer for MFCreateCredentialCache.
            let mut raw_cache = [0xCCu8; 10];
            let cache_out = raw_cache.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(MFCreateCredentialCache(cache_out), S_OK);
            assert_eq!((raw_cache[0], raw_cache[9]), (0xCC, 0xCC));
            let cache = cache_out.read_unaligned();
            assert!(!cache.is_null());

            // QI identity check.
            let mut qi_out: *mut c_void = null_mut();
            assert_eq!(com_call_qi(cache, &IID_IMFNetCredentialCache, &mut qi_out), S_OK);
            assert_eq!(qi_out, cache);
            assert_eq!(com_call_release(qi_out), 1);

            let url = to_wide_z("https://example.invalid/stream.asf");
            let realm = to_wide_z("MediaRealm");

            // Invalid/null argument handling.
            let mut cred: *mut c_void = cache;
            let mut req: u32 = 0xFFFF;
            assert_eq!(
                com_call_slot_raw(
                    cache,
                    3,
                    &[0, realm.as_ptr() as u64, 0, (&raw mut cred) as u64, (&raw mut req) as u64],
                )
                .map(|v| v as HRESULT),
                Some(E_INVALIDARG)
            );
            assert!(cred.is_null() && req == 0);
            assert_eq!(
                com_call_slot_raw(cache, 3, &[url.as_ptr() as u64, 0, 0, 0, (&raw mut req) as u64])
                    .map(|v| v as HRESULT),
                Some(E_POINTER)
            );

            // First lookup creates a new credential requiring a prompt; unaligned req output.
            let mut req_buf = [0xEEu8; 6];
            let req_unaligned = req_buf.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                com_call_slot_raw(
                    cache,
                    3,
                    &[
                        url.as_ptr() as u64,
                        realm.as_ptr() as u64,
                        MFNET_AUTHENTICATION_LOGGED_ON_USER as u64,
                        (&raw mut cred) as u64,
                        req_unaligned as u64,
                    ],
                )
                .map(|v| v as HRESULT),
                Some(S_OK)
            );
            assert!(!cred.is_null());
            assert_eq!(req_unaligned.read_unaligned(), REQUIRE_PROMPT);
            assert_eq!((req_buf[0], req_buf[5]), (0xEE, 0xEE));

            // LoggedOnUser starts TRUE when MFNET_AUTHENTICATION_LOGGED_ON_USER was requested.
            let mut logged: BOOL = FALSE;
            assert_eq!(com_call_slot(cred, 7, (&raw mut logged) as u64, 0, 0), S_OK);
            assert_eq!(logged, TRUE);

            // Empty GetUser succeeds with 0 bytes.
            let mut sz: u32 = 99;
            assert_eq!(com_call_slot(cred, 5, 0, (&raw mut sz) as u64, FALSE as u64), S_OK);
            assert_eq!(sz, 0);

            // SetUser + SetPassword clear logged_on_user and support size probe + short buffer error.
            let user_w = to_wide_z("guest-user");
            let user_bytes = user_w.len() * 2;
            assert_eq!(
                com_call_slot(cred, 3, user_w.as_ptr() as u64, user_bytes as u64, FALSE as u64),
                S_OK
            );
            let pass_w = to_wide_z("s3cr3t");
            let pass_bytes = pass_w.len() * 2;
            assert_eq!(
                com_call_slot(cred, 4, pass_w.as_ptr() as u64, pass_bytes as u64, FALSE as u64),
                S_OK
            );
            assert_eq!(com_call_slot(cred, 7, (&raw mut logged) as u64, 0, 0), S_OK);
            assert_eq!(logged, FALSE);

            // Encryption conversion mismatch honestly returns E_NOTIMPL.
            let mut probe: u32 = 0;
            assert_eq!(
                com_call_slot(cred, 5, 0, (&raw mut probe) as u64, TRUE as u64),
                E_NOTIMPL
            );

            // Two-step query: NULL buffer returns S_OK + required size; small buffer returns 0x8007007A.
            assert_eq!(
                com_call_slot(cred, 5, 0, (&raw mut probe) as u64, FALSE as u64),
                S_OK
            );
            assert_eq!(probe as usize, user_bytes);
            let mut tiny = [0u8; 4];
            let mut small_sz: u32 = 4;
            assert_eq!(
                com_call_slot(
                    cred,
                    5,
                    tiny.as_mut_ptr() as u64,
                    (&raw mut small_sz) as u64,
                    FALSE as u64
                ),
                HRESULT_INSUFFICIENT_BUFFER
            );
            assert_eq!(small_sz as usize, user_bytes);

            let mut out_buf = vec![0u8; user_bytes + 2];
            let mut out_sz = user_bytes as u32;
            assert_eq!(
                com_call_slot(
                    cred,
                    5,
                    out_buf.as_mut_ptr().add(1) as u64,
                    (&raw mut out_sz) as u64,
                    FALSE as u64
                ),
                S_OK
            );
            assert_eq!(out_sz as usize, user_bytes);
            let expected_user =
                std::slice::from_raw_parts(user_w.as_ptr().cast::<u8>(), user_bytes);
            assert_eq!(&out_buf[1..1 + user_bytes], expected_user);

            // Mark good + save + allow clear text; lookup is case-insensitive and clears REQUIRE_PROMPT.
            assert_eq!(com_call_slot(cache, 4, cred as u64, TRUE as u64, 0), S_OK);
            assert_eq!(
                com_call_slot(
                    cache,
                    5,
                    cred as u64,
                    (MFNET_CREDENTIAL_SAVE | MFNET_CREDENTIAL_ALLOW_CLEAR_TEXT) as u64,
                    0
                ),
                S_OK
            );
            // Unknown option bits fail with E_INVALIDARG.
            assert_eq!(com_call_slot(cache, 5, cred as u64, 0x80, 0), E_INVALIDARG);

            let url_upper = to_wide_z("HTTPS://EXAMPLE.INVALID/STREAM.ASF");
            let mut cached_cred: *mut c_void = null_mut();
            let mut req2: u32 = 0;
            assert_eq!(
                com_call_slot_raw(
                    cache,
                    3,
                    &[
                        url_upper.as_ptr() as u64,
                        realm.as_ptr() as u64,
                        MFNET_AUTHENTICATION_CLEAR_TEXT as u64,
                        (&raw mut cached_cred) as u64,
                        (&raw mut req2) as u64,
                    ],
                )
                .map(|v| v as HRESULT),
                Some(S_OK)
            );
            assert_eq!(cached_cred, cred);
            assert_eq!(req2, REQUIRE_SAVE_SELECTED);
            com_call_release(cached_cred);

            // MFNET_CREDENTIAL_DONT_CACHE evicts the entry from the cache.
            assert_eq!(
                com_call_slot(cache, 5, cred as u64, MFNET_CREDENTIAL_DONT_CACHE as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(cache, 4, cred as u64, TRUE as u64, 0),
                MF_E_NOT_FOUND
            );
            let mut fresh_cred: *mut c_void = null_mut();
            let mut req3: u32 = 0;
            assert_eq!(
                com_call_slot_raw(
                    cache,
                    3,
                    &[
                        url.as_ptr() as u64,
                        realm.as_ptr() as u64,
                        0,
                        (&raw mut fresh_cred) as u64,
                        (&raw mut req3) as u64,
                    ],
                )
                .map(|v| v as HRESULT),
                Some(S_OK)
            );
            assert!(!fresh_cred.is_null() && fresh_cred != cred);
            assert_eq!(req3, REQUIRE_PROMPT);

            assert_eq!(com_call_release(cred), 0);
            com_call_release(fresh_cred);
            assert_eq!(com_call_release(cache), 0);
        }
    }
}
