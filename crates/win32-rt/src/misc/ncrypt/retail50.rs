//! Guest-local `ncrypt.dll` retail implementations replacing Wine 12 exception
//! stubs in `db/wine12_exports.tsv`.
//!
//! # Factual ABI & behavior evidence (retail Windows 11 x64 `ncrypt.dll` 10.0.26100.560, `xcrun llvm-objdump -p/-d`)
//! - `NCryptNotifyChangeKey` (retail `#85`, RVA `0x1a6a0`):
//!   `(hProvider: NCRYPT_PROV_HANDLE, phEvent: *mut HANDLE, dwFlags: u32) -> SECURITY_STATUS`.
//!   Validates `hProvider` (`0x18000dd60`, magic `0x44440001`; else `NTE_INVALID_HANDLE`
//!   `0x80090026`), dispatches through the KSP vtable slot `+0xc8` (`pfnNotifyChangeKey`)
//!   passing `(provider_ctx, phEvent, dwFlags)`, and maps return codes via `0x18000dd80`.
//!   Per Windows SDK `ncrypt.h` / Microsoft Learn:
//!   - `NCRYPT_REGISTER_NOTIFY_FLAG` (`0x1`, optionally combined with `NCRYPT_MACHINE_KEY_FLAG`
//!     `0x20`) creates a waitable change-notification event handle in `*phEvent` that signals
//!     when persisted keys in the corresponding user/machine key store change.
//!   - `NCRYPT_UNREGISTER_NOTIFY_FLAG` (`0x2`, incompatible with `NCRYPT_MACHINE_KEY_FLAG`)
//!     closes an active registered notification handle and writes `INVALID_HANDLE_VALUE` to
//!     `*phEvent`.
//! - `NCryptTranslateHandle` (retail `#102`, RVA `0x10980`):
//!   `(phProvider: *mut NCRYPT_PROV_HANDLE, phKey: *mut NCRYPT_KEY_HANDLE,
//!     hLegacyProv: HCRYPTPROV, hLegacyKey: HCRYPTKEY, dwLegacyKeySpec: u32,
//!     dwFlags: u32) -> SECURITY_STATUS`.
//!   Validates `phKey != NULL` and `hLegacyProv != 0` (`NTE_INVALID_PARAMETER` `0x80090027`),
//!   `dwFlags == 0` (`NTE_BAD_FLAGS` `0x80090009`); delay-calls `CRYPTSP!CryptGetProvParam`
//!   for `PP_NAME` (`4`), `PP_KEYSET_TYPE` (`27`, mapping `CRYPT_MACHINE_KEYSET` `0x20` to
//!   `NCRYPT_MACHINE_KEY_FLAG` `0x20` when present), and `PP_CONTAINER` (`6`); opens the
//!   matching KSP via `NCryptOpenStorageProvider`; if `dwLegacyKeySpec == 0 && hLegacyKey != 0`
//!   delay-calls `CRYPTSP!CryptGetKeyParam(hLegacyKey, KP_ALGID=7, ...)` and maps
//!   `CALG_DSS_SIGN`/`CALG_RSA_SIGN` (`0x2200`/`0x2400`) -> `AT_SIGNATURE` (`2`) and
//!   `CALG_RSA_KEYX`/`CALG_DH_SF`/`CALG_DH_EPHEM` (`0xA400`/`0xAA01`/`0xAA02`) ->
//!   `AT_KEYEXCHANGE` (`1`); opens the CNG key; writes `*phProvider` only if non-NULL
//!   (otherwise releasing the temporary provider ref) and writes `*phKey` on success.
//!
//! # Reassessed & withheld `ncrypt.dll` Wine 12 exceptions (2 of 4 remain withheld)
//! - `GetKeyStorageInterface` (retail `#60`, RVA `0x1a3a0`) and `GetSChannelInterface`
//!   (retail `#61`, RVA `0x1a3a0`): both alias the 6-byte failure-only stub
//!   `mov eax, 0x8007007f; ret` (`HRESULT_FROM_WIN32(ERROR_PROC_NOT_FOUND)`) in retail x64
//!   `ncrypt.dll` 10.0.26100.560 (`ncrypt.dll` is the CNG router; actual provider tables are
//!   exported by `ncryptprov.dll` and `ncryptsslp.dll`). Both remain withheld as Wine 12 stubs.
//!
//! # Scope and limitations
//! - Guest-local only: uses existing `ncrypt`, `bcrypt`, `advapi32` CAPI, and `kernel32`
//!   handle/event providers; zero host keystore/keychain access, network I/O, or external services.
//! - Translating a CAPI key from `advapi32` into CNG exports via `CryptExportKey(PRIVATEKEYBLOB)`
//!   and therefore requires `CRYPT_EXPORTABLE` (or a pre-persisted CNG key in `ncrypt::STATE`)
//!   without bypassing `advapi32`'s exportability policy; non-exportable CAPI-only keys honestly
//!   return `NTE_BAD_KEY_STATE`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    init_key_properties, map_ntstatus, open_bcrypt_alg, KeyAlg, KeyObject, NCryptFreeObject,
    NCryptOpenKey, NCryptOpenStorageProvider, NcryptObject, ERROR_SUCCESS, MS_KEY_STORAGE_PROVIDER,
    NCRYPT_ALLOW_EXPORT_FLAG, NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG, NCRYPT_MACHINE_KEY_FLAG,
    NTE_BAD_FLAGS, NTE_BAD_KEYSET, NTE_BAD_KEY_STATE, NTE_BAD_PROVIDER, NTE_BAD_SIGNATURE,
    NTE_BUFFER_TOO_SMALL, NTE_EXISTS, NTE_INTERNAL_ERROR, NTE_INVALID_HANDLE,
    NTE_INVALID_PARAMETER, NTE_NOT_FOUND, NTE_NOT_SUPPORTED, NTE_NO_MEMORY, NTE_PERM,
    SECURITY_STATUS, STATE, STATUS_SUCCESS,
};
use crate::advapi32;
use crate::handles::{self, Event};
use crate::kernel32::guest::{
    read as guest_read, writable as guest_writable, write as guest_write,
};
use crate::misc::bcrypt;
use crate::teb::last_error;
use crate::thread::defer_lock;
use crate::types::{FALSE, HANDLE, INVALID_HANDLE_VALUE};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null_mut, NonNull};
use std::sync::{Arc, LazyLock, Mutex};

const _: () = {
    assert!(size_of::<HANDLE>() == 8);
    assert!(size_of::<usize>() == 8);
};

// NCryptNotifyChangeKey flags (ncrypt.h)
const NCRYPT_REGISTER_NOTIFY_FLAG: u32 = 0x0000_0001;
const NCRYPT_UNREGISTER_NOTIFY_FLAG: u32 = 0x0000_0002;
const MAX_KEY_NOTIFICATIONS: usize = 4096;

// CAPI provider / key constants (wincrypt.h)
const PP_NAME: u32 = 4;
const PP_CONTAINER: u32 = 6;
const PP_KEYSET_TYPE: u32 = 27;
const CRYPT_MACHINE_KEYSET: u32 = 0x0000_0020;

const KP_ALGID: u32 = 7;
const AT_KEYEXCHANGE: u32 = 1;
const AT_SIGNATURE: u32 = 2;
const PRIVATEKEYBLOB: u32 = 0x07;

// Retail NCryptTranslateHandle KP_ALGID switch values (`0x18001111a..0x18001114c`)
const CALG_DSS_SIGN: u32 = 0x0000_2200;
const CALG_RSA_SIGN: u32 = 0x0000_2400;
const CALG_RSA_KEYX: u32 = 0x0000_A400;
const CALG_DH_SF: u32 = 0x0000_AA01;
const CALG_DH_EPHEM: u32 = 0x0000_AA02;

const NTE_NO_KEY: SECURITY_STATUS = 0x8009_000Du32 as i32;
const HRESULT_ERROR_ARITHMETIC_OVERFLOW: SECURITY_STATUS = 0x8007_0216u32 as i32;
const HRESULT_ERROR_DISK_FULL: SECURITY_STATUS = 0x8007_0070u32 as i32;

const MAX_CAPI_PARAM_BYTES: usize = 4096;
const MAX_CAPI_BLOB_BYTES: usize = 64 * 1024;

// Built-in software CSP aliases routed to Microsoft Software Key Storage Provider.
const SOFTWARE_KSP_ALIASES: &[&str] = &[
    MS_KEY_STORAGE_PROVIDER,
    "Microsoft Base Cryptographic Provider v1.0",
    "Microsoft Strong Cryptographic Provider",
    "Microsoft Enhanced Cryptographic Provider v1.0",
    "Microsoft Enhanced RSA and AES Cryptographic Provider",
    "Microsoft Enhanced RSA and AES Cryptographic Provider (Prototype)",
    "Microsoft RSA SChannel Cryptographic Provider",
    "Microsoft Base DSS Cryptographic Provider",
    "Microsoft Base DSS and Diffie-Hellman Cryptographic Provider",
    "Microsoft Enhanced DSS and Diffie-Hellman Cryptographic Provider",
    "Microsoft DH SChannel Cryptographic Provider",
];

// ---------------------------------------------------------------------------
// Key-store change notifications (NCryptNotifyChangeKey)
// ---------------------------------------------------------------------------

struct KeyChangeNotification {
    handle: usize,
    object_id: u64,
    machine_key: bool,
}

impl KeyChangeNotification {
    fn event(&self) -> Option<Arc<Event>> {
        handles::get_as::<Event>(self.handle as HANDLE)
            .filter(|event| event.obj_id() == self.object_id)
    }
}

// Lock ordering rule: never acquire `super::STATE` while holding `KEY_NOTIFICATIONS`.
static KEY_NOTIFICATIONS: LazyLock<Mutex<Vec<KeyChangeNotification>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

/// Signals all live key-change notification handles watching the user (`machine_key = false`)
/// or machine (`machine_key = true`) key store. Safe to call while `super::STATE` is held.
pub(super) fn notify_key_change(machine_key: bool) {
    let to_signal: Vec<Arc<Event>> = {
        let mut list = defer_lock(&KEY_NOTIFICATIONS);
        let mut events = Vec::new();
        list.retain(|entry| match entry.event() {
            Some(ev) => {
                if entry.machine_key == machine_key {
                    events.push(ev);
                }
                true
            }
            None => false,
        });
        events
    };
    for ev in to_signal {
        ev.set();
    }
}

fn is_valid_provider_handle(h_provider: usize) -> bool {
    if h_provider == 0 {
        return false;
    }
    let st = defer_lock(&STATE);
    matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_)))
}

/// Retail `ncrypt.dll!NCryptNotifyChangeKey` (`#85`, RVA `0x1a6a0`).
pub unsafe extern "win64" fn NCryptNotifyChangeKey(
    h_provider: usize,
    ph_event: *mut HANDLE,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if !is_valid_provider_handle(h_provider) {
        return NTE_INVALID_HANDLE;
    }
    if ph_event.is_null() || !guest_writable(ph_event, size_of::<HANDLE>()) {
        return NTE_INVALID_PARAMETER;
    }

    let allowed =
        NCRYPT_REGISTER_NOTIFY_FLAG | NCRYPT_UNREGISTER_NOTIFY_FLAG | NCRYPT_MACHINE_KEY_FLAG;
    if (dw_flags & !allowed) != 0 {
        return NTE_BAD_FLAGS;
    }
    let register = (dw_flags & NCRYPT_REGISTER_NOTIFY_FLAG) != 0;
    let unregister = (dw_flags & NCRYPT_UNREGISTER_NOTIFY_FLAG) != 0;
    let machine_key = (dw_flags & NCRYPT_MACHINE_KEY_FLAG) != 0;

    if register == unregister {
        // Exactly one of REGISTER or UNREGISTER must be set.
        return NTE_BAD_FLAGS;
    }
    if unregister && machine_key {
        // Per Microsoft Learn: NCRYPT_MACHINE_KEY_FLAG is only valid with NCRYPT_REGISTER_NOTIFY_FLAG.
        return NTE_BAD_FLAGS;
    }

    if register {
        let event = Arc::new(Event::new(true, false, None));
        let object_id = event.obj_id();
        let handle = {
            let mut list = defer_lock(&KEY_NOTIFICATIONS);
            list.retain(|n| n.event().is_some());
            if list.len() >= MAX_KEY_NOTIFICATIONS || list.try_reserve(1).is_err() {
                return NTE_NO_MEMORY;
            }
            let handle = handles::insert(event);
            list.push(KeyChangeNotification {
                handle: handle as usize,
                object_id,
                machine_key,
            });
            handle
        };
        if guest_write(ph_event, &(handle as usize).to_le_bytes()).is_err() {
            let mut list = defer_lock(&KEY_NOTIFICATIONS);
            if let Some(pos) = list
                .iter()
                .position(|n| n.handle == handle as usize && n.object_id == object_id)
            {
                list.swap_remove(pos);
            }
            drop(list);
            let _ = handles::close(handle);
            return NTE_INVALID_PARAMETER;
        }
        return ERROR_SUCCESS;
    }

    // Unregister path (`NCRYPT_UNREGISTER_NOTIFY_FLAG`).
    let Ok(raw_bytes) = guest_read::<8>(ph_event.cast::<u8>()) else {
        return NTE_INVALID_PARAMETER;
    };
    let raw_handle = usize::from_le_bytes(raw_bytes);
    if raw_handle == 0 || raw_handle == INVALID_HANDLE_VALUE as usize {
        return NTE_INVALID_HANDLE;
    }

    let mut list = defer_lock(&KEY_NOTIFICATIONS);
    let Some(index) = list.iter().position(|n| n.handle == raw_handle) else {
        return NTE_INVALID_HANDLE;
    };
    if list[index].event().is_none() {
        list.swap_remove(index);
        return NTE_INVALID_HANDLE;
    }
    if !handles::close(raw_handle as HANDLE) {
        if list[index].event().is_some() {
            // Protected from close (HANDLE_FLAG_PROTECT_FROM_CLOSE): preserve registration.
            return NTE_PERM;
        }
        list.swap_remove(index);
        return NTE_INVALID_HANDLE;
    }
    list.swap_remove(index);
    drop(list);

    if guest_write(ph_event, &(INVALID_HANDLE_VALUE as usize).to_le_bytes()).is_err() {
        return NTE_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Legacy CryptoAPI -> CNG handle translation (NCryptTranslateHandle)
// ---------------------------------------------------------------------------

/// Maps Win32 / NTSTATUS / NTE error codes following retail `ncrypt.dll` helper `0x18000dd80`.
fn map_retail_error(code: u32) -> SECURITY_STATUS {
    if code == 0 {
        return ERROR_SUCCESS;
    }
    let facility = code & 0x1FFF_0000;
    if facility == 0x0009_0000 || facility == 0x0010_0000 {
        return code as i32;
    }
    match code {
        2 | 3 => NTE_NOT_FOUND,         // ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND
        5 => NTE_PERM,                  // ERROR_ACCESS_DENIED
        6 => NTE_INVALID_HANDLE,        // ERROR_INVALID_HANDLE
        8 | 14 => NTE_NO_MEMORY,        // ERROR_NOT_ENOUGH_MEMORY / ERROR_OUTOFMEMORY
        50 => NTE_NOT_SUPPORTED,        // ERROR_NOT_SUPPORTED
        87 => NTE_INVALID_PARAMETER,    // ERROR_INVALID_PARAMETER
        112 => HRESULT_ERROR_DISK_FULL, // ERROR_DISK_FULL
        122 => NTE_BUFFER_TOO_SMALL,    // ERROR_INSUFFICIENT_BUFFER
        183 => NTE_EXISTS,              // ERROR_ALREADY_EXISTS
        0x0216 => HRESULT_ERROR_ARITHMETIC_OVERFLOW,
        0x054F => NTE_INTERNAL_ERROR,         // ERROR_INTERNAL_ERROR
        0xC000_0008 => NTE_INVALID_HANDLE,    // STATUS_INVALID_HANDLE
        0xC000_000D => NTE_INVALID_PARAMETER, // STATUS_INVALID_PARAMETER
        0xC000_0017 | 0xC000_009A => NTE_NO_MEMORY,
        0xC000_0023 => NTE_BUFFER_TOO_SMALL, // STATUS_BUFFER_TOO_SMALL
        0xC000_00BB => NTE_NOT_SUPPORTED,    // STATUS_NOT_SUPPORTED
        0xC000_00E5 => NTE_INTERNAL_ERROR,   // STATUS_INTERNAL_ERROR
        0xC000_A000 => NTE_BAD_SIGNATURE,    // STATUS_INVALID_SIGNATURE
        other => other as i32,
    }
}

fn is_software_ksp_alias(name: &str) -> bool {
    SOFTWARE_KSP_ALIASES
        .iter()
        .any(|alias| alias.eq_ignore_ascii_case(name))
}

unsafe fn query_capi_prov_string(h_prov: usize, param: u32) -> Result<String, SECURITY_STATUS> {
    let mut len = 0u32;
    if advapi32::CryptGetProvParam(h_prov, param, null_mut(), &mut len, 0) == FALSE {
        return Err(map_retail_error(last_error()));
    }
    if len == 0 {
        return Ok(String::new());
    }
    let byte_len = len as usize;
    if byte_len > MAX_CAPI_PARAM_BYTES {
        return Err(NTE_NO_MEMORY);
    }
    let mut buf = vec![0u8; byte_len];
    let mut actual = len;
    if advapi32::CryptGetProvParam(h_prov, param, buf.as_mut_ptr(), &mut actual, 0) == FALSE {
        return Err(map_retail_error(last_error()));
    }
    buf.truncate((actual as usize).min(buf.len()));
    while buf.last() == Some(&0) {
        buf.pop();
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

unsafe fn export_capi_private_blob(capi_key: usize) -> Result<Vec<u8>, SECURITY_STATUS> {
    let mut len = 0u32;
    if advapi32::CryptExportKey(capi_key, 0, PRIVATEKEYBLOB, 0, null_mut(), &mut len) == FALSE {
        return Err(map_retail_error(last_error()));
    }
    let byte_len = len as usize;
    if byte_len < 20 || byte_len > MAX_CAPI_BLOB_BYTES {
        return Err(NTE_BAD_KEY_STATE);
    }
    let mut blob = vec![0u8; byte_len];
    let mut actual = len;
    if advapi32::CryptExportKey(
        capi_key,
        0,
        PRIVATEKEYBLOB,
        0,
        blob.as_mut_ptr(),
        &mut actual,
    ) == FALSE
    {
        return Err(map_retail_error(last_error()));
    }
    blob.truncate((actual as usize).min(blob.len()));
    if blob.len() < 20 {
        return Err(NTE_BAD_KEY_STATE);
    }
    Ok(blob)
}

unsafe fn import_capi_rsa_into_ksp(
    h_provider: usize,
    container_name: &str,
    machine_key: bool,
    legacy_key_spec: u32,
    mut capi_blob: Vec<u8>,
) -> Result<usize, SECURITY_STATUS> {
    let bit_len = u32::from_le_bytes(capi_blob[12..16].try_into().unwrap());
    if bit_len == 0 || bit_len > 16_384 {
        return Err(NTE_BAD_KEY_STATE);
    }

    let alg_h = open_bcrypt_alg("RSA")?;
    let blob_type_w = crate::strings::to_wide_z("CAPIPRIVATEBLOB");
    let mut kh: *mut c_void = null_mut();
    let st_imp = bcrypt::BCryptImportKeyPair(
        alg_h,
        null_mut(),
        blob_type_w.as_ptr(),
        &mut kh,
        capi_blob.as_mut_ptr(),
        capi_blob.len() as u32,
        0,
    );
    let _ = bcrypt::BCryptCloseAlgorithmProvider(alg_h, 0);
    if st_imp != STATUS_SUCCESS {
        return Err(map_ntstatus(st_imp));
    }

    let key_name = (!container_name.is_empty()).then(|| container_name.to_owned());
    let mut props = init_key_properties(
        KeyAlg::Rsa,
        h_provider,
        key_name.as_deref(),
        machine_key,
        bit_len,
    );
    let export_policy = NCRYPT_ALLOW_EXPORT_FLAG | NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG;
    props.insert(
        "Export Policy".to_string(),
        export_policy.to_le_bytes().to_vec(),
    );

    let mut st = defer_lock(&STATE);
    if !matches!(st.objects.get(&h_provider), Some(NcryptObject::Provider(_))) {
        drop(st);
        let _ = bcrypt::BCryptDestroyKey(kh);
        return Err(NTE_INVALID_HANDLE);
    }
    st.provider_addref(h_provider);
    let h_key = st.alloc_handle();
    st.objects.insert(
        h_key,
        NcryptObject::Key(KeyObject {
            refs: 1,
            provider_handle: h_provider,
            alg: KeyAlg::Rsa,
            // The CAPI container is display metadata, not ownership of
            // a potentially unrelated persisted CNG key of the same name.
            key_name: None,
            machine_key,
            legacy_key_spec,
            bit_len,
            finalized: true,
            bcrypt_finalized: true,
            bcrypt_key: kh as usize,
            raw_secret: None,
            props,
        }),
    );
    Ok(h_key)
}

unsafe fn try_open_cng_persisted(
    h_provider: usize,
    container_name: &str,
    key_spec: u32,
    open_flags: u32,
) -> Result<usize, SECURITY_STATUS> {
    if container_name.is_empty() {
        return Err(NTE_BAD_KEYSET);
    }
    let container_w = crate::strings::to_wide_z(container_name);
    let mut h_key = 0usize;
    let st = NCryptOpenKey(
        h_provider,
        &mut h_key,
        container_w.as_ptr(),
        key_spec,
        open_flags,
    );
    if st == ERROR_SUCCESS {
        Ok(h_key)
    } else {
        Err(st)
    }
}

unsafe fn try_bridge_capi_user_key(
    h_provider: usize,
    h_legacy_prov: usize,
    container_name: &str,
    machine_key: bool,
    key_spec: u32,
) -> Result<usize, SECURITY_STATUS> {
    let mut capi_key = 0usize;
    if advapi32::CryptGetUserKey(h_legacy_prov, key_spec, &mut capi_key) == FALSE {
        return Err(map_retail_error(last_error()));
    }
    let exported = export_capi_private_blob(capi_key);
    let _ = advapi32::CryptDestroyKey(capi_key);
    let blob = exported?;
    import_capi_rsa_into_ksp(h_provider, container_name, machine_key, key_spec, blob)
}

/// Retail `ncrypt.dll!NCryptTranslateHandle` (`#102`, RVA `0x10980`).
pub unsafe extern "win64" fn NCryptTranslateHandle(
    ph_provider: *mut usize,
    ph_key: *mut usize,
    h_legacy_prov: usize,
    h_legacy_key: usize,
    dw_legacy_key_spec: u32,
    dw_flags: u32,
) -> SECURITY_STATUS {
    if ph_key.is_null() || h_legacy_prov == 0 || !guest_writable(ph_key, size_of::<usize>()) {
        return NTE_INVALID_PARAMETER;
    }
    if !ph_provider.is_null()
        && (!guest_writable(ph_provider, size_of::<usize>())
            || (ph_provider as usize).abs_diff(ph_key as usize) < size_of::<usize>())
    {
        return NTE_INVALID_PARAMETER;
    }
    if dw_flags != 0 {
        return NTE_BAD_FLAGS;
    }

    // 1. Query legacy CSP name (`PP_NAME`) and verify Microsoft Software KSP alias.
    let prov_name = match query_capi_prov_string(h_legacy_prov, PP_NAME) {
        Ok(name) => name,
        Err(st) => return st,
    };
    if !is_software_ksp_alias(&prov_name) {
        return NTE_BAD_PROVIDER;
    }

    // 2. Query keyset scope (`PP_KEYSET_TYPE`); failure defaults to user scope (`0x180010e9b`).
    let mut keyset_type = 0u32;
    let mut cb_keyset = size_of::<u32>() as u32;
    let machine_key = advapi32::CryptGetProvParam(
        h_legacy_prov,
        PP_KEYSET_TYPE,
        (&mut keyset_type as *mut u32).cast::<u8>(),
        &mut cb_keyset,
        0,
    ) != FALSE
        && (keyset_type & CRYPT_MACHINE_KEYSET) != 0;
    let open_flags = if machine_key {
        NCRYPT_MACHINE_KEY_FLAG
    } else {
        0
    };

    // 3. Open the software KSP provider handle.
    let ksp_name_w = crate::strings::to_wide_z(MS_KEY_STORAGE_PROVIDER);
    let mut h_prov = 0usize;
    let st_prov = NCryptOpenStorageProvider(&mut h_prov, ksp_name_w.as_ptr(), 0);
    if st_prov != ERROR_SUCCESS {
        return st_prov;
    }

    // 4. Query legacy container name (`PP_CONTAINER`).
    let container_name = match query_capi_prov_string(h_legacy_prov, PP_CONTAINER) {
        Ok(name) => name,
        Err(st) => {
            let _ = NCryptFreeObject(h_prov);
            return st;
        }
    };

    // 5. Resolve key specification (exact retail `KP_ALGID` switch when `dwLegacyKeySpec == 0`).
    let mut key_spec = dw_legacy_key_spec;
    if key_spec == 0 && h_legacy_key != 0 {
        let mut alg_id = 0u32;
        let mut cb_alg = size_of::<u32>() as u32;
        if advapi32::CryptGetKeyParam(
            h_legacy_key,
            KP_ALGID,
            (&mut alg_id as *mut u32).cast::<u8>(),
            &mut cb_alg,
            0,
        ) == FALSE
        {
            let err = map_retail_error(last_error());
            let _ = NCryptFreeObject(h_prov);
            return err;
        }
        key_spec = match alg_id {
            CALG_DSS_SIGN | CALG_RSA_SIGN => AT_SIGNATURE,
            CALG_RSA_KEYX | CALG_DH_SF | CALG_DH_EPHEM => AT_KEYEXCHANGE,
            _ => 0,
        };
    }

    if key_spec != 0 && key_spec != AT_KEYEXCHANGE && key_spec != AT_SIGNATURE {
        let _ = NCryptFreeObject(h_prov);
        return NTE_INVALID_PARAMETER;
    }

    // 6. Bridge live CAPI container key or open an existing persisted CNG key.
    let key_result = if key_spec != 0 {
        match try_bridge_capi_user_key(
            h_prov,
            h_legacy_prov,
            &container_name,
            machine_key,
            key_spec,
        ) {
            Ok(h_key) => Ok(h_key),
            Err(NTE_NO_KEY) => {
                try_open_cng_persisted(h_prov, &container_name, key_spec, open_flags)
            }
            Err(st) => Err(st),
        }
    } else if h_legacy_key != 0 {
        // Explicit hLegacyKey did not map to an asymmetric AT_* spec: attempt persisted CNG open only.
        try_open_cng_persisted(h_prov, &container_name, 0, open_flags)
    } else {
        // Both dwLegacyKeySpec and hLegacyKey are 0: try persisted CNG key, then probe CAPI slots.
        try_open_cng_persisted(h_prov, &container_name, 0, open_flags)
            .or_else(|_| {
                try_bridge_capi_user_key(
                    h_prov,
                    h_legacy_prov,
                    &container_name,
                    machine_key,
                    AT_KEYEXCHANGE,
                )
            })
            .or_else(|st_kx| match st_kx {
                NTE_NO_KEY => try_bridge_capi_user_key(
                    h_prov,
                    h_legacy_prov,
                    &container_name,
                    machine_key,
                    AT_SIGNATURE,
                ),
                other => Err(other),
            })
    };

    let h_key = match key_result {
        Ok(k) => k,
        Err(st) => {
            let _ = NCryptFreeObject(h_prov);
            return st;
        }
    };

    // 7. Commit output handles (checked unaligned writes). If `phProvider` is NULL, release our
    //    local provider reference; `KeyObject` retains its own addref'd provider reference.
    if let Some(prov_out) = NonNull::new(ph_provider) {
        if guest_write(prov_out.as_ptr(), &h_prov.to_le_bytes()).is_err() {
            let _ = NCryptFreeObject(h_key);
            let _ = NCryptFreeObject(h_prov);
            return NTE_INVALID_PARAMETER;
        }
    } else {
        let _ = NCryptFreeObject(h_prov);
    }

    if guest_write(ph_key, &h_key.to_le_bytes()).is_err() {
        let _ = NCryptFreeObject(h_key);
        if let Some(prov_out) = NonNull::new(ph_provider) {
            let _ = NCryptFreeObject(h_prov);
            let _ = guest_write(prov_out.as_ptr(), &0usize.to_le_bytes());
        }
        return NTE_INVALID_PARAMETER;
    }

    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CryptAcquireContextW, CryptCreateHash, CryptDestroyHash, CryptDestroyKey, CryptExportKey,
        CryptGenKey, CryptGetHashParam, CryptHashData, CryptReleaseContext, CryptSignHashW,
        CryptVerifySignatureW,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree};
    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, SetHandleInformation, WaitForSingleObject,
    };
    use crate::misc::ncrypt::{
        NCryptCreatePersistedKey, NCryptDeleteKey, NCryptExportKey, NCryptFinalizeKey,
        NCryptGetProperty, NCryptIsKeyHandle, NCryptSignHash, NCryptVerifySignature,
        NCRYPT_OVERWRITE_KEY_FLAG, NCRYPT_PAD_PKCS1_FLAG,
    };
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::TRUE;
    use std::ptr::null;

    const PROV_RSA_AES: u32 = 24;
    const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
    const CRYPT_EXPORTABLE: u32 = 0x0000_0001;
    const CALG_SHA_256: u32 = 0x0000_800C;
    const CALG_AES_256: u32 = 0x0000_6610;
    const HP_HASHVAL: u32 = 0x0002;
    const PUBLICKEYBLOB: u32 = 0x06;
    const NTE_BAD_UID: SECURITY_STATUS = 0x8009_0001u32 as i32;
    const NTE_BAD_KEY: SECURITY_STATUS = 0x8009_0003u32 as i32;

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const WAIT_FAILED: u32 = 0xFFFF_FFFF;
    const HANDLE_FLAG_PROTECT_FROM_CLOSE: u32 = 0x0000_0002;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;

    #[repr(C)]
    struct Pkcs1PaddingInfo {
        psz_alg_id: *const u16,
    }

    #[test]
    fn retail_exports_registered_and_withheld_stay_stubs() {
        let notify =
            crate::lookup("ncrypt.dll", "NCryptNotifyChangeKey").expect("NCryptNotifyChangeKey");
        assert_eq!(notify, NCryptNotifyChangeKey as *const ());
        assert!(!crate::is_wine_stub(notify));

        let translate =
            crate::lookup("ncrypt.dll", "NCryptTranslateHandle").expect("NCryptTranslateHandle");
        assert_eq!(translate, NCryptTranslateHandle as *const ());
        assert!(!crate::is_wine_stub(translate));

        for withheld in ["GetKeyStorageInterface", "GetSChannelInterface"] {
            let ptr = crate::lookup("ncrypt.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(ptr),
                "ncrypt.dll!{withheld} must remain a wine stub"
            );
        }
    }

    #[test]
    fn notify_change_key_lifecycle_scoping_unaligned_and_protection() {
        unsafe {
            let mut h_prov = 0usize;
            assert_eq!(
                NCryptOpenStorageProvider(&mut h_prov, null(), 0),
                ERROR_SUCCESS
            );

            // Unaligned output slot flanked by sentinel bytes.
            let mut user_slot = [0xA5u8; size_of::<HANDLE>() + 2];
            let user_ptr = user_slot.as_mut_ptr().add(1).cast::<HANDLE>();
            let sentinel = 0x1234_5678usize as HANDLE;
            user_ptr.write_unaligned(sentinel);

            // Invalid provider handle, null/inaccessible phEvent, bad flags.
            assert_eq!(
                NCryptNotifyChangeKey(0, user_ptr, NCRYPT_REGISTER_NOTIFY_FLAG),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                NCryptNotifyChangeKey(0xDEAD_BEEF, user_ptr, NCRYPT_REGISTER_NOTIFY_FLAG),
                NTE_INVALID_HANDLE
            );
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, null_mut(), NCRYPT_REGISTER_NOTIFY_FLAG),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(NCryptNotifyChangeKey(h_prov, user_ptr, 0), NTE_BAD_FLAGS);
            assert_eq!(
                NCryptNotifyChangeKey(
                    h_prov,
                    user_ptr,
                    NCRYPT_REGISTER_NOTIFY_FLAG | NCRYPT_UNREGISTER_NOTIFY_FLAG
                ),
                NTE_BAD_FLAGS
            );
            assert_eq!(
                NCryptNotifyChangeKey(
                    h_prov,
                    user_ptr,
                    NCRYPT_UNREGISTER_NOTIFY_FLAG | NCRYPT_MACHINE_KEY_FLAG
                ),
                NTE_BAD_FLAGS
            );
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, user_ptr, NCRYPT_REGISTER_NOTIFY_FLAG | 0x80),
                NTE_BAD_FLAGS
            );
            assert_eq!(user_ptr.read_unaligned(), sentinel);
            assert_eq!(user_slot[0], 0xA5);
            assert_eq!(user_slot[size_of::<HANDLE>() + 1], 0xA5);

            // Read-only and no-access guest pages rejected safely.
            let ro = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READONLY);
            let noacc = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_NOACCESS);
            assert!(!ro.is_null() && !noacc.is_null());
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, ro.cast::<HANDLE>(), NCRYPT_REGISTER_NOTIFY_FLAG),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                NCryptNotifyChangeKey(
                    h_prov,
                    noacc.cast::<HANDLE>(),
                    NCRYPT_UNREGISTER_NOTIFY_FLAG
                ),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(noacc, 0, MEM_RELEASE), TRUE);

            // Register user and machine notifications.
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, user_ptr, NCRYPT_REGISTER_NOTIFY_FLAG),
                ERROR_SUCCESS
            );
            assert_eq!(user_slot[0], 0xA5);
            assert_eq!(user_slot[size_of::<HANDLE>() + 1], 0xA5);
            let h_user_ev = user_ptr.read_unaligned();
            assert!(!h_user_ev.is_null() && h_user_ev != INVALID_HANDLE_VALUE);
            assert_eq!(WaitForSingleObject(h_user_ev, 0), WAIT_TIMEOUT);

            let mut h_mach_ev: HANDLE = null_mut();
            assert_eq!(
                NCryptNotifyChangeKey(
                    h_prov,
                    &mut h_mach_ev,
                    NCRYPT_REGISTER_NOTIFY_FLAG | NCRYPT_MACHINE_KEY_FLAG
                ),
                ERROR_SUCCESS
            );
            assert!(!h_mach_ev.is_null() && h_mach_ev != INVALID_HANDLE_VALUE);
            assert_ne!(h_user_ev, h_mach_ev);
            assert_eq!(WaitForSingleObject(h_mach_ev, 0), WAIT_TIMEOUT);

            // Ephemeral (unnamed) key does not signal persisted-store listeners.
            let aes_w = to_wide_z("AES");
            let mut h_ephem = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(h_prov, &mut h_ephem, aes_w.as_ptr(), null(), 0, 0),
                ERROR_SUCCESS
            );
            // Key handle rejected as hProvider.
            assert_eq!(
                NCryptNotifyChangeKey(h_ephem, &mut h_mach_ev, NCRYPT_REGISTER_NOTIFY_FLAG),
                NTE_INVALID_HANDLE
            );
            assert_eq!(NCryptFinalizeKey(h_ephem, 0), ERROR_SUCCESS);
            assert_eq!(WaitForSingleObject(h_user_ev, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(h_mach_ev, 0), WAIT_TIMEOUT);
            assert_eq!(NCryptFreeObject(h_ephem), ERROR_SUCCESS);

            // Persisted user key finalize signals user listener, not machine listener.
            let uk_name = to_wide_z("retail50_notify_user_key");
            let mut h_uk = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(
                    h_prov,
                    &mut h_uk,
                    aes_w.as_ptr(),
                    uk_name.as_ptr(),
                    0,
                    NCRYPT_OVERWRITE_KEY_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(h_uk, 0), ERROR_SUCCESS);
            assert_eq!(WaitForSingleObject(h_user_ev, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h_mach_ev, 0), WAIT_TIMEOUT);

            // Register a second user event, then delete the persisted user key -> signals.
            let mut h_user_ev2: HANDLE = null_mut();
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, &mut h_user_ev2, NCRYPT_REGISTER_NOTIFY_FLAG),
                ERROR_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_user_ev2, 0), WAIT_TIMEOUT);
            assert_eq!(NCryptDeleteKey(h_uk, 0), ERROR_SUCCESS);
            assert_eq!(WaitForSingleObject(h_user_ev2, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h_mach_ev, 0), WAIT_TIMEOUT);

            // Persisted machine key signals machine listener.
            let mk_name = to_wide_z("retail50_notify_mach_key");
            let mut h_mk = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(
                    h_prov,
                    &mut h_mk,
                    aes_w.as_ptr(),
                    mk_name.as_ptr(),
                    0,
                    NCRYPT_MACHINE_KEY_FLAG | NCRYPT_OVERWRITE_KEY_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(h_mk, 0), ERROR_SUCCESS);
            assert_eq!(WaitForSingleObject(h_mach_ev, 0), WAIT_OBJECT_0);
            assert_eq!(NCryptDeleteKey(h_mk, 0), ERROR_SUCCESS);

            // Foreign event handle rejected without closing it.
            let mut foreign = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!foreign.is_null());
            let foreign_saved = foreign;
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, &mut foreign, NCRYPT_UNREGISTER_NOTIFY_FLAG),
                NTE_INVALID_HANDLE
            );
            assert_eq!(foreign, foreign_saved);
            assert_eq!(WaitForSingleObject(foreign_saved, 0), WAIT_TIMEOUT);
            assert_eq!(CloseHandle(foreign_saved), TRUE);

            // Protected notification handle resists unregister until protection is cleared.
            assert_eq!(
                SetHandleInformation(
                    h_user_ev2,
                    HANDLE_FLAG_PROTECT_FROM_CLOSE,
                    HANDLE_FLAG_PROTECT_FROM_CLOSE
                ),
                TRUE
            );
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, &mut h_user_ev2, NCRYPT_UNREGISTER_NOTIFY_FLAG),
                NTE_PERM
            );
            assert_ne!(h_user_ev2, INVALID_HANDLE_VALUE);
            assert_eq!(
                SetHandleInformation(h_user_ev2, HANDLE_FLAG_PROTECT_FROM_CLOSE, 0),
                TRUE
            );
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, &mut h_user_ev2, NCRYPT_UNREGISTER_NOTIFY_FLAG),
                ERROR_SUCCESS
            );
            assert_eq!(h_user_ev2, INVALID_HANDLE_VALUE);

            // Unregister unaligned user handle -> writes INVALID_HANDLE_VALUE, invalidates handle.
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, user_ptr, NCRYPT_UNREGISTER_NOTIFY_FLAG),
                ERROR_SUCCESS
            );
            assert_eq!(user_ptr.read_unaligned(), INVALID_HANDLE_VALUE);
            assert_eq!(user_slot[0], 0xA5);
            assert_eq!(user_slot[size_of::<HANDLE>() + 1], 0xA5);
            assert_eq!(WaitForSingleObject(h_user_ev, 0), WAIT_FAILED);
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, user_ptr, NCRYPT_UNREGISTER_NOTIFY_FLAG),
                NTE_INVALID_HANDLE
            );

            // Externally closed notification handle cleans up stale entry and returns NTE_INVALID_HANDLE.
            assert_eq!(CloseHandle(h_mach_ev), TRUE);
            assert_eq!(
                NCryptNotifyChangeKey(h_prov, &mut h_mach_ev, NCRYPT_UNREGISTER_NOTIFY_FLAG),
                NTE_INVALID_HANDLE
            );

            assert_eq!(NCryptFreeObject(h_prov), ERROR_SUCCESS);
        }
    }

    #[test]
    fn translate_handle_capi_rsa_interop_and_validation() {
        unsafe {
            let container = to_wide_z("retail50_capi_interop");
            let mut h_capi_prov = 0usize;
            assert_eq!(
                CryptAcquireContextW(
                    &mut h_capi_prov,
                    container.as_ptr(),
                    null(),
                    PROV_RSA_AES,
                    CRYPT_VERIFYCONTEXT
                ),
                TRUE
            );

            // Generate exportable 1024-bit AT_SIGNATURE and AT_KEYEXCHANGE RSA keys.
            let mut h_sig_key = 0usize;
            assert_eq!(
                CryptGenKey(
                    h_capi_prov,
                    AT_SIGNATURE,
                    (1024 << 16) | CRYPT_EXPORTABLE,
                    &mut h_sig_key
                ),
                TRUE
            );
            let mut h_kx_key = 0usize;
            assert_eq!(
                CryptGenKey(
                    h_capi_prov,
                    AT_KEYEXCHANGE,
                    (1024 << 16) | CRYPT_EXPORTABLE,
                    &mut h_kx_key
                ),
                TRUE
            );

            // Negative checks (never clobbering unaligned output slots).
            let mut prov_slot = [0x5Au8; size_of::<usize>() + 2];
            let mut key_slot = [0x3Cu8; size_of::<usize>() + 2];
            let prov_out = prov_slot.as_mut_ptr().add(1).cast::<usize>();
            let key_out = key_slot.as_mut_ptr().add(1).cast::<usize>();
            prov_out.write_unaligned(0x1111_2222);
            key_out.write_unaligned(0x3333_4444);

            assert_eq!(
                NCryptTranslateHandle(prov_out, null_mut(), h_capi_prov, h_sig_key, 0, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                NCryptTranslateHandle(prov_out, key_out, 0, h_sig_key, 0, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                NCryptTranslateHandle(prov_out, key_out, h_capi_prov, h_sig_key, 0, 1),
                NTE_BAD_FLAGS
            );
            assert_eq!(
                NCryptTranslateHandle(prov_out, key_out, 0xBAD0_C0DE, h_sig_key, 0, 0),
                NTE_BAD_UID
            );
            assert_eq!(
                NCryptTranslateHandle(prov_out, key_out, h_capi_prov, 0xBAD0_C0DE, 0, 0),
                NTE_BAD_KEY
            );
            assert_eq!(
                NCryptTranslateHandle(prov_out, key_out, h_capi_prov, 0, 99, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(prov_out.read_unaligned(), 0x1111_2222);
            assert_eq!(key_out.read_unaligned(), 0x3333_4444);

            // Read-only / inaccessible output pointers rejected safely.
            let ro = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READONLY);
            assert!(!ro.is_null());
            assert_eq!(
                NCryptTranslateHandle(prov_out, ro.cast::<usize>(), h_capi_prov, h_sig_key, 0, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(
                NCryptTranslateHandle(ro.cast::<usize>(), key_out, h_capi_prov, h_sig_key, 0, 0),
                NTE_INVALID_PARAMETER
            );
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);

            // Unknown non-Microsoft CSP rejected with NTE_BAD_PROVIDER.
            let custom_csp = to_wide_z("Contoso Unknown Hardware CSP");
            let mut h_unknown_prov = 0usize;
            assert_eq!(
                CryptAcquireContextW(
                    &mut h_unknown_prov,
                    null(),
                    custom_csp.as_ptr(),
                    PROV_RSA_AES,
                    CRYPT_VERIFYCONTEXT
                ),
                TRUE
            );
            assert_eq!(
                NCryptTranslateHandle(prov_out, key_out, h_unknown_prov, 0, AT_SIGNATURE, 0),
                NTE_BAD_PROVIDER
            );
            assert_eq!(CryptReleaseContext(h_unknown_prov, 0), TRUE);

            // Symmetric session key with dwLegacyKeySpec=0 has no asymmetric AT_* mapping.
            let mut h_aes = 0usize;
            assert_eq!(
                CryptGenKey(h_capi_prov, CALG_AES_256, CRYPT_EXPORTABLE, &mut h_aes),
                TRUE
            );
            assert_eq!(
                NCryptTranslateHandle(prov_out, key_out, h_capi_prov, h_aes, 0, 0),
                NTE_BAD_KEYSET
            );
            assert_eq!(CryptDestroyKey(h_aes), TRUE);

            // Positive 1: translate AT_SIGNATURE via hLegacyKey auto-detection (dwLegacyKeySpec=0).
            assert_eq!(
                NCryptTranslateHandle(prov_out, key_out, h_capi_prov, h_sig_key, 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(prov_slot[0], 0x5A);
            assert_eq!(prov_slot[size_of::<usize>() + 1], 0x5A);
            assert_eq!(key_slot[0], 0x3C);
            assert_eq!(key_slot[size_of::<usize>() + 1], 0x3C);

            let h_nprov = prov_out.read_unaligned();
            let h_nkey = key_out.read_unaligned();
            assert_ne!(h_nprov, 0);
            assert_ne!(h_nkey, 0);
            assert_eq!(NCryptIsKeyHandle(h_nkey), TRUE);

            // Verify key properties ("Algorithm Name", "Length", "Name").
            let mut name_buf = [0u8; 128];
            let mut cb = 0u32;
            let prop_alg = to_wide_z("Algorithm Name");
            assert_eq!(
                NCryptGetProperty(
                    h_nkey,
                    prop_alg.as_ptr(),
                    name_buf.as_mut_ptr(),
                    name_buf.len() as u32,
                    &mut cb,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(name_buf.as_ptr().cast::<u16>()), "RSA");

            let mut bits = 0u32;
            let prop_len = to_wide_z("Length");
            assert_eq!(
                NCryptGetProperty(
                    h_nkey,
                    prop_len.as_ptr(),
                    (&mut bits as *mut u32).cast::<u8>(),
                    4,
                    &mut cb,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(bits, 1024);

            let prop_name = to_wide_z("Name");
            assert_eq!(
                NCryptGetProperty(
                    h_nkey,
                    prop_name.as_ptr(),
                    name_buf.as_mut_ptr(),
                    name_buf.len() as u32,
                    &mut cb,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                from_wide(name_buf.as_ptr().cast::<u16>()),
                "retail50_capi_interop"
            );

            // Verify exported public key bytes match between CAPI and CNG.
            let mut capi_pub_len = 0u32;
            assert_eq!(
                CryptExportKey(
                    h_sig_key,
                    0,
                    PUBLICKEYBLOB,
                    0,
                    null_mut(),
                    &mut capi_pub_len
                ),
                TRUE
            );
            let mut capi_pub = vec![0u8; capi_pub_len as usize];
            assert_eq!(
                CryptExportKey(
                    h_sig_key,
                    0,
                    PUBLICKEYBLOB,
                    0,
                    capi_pub.as_mut_ptr(),
                    &mut capi_pub_len
                ),
                TRUE
            );
            let capi_pub_w = to_wide_z("CAPIPUBLICBLOB");
            let mut cng_pub_len = 0u32;
            assert_eq!(
                NCryptExportKey(
                    h_nkey,
                    0,
                    capi_pub_w.as_ptr(),
                    null(),
                    null_mut(),
                    0,
                    &mut cng_pub_len,
                    0
                ),
                ERROR_SUCCESS
            );
            let mut cng_pub = vec![0u8; cng_pub_len as usize];
            assert_eq!(
                NCryptExportKey(
                    h_nkey,
                    0,
                    capi_pub_w.as_ptr(),
                    null(),
                    cng_pub.as_mut_ptr(),
                    cng_pub_len,
                    &mut cng_pub_len,
                    0
                ),
                ERROR_SUCCESS
            );
            // Offset 8..end is RSAPUBKEY + modulus (aiKeyAlg at 4..8 is CALG_RSA_KEYX in BCrypt).
            assert_eq!(&cng_pub[8..], &capi_pub[8..]);

            // Bidirectional RSA-SHA256 PKCS#1 signature interop (CAPI <-> CNG).
            let payload = b"NCryptTranslateHandle bidirectional RSA-SHA256 proof";
            let mut h_hash = 0usize;
            assert_eq!(
                CryptCreateHash(h_capi_prov, CALG_SHA_256, 0, 0, &mut h_hash),
                TRUE
            );
            assert_eq!(
                CryptHashData(h_hash, payload.as_ptr(), payload.len() as u32, 0),
                TRUE
            );
            let mut digest = [0u8; 32];
            let mut dlen = 32u32;
            assert_eq!(
                CryptGetHashParam(h_hash, HP_HASHVAL, digest.as_mut_ptr(), &mut dlen, 0),
                TRUE
            );
            assert_eq!(dlen, 32);

            // Sign with CNG, reverse to CAPI little-endian, verify with CAPI.
            let sha256_w = to_wide_z("SHA256");
            let mut pad = Pkcs1PaddingInfo {
                psz_alg_id: sha256_w.as_ptr(),
            };
            let mut sig_len = 0u32;
            assert_eq!(
                NCryptSignHash(
                    h_nkey,
                    (&mut pad as *mut Pkcs1PaddingInfo).cast::<c_void>(),
                    digest.as_ptr(),
                    32,
                    null_mut(),
                    0,
                    &mut sig_len,
                    NCRYPT_PAD_PKCS1_FLAG
                ),
                ERROR_SUCCESS
            );
            let mut cng_sig = vec![0u8; sig_len as usize];
            assert_eq!(
                NCryptSignHash(
                    h_nkey,
                    (&mut pad as *mut Pkcs1PaddingInfo).cast::<c_void>(),
                    digest.as_ptr(),
                    32,
                    cng_sig.as_mut_ptr(),
                    sig_len,
                    &mut sig_len,
                    NCRYPT_PAD_PKCS1_FLAG
                ),
                ERROR_SUCCESS
            );
            let mut cng_sig_le = cng_sig.clone();
            cng_sig_le.reverse();
            assert_eq!(
                CryptVerifySignatureW(
                    h_hash,
                    cng_sig_le.as_ptr(),
                    cng_sig_le.len() as u32,
                    h_sig_key,
                    null(),
                    0
                ),
                TRUE
            );

            // Sign with CAPI, reverse to CNG big-endian, verify with CNG.
            let mut capi_sig_len = 0u32;
            assert_eq!(
                CryptSignHashW(
                    h_hash,
                    AT_SIGNATURE,
                    null(),
                    0,
                    null_mut(),
                    &mut capi_sig_len
                ),
                TRUE
            );
            let mut capi_sig = vec![0u8; capi_sig_len as usize];
            assert_eq!(
                CryptSignHashW(
                    h_hash,
                    AT_SIGNATURE,
                    null(),
                    0,
                    capi_sig.as_mut_ptr(),
                    &mut capi_sig_len
                ),
                TRUE
            );
            capi_sig.reverse();
            assert_eq!(
                NCryptVerifySignature(
                    h_nkey,
                    (&mut pad as *mut Pkcs1PaddingInfo).cast::<c_void>(),
                    digest.as_ptr(),
                    32,
                    capi_sig.as_ptr(),
                    capi_sig.len() as u32,
                    NCRYPT_PAD_PKCS1_FLAG
                ),
                ERROR_SUCCESS
            );
            capi_sig[0] ^= 0x01;
            assert_eq!(
                NCryptVerifySignature(
                    h_nkey,
                    (&mut pad as *mut Pkcs1PaddingInfo).cast::<c_void>(),
                    digest.as_ptr(),
                    32,
                    capi_sig.as_ptr(),
                    capi_sig.len() as u32,
                    NCRYPT_PAD_PKCS1_FLAG
                ),
                NTE_BAD_SIGNATURE
            );

            // Positive 2: optional phProvider = NULL, hLegacyKey = 0, explicit AT_KEYEXCHANGE.
            let mut h_nkx = 0usize;
            assert_eq!(
                NCryptTranslateHandle(null_mut(), &mut h_nkx, h_capi_prov, 0, AT_KEYEXCHANGE, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptIsKeyHandle(h_nkx), TRUE);
            assert_eq!(NCryptFreeObject(h_nkx), ERROR_SUCCESS);

            // Non-exportable CAPI key honestly fails with NTE_BAD_KEY_STATE (no bypass).
            let mut h_nonexp_prov = 0usize;
            assert_eq!(
                CryptAcquireContextW(
                    &mut h_nonexp_prov,
                    null(),
                    null(),
                    PROV_RSA_AES,
                    CRYPT_VERIFYCONTEXT
                ),
                TRUE
            );
            let mut h_nonexp_key = 0usize;
            assert_eq!(
                CryptGenKey(h_nonexp_prov, AT_KEYEXCHANGE, 1024 << 16, &mut h_nonexp_key),
                TRUE
            );
            let mut h_fail_key = 0usize;
            assert_eq!(
                NCryptTranslateHandle(
                    null_mut(),
                    &mut h_fail_key,
                    h_nonexp_prov,
                    h_nonexp_key,
                    0,
                    0
                ),
                NTE_BAD_KEY_STATE
            );
            assert_eq!(h_fail_key, 0);
            assert_eq!(CryptDestroyKey(h_nonexp_key), TRUE);
            assert_eq!(CryptReleaseContext(h_nonexp_prov, 0), TRUE);

            assert_eq!(CryptDestroyHash(h_hash), TRUE);
            assert_eq!(NCryptFreeObject(h_nkey), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(h_nprov), ERROR_SUCCESS);
            assert_eq!(CryptDestroyKey(h_sig_key), TRUE);
            assert_eq!(CryptDestroyKey(h_kx_key), TRUE);
            assert_eq!(CryptReleaseContext(h_capi_prov, 0), TRUE);
        }
    }

    #[test]
    fn translate_handle_opens_preexisting_persisted_cng_key() {
        unsafe {
            let mut h_ksp = 0usize;
            assert_eq!(
                NCryptOpenStorageProvider(&mut h_ksp, null(), 0),
                ERROR_SUCCESS
            );
            let cname = to_wide_z("retail50_persisted_cng_bridge");
            let ecdsa_w = to_wide_z("ECDSA_P256");
            let mut h_created = 0usize;
            assert_eq!(
                NCryptCreatePersistedKey(
                    h_ksp,
                    &mut h_created,
                    ecdsa_w.as_ptr(),
                    cname.as_ptr(),
                    0,
                    NCRYPT_OVERWRITE_KEY_FLAG
                ),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptFinalizeKey(h_created, 0), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(h_created), ERROR_SUCCESS);

            // CAPI handle pointing to the same container name opens the persisted CNG key.
            let mut h_capi = 0usize;
            assert_eq!(
                CryptAcquireContextW(
                    &mut h_capi,
                    cname.as_ptr(),
                    null(),
                    PROV_RSA_AES,
                    CRYPT_VERIFYCONTEXT
                ),
                TRUE
            );
            let mut h_tprov = 0usize;
            let mut h_tkey = 0usize;
            assert_eq!(
                NCryptTranslateHandle(&mut h_tprov, &mut h_tkey, h_capi, 0, 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(NCryptIsKeyHandle(h_tkey), TRUE);

            let mut alg_buf = [0u8; 64];
            let mut cb = 0u32;
            let prop_alg = to_wide_z("Algorithm Name");
            assert_eq!(
                NCryptGetProperty(
                    h_tkey,
                    prop_alg.as_ptr(),
                    alg_buf.as_mut_ptr(),
                    alg_buf.len() as u32,
                    &mut cb,
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(alg_buf.as_ptr().cast::<u16>()), "ECDSA_P256");

            assert_eq!(NCryptDeleteKey(h_tkey, 0), ERROR_SUCCESS);
            assert_eq!(NCryptFreeObject(h_tprov), ERROR_SUCCESS);
            assert_eq!(CryptReleaseContext(h_capi, 0), TRUE);
            assert_eq!(NCryptFreeObject(h_ksp), ERROR_SUCCESS);
        }
    }
}
