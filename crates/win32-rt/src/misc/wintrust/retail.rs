//! Retail Windows 10 x64 `wintrust.dll` guest-local implementations replacing
//! Wine 12 stub declarations in `db/wine12_exports.tsv`.
//!
//! # Factual ABI & behavior evidence (retail Windows 10 x64 `wintrust.dll`, `xcrun llvm-objdump -p/-d`)
//! - `CryptSIPGetInfo` (retail `#3`, RVA `0x43930`):
//!   `(pSipInfo: *mut SIP_INFO) -> ()`.
//!   Writes `cbSize = 0x10` (`+0x00`), `cGuids = 6` (`+0x04`), and `rgGuids` (`+0x08`) pointing
//!   to the static 6-GUID built-in SIP subject-type table (RVA `0x5af10`, counted against the
//!   zero-terminated table at RVA `0x5d098`).
//! - `CryptSIPGetRegWorkingFlags` (retail `#4`, RVA `0x32c90`):
//!   `(pdwState: *mut u32) -> ()`.
//!   Direct tail-jump (`jmp 0x180005360`) to `WintrustGetRegPolicyFlags`.
//! - `MsCatConstructHashTag` (retail `#70`, RVA `0x12720`):
//!   `(cbDigest: u32, pbDigest: *const u8, ppwszMemberTag: *mut *mut u16) -> BOOL`.
//!   Allocates `(cbDigest * 2 + 1) * 2` bytes via `LocalAlloc(0, ...)`, formats each digest byte
//!   as two uppercase UTF-16LE hex characters (`"0123456789ABCDEF"`, RVA `0x5a100`) plus a NUL
//!   terminator, writes the pointer to `*ppwszMemberTag`, and returns `TRUE` (or sets
//!   `E_OUTOFMEMORY` and returns `FALSE` on allocation failure).
//! - `MsCatFreeHashTag` (retail `#71`, RVA `0x28460`):
//!   `(pwszMemberTag: *mut u16) -> ()`.
//!   Direct tail-jump to `LocalFree(pwszMemberTag)`.
//! - `TrustDecode` (retail `#86`, RVA `0x15ca0`):
//!   `(dwTrustType: u32, ppvStruct: *mut *mut c_void, pcbStruct: *mut u32, cbHint: u32,
//!   dwCertEncodingType: u32, lpszStructType: LPCSTR, pbEncoded: *const u8, cbEncoded: u32,
//!   dwFlags: u32) -> BOOL`.
//!   Allocates an initial decode buffer, invokes `crypt32!CryptDecodeObject`, retries once with
//!   the required size on `ERROR_MORE_DATA` (`0xea`), returns `TRUE` with `*ppvStruct` and
//!   `*pcbStruct` populated, or frees the temporary buffer and sets `*ppvStruct = NULL` on error.
//! - `TrustFreeDecode` (retail `#88`, RVA `0x25220`):
//!   `(dwTrustType: u32, ppvStruct: *mut *mut c_void) -> BOOL`.
//!   Frees `*ppvStruct` if non-null, clears `*ppvStruct = NULL`, and returns `TRUE`.
//! - `TrustFindIssuerCertificate` (retail `#87`, RVA `0x3df60`):
//!   `(pChildContext: PCCERT_CONTEXT, dwEncoding: u32, cStores: u32, rghStores: *const HCERTSTORE,
//!   psftVerifyAsOf: *const FILETIME, pdwConfidence: *mut u32, pdwError: *mut u32,
//!   dwReserved: u32) -> PCCERT_CONTEXT`.
//!   Validates non-null `pChildContext`, `rghStores`, `psftVerifyAsOf`, and `dwReserved == 0`;
//!   enumerates candidate issuers across `rghStores[0..cStores]` via
//!   `CertGetIssuerCertificateFromStore(..., CERT_STORE_SIGNATURE_FLAG=1)`; scores confidence
//!   bits (`CERT_CONFIDENCE_SIG` `0x10000000`, `CERT_CONFIDENCE_TIME` `0x01000000`,
//!   `CERT_CONFIDENCE_TIMENEST` `0x00100000`, `CERT_CONFIDENCE_AUTHIDEXT` `0x00010000` via AKI
//!   `2.5.29.1`/`2.5.29.35`, and `CERT_CONFIDENCE_HYGIENE` `0x00001000`) and error
//!   (`TRUST_E_CERT_SIGNATURE` `0x80096004` when signature fails); returns the highest-scoring
//!   duplicated issuer context (stopping early at `CERT_CONFIDENCE_HIGHEST` `0x11111000`).
//! - `TrustOpenStores` (retail `#90`, RVA `0x18220`):
//!   `(hProv: HCRYPTPROV, pcStores: *mut u32, prghStores: *mut HCERTSTORE, dwFlags: u32) -> BOOL`.
//!   Validates `pcStores != NULL` and `dwFlags == 0`; opens the 5 known stores from the table at
//!   RVA `0x6e110` (indices `0,1,2,3,5`: CU `ROOT`, CU `TRUST`, CU `CA`, CU `MY`, LM `MY`; CU
//!   `ROOT` is required or `TRUST_E_SYSTEM_ERROR` `0x80096001`); when `prghStores == NULL` writes
//!   `*pcStores = count`, sets `ERROR_MORE_DATA`, closes temporary handles, and returns `TRUE`;
//!   when `prghStores != NULL && *pcStores < count` writes `*pcStores = count`, sets
//!   `ERROR_MORE_DATA`, closes temporary handles, and returns `FALSE`; otherwise copies handles.
//! - `WTHelperCheckCertUsage` (retail `#97`, RVA `0x3e920`):
//!   `(pCertContext: PCCERT_CONTEXT, pszOID: LPCSTR) -> BOOL`.
//!   Two-pass EKU check via `CertGetEnhancedKeyUsage`: pass 1 (`EXT_ONLY=2`) requires `pszOID`
//!   when an EKU extension is present; pass 2 (`PROP_ONLY=4`) rejects
//!   `szOID_YESNO_TRUST_ATTR` (`"1.3.6.1.4.1.311.10.4.1"`) and requires `pszOID` when an EKU
//!   property is present. Failures set `CERT_E_WRONG_USAGE` (`0x800B0110`).
//! - `WTHelperGetAgencyInfo` (retail `#98`, RVA `0x3ea90`):
//!   `(pCert: PCCERT_CONTEXT, pcbAgencyInfo: *mut u32, pAgencyInfo: *mut SPC_SP_AGENCY_INFO) -> BOOL`.
//!   Locates extension `SPC_SP_AGENCY_INFO_OBJID` (`"1.3.6.1.4.1.311.2.1.10"`) and decodes it
//!   via `CryptDecodeObject(X509_ASN_ENCODING, SPC_SP_AGENCY_INFO_STRUCT=2000, ...)`. Sets
//!   `ERROR_INSUFFICIENT_BUFFER` (`122`) with `*pcbAgencyInfo = required` when `pAgencyInfo` is
//!   null or too small.
//! - `WTHelperIsInRootStore` (retail `#108`, RVA `0x3eec0`):
//!   `(pProvData: *const CRYPT_PROVIDER_DATA, pCertContext: PCCERT_CONTEXT) -> BOOL`.
//!   Checks `pProvData->chStores >= 1` (`+0x58`), takes `hRoot = pProvData->pahStores[0]`
//!   (`+0x60`), returns `TRUE` immediately if `pCertContext->hCertStore == hRoot` (`+0x20`), or
//!   looks up `pCertContext`'s SHA-1 thumbprint (`CERT_SHA1_HASH_PROP_ID=3`) in `hRoot` via
//!   `CertFindCertificateInStore(..., CERT_FIND_SHA1_HASH=0x10000, ...)`.
//! - `WTHelperOpenKnownStores` (retail `#109`, RVA `0x17ef0`):
//!   `(pProvData: *mut CRYPT_PROVIDER_DATA) -> BOOL`.
//!   Honors `WTD_CHOICE_CERT` (`5`) `WINTRUST_CERT_INFO.dwFlags` (`+0x28` when `cbStruct > 0x28`):
//!   `WTCI_DONT_OPEN_STORES` (`1`) appends an in-memory store, `WTCI_OPEN_ONLY_ROOT` (`2`) appends
//!   only CU `ROOT`, and otherwise appends all stores opened by `TrustOpenStores` into
//!   `pProvData->chStores`/`pahStores` via the provider's store-chain utility (`SoftpubCleanup`
//!   releases them cleanly).
//!
//! # Reassessed & withheld `wintrust.dll` Wine 12 stubs (4 of 16 remain withheld)
//! - `AddPersonalTrustDBPages` (retail `#13`, RVA `0x47260`): unconditionally calls
//!   `SetLastError(ERROR_CALL_NOT_IMPLEMENTED)` (`0x78`) and returns `FALSE` — retired
//!   failure-only stub in retail Windows 10 x64.
//! - `CatalogCompactHashDatabase` (retail `#14`, RVA `0x282e0`): retired inert `mov eax, 1; ret`
//!   that ignores all arguments and unconditionally returns `TRUE` — withheld to avoid inert
//!   unconditional success.
//! - `CryptCATAdminPauseServiceForBackup` (retail `#24`, RVA `0x408a0`): calls
//!   `RPCRT4!NdrClientCall3` against the external Windows `cryptsvc` RPC service — no local guest
//!   service exists.
//! - `CryptCATVerifyMember` (retail `#2`, RVA `0x40010`): validates parameters and then
//!   unconditionally returns `FALSE` — retired failure-only stub in retail Windows 10 x64.
//!
//! # Scope and limitations
//! - Uses existing guest `crypt32`, `kernel32`, and `wintrust` providers only.
//! - `TrustFindIssuerCertificate` does not perform network AIA retrieval (`cryptnet.dll` URL
//!   fetching at retail RVA `0x3db80` is omitted offline).
//! - Protected system stores (`ROOT`, `TRUST`, `CA`) opened by `TrustOpenStores` /
//!   `WTHelperOpenKnownStores` use `CERT_STORE_READONLY_FLAG` to preserve store ACLs.
//! - `TrustFreeDecode` only frees pointers allocated by `TrustDecode` and rejects foreign or
//!   double-freed addresses with `ERROR_INVALID_PARAMETER`.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::guest::{Guest, INVALID};
use super::{
    decode_oid_str, der_children_bounded, parse_der_elem, parse_x509_cert, CertContext, CertInfo,
    CryptDataBlob, CryptProviderData, WTD_CHOICE_CERT, X509_ASN_ENCODING,
};
use crate::kernel32::memory::{LocalAlloc, LocalFree};
use crate::misc::crypt32;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{err, BOOL, E_OUTOFMEMORY, FALSE, LPCSTR, TRUE};
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr::{null, null_mut};
use std::sync::{LazyLock, Mutex};

const LPTR: u32 = 0x0040;
const MAX_HASH_TAG_BYTES: u32 = 1024 * 1024;
const MAX_DECODE_INPUT: u32 = 16 * 1024 * 1024;
const MAX_DECODE_ALLOC: u32 = 16 * 1024 * 1024;
const MAX_CERT_DER_BYTES: usize = 4 * 1024 * 1024;
const MAX_STORES: u32 = 64;
const MAX_CERTS_PER_STORE: usize = 4096;
const MAX_EKU_BUFFER: u32 = 64 * 1024;

const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
const TRUST_E_SYSTEM_ERROR: u32 = 0x8009_6001;
const TRUST_E_CERT_SIGNATURE: u32 = 0x8009_6004;
const CERT_E_WRONG_USAGE: u32 = 0x800B_0110;

const CERT_STORE_PROV_MEMORY: usize = 2;
const CERT_STORE_PROV_SYSTEM_W: usize = 10;
const CERT_STORE_NO_CRYPT_RELEASE_FLAG: u32 = 0x0000_0001;
const CERT_STORE_OPEN_EXISTING_FLAG: u32 = 0x0000_4000;
const CERT_STORE_READONLY_FLAG: u32 = 0x0000_8000;
const CERT_SYSTEM_STORE_CURRENT_USER: u32 = 0x0001_0000;
const CERT_SYSTEM_STORE_LOCAL_MACHINE: u32 = 0x0002_0000;

const CERT_SHA1_HASH_PROP_ID: u32 = 3;
const CERT_FIND_SHA1_HASH: u32 = 0x0001_0000;
const CERT_STORE_SIGNATURE_FLAG: u32 = 0x0000_0001;
const CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG: u32 = 0x0000_0002;
const CERT_FIND_PROP_ONLY_ENHKEY_USAGE_FLAG: u32 = 0x0000_0004;

const CERT_CONFIDENCE_SIG: u32 = 0x1000_0000;
const CERT_CONFIDENCE_TIME: u32 = 0x0100_0000;
const CERT_CONFIDENCE_TIMENEST: u32 = 0x0010_0000;
const CERT_CONFIDENCE_AUTHIDEXT: u32 = 0x0001_0000;
const CERT_CONFIDENCE_HYGIENE: u32 = 0x0000_1000;
const CERT_CONFIDENCE_HIGHEST: u32 = 0x1111_1000;

const X509_AUTHORITY_KEY_ID: usize = 9;
const X509_AUTHORITY_KEY_ID2: usize = 31;
const SPC_SP_AGENCY_INFO_STRUCT: usize = 2000;
const CERT_ALT_NAME_DIRECTORY_NAME: u32 = 5;
const CRYPT_DECODE_NOCOPY_FLAG: u32 = 0x0000_0001;

const WTCI_DONT_OPEN_STORES: u32 = 0x0000_0001;
const WTCI_OPEN_ONLY_ROOT: u32 = 0x0000_0002;

const OID_SPC_SP_AGENCY_INFO: &str = "1.3.6.1.4.1.311.2.1.10";
const OID_YESNO_TRUST_ATTR: &str = "1.3.6.1.4.1.311.10.4.1";
const OID_AKI_V1: &str = "2.5.29.1";
const OID_AKI_V2: &str = "2.5.29.35";

const PROVIDER_SIZE: usize = size_of::<CryptProviderData>();

const _: () = {
    assert!(size_of::<CertContext>() == 40);
    assert!(offset_of!(CertContext, p_cert_info) == 0x18);
    assert!(offset_of!(CertContext, h_cert_store) == 0x20);
    assert!(offset_of!(CertInfo, serial_number) == 0x08);
    assert!(offset_of!(CertInfo, issuer) == 0x30);
    assert!(offset_of!(CertInfo, c_extension) == 0xc0);
    assert!(offset_of!(CertInfo, rg_extension) == 0xc8);
    assert!(PROVIDER_SIZE == 224);
    assert!(offset_of!(CryptProviderData, p_wintrust_data) == 0x08);
    assert!(offset_of!(CryptProviderData, h_prov) == 0x28);
    assert!(offset_of!(CryptProviderData, ch_stores) == 0x58);
    assert!(offset_of!(CryptProviderData, pah_stores) == 0x60);
    assert!(offset_of!(CryptProviderData, dw_encoding) == 0x68);
};

// Static 6-GUID built-in SIP subject table matching retail Windows 10 x64 wintrust.dll (RVA 0x5af10).
static SIP_GUIDS: [[u8; 16]; 6] = [
    // {c689aab8-8e78-11d0-8c47-00c04fc295ee} CRYPT_SUBJTYPE_CABINET_IMAGE
    [
        0xb8, 0xaa, 0x89, 0xc6, 0x78, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0x00, 0xc0, 0x4f, 0xc2, 0x95,
        0xee,
    ],
    // {c689aaba-8e78-11d0-8c47-00c04fc295ee} CRYPT_SUBJTYPE_JAVACLASS_IMAGE
    [
        0xba, 0xaa, 0x89, 0xc6, 0x78, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0x00, 0xc0, 0x4f, 0xc2, 0x95,
        0xee,
    ],
    // {de351a42-8e59-11d0-8c47-00c04fc295ee} CRYPT_SUBJTYPE_CATALOG_IMAGE
    [
        0x42, 0x1a, 0x35, 0xde, 0x59, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0x00, 0xc0, 0x4f, 0xc2, 0x95,
        0xee,
    ],
    // {de351a43-8e59-11d0-8c47-00c04fc295ee} CRYPT_SUBJTYPE_CTL_IMAGE
    [
        0x43, 0x1a, 0x35, 0xde, 0x59, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0x00, 0xc0, 0x4f, 0xc2, 0x95,
        0xee,
    ],
    // {9ba61d3f-e73a-11d0-8cd2-00c04fc295ee} CRYPT_SUBJTYPE_SSPKG_IMAGE
    [
        0x3f, 0x1d, 0xa6, 0x9b, 0x3a, 0xe7, 0xd0, 0x11, 0x8c, 0xd2, 0x00, 0xc0, 0x4f, 0xc2, 0x95,
        0xee,
    ],
    // {18b3c141-ae0d-40f9-9465-e542afc1abc7} built-in SIP subject #6
    [
        0x41, 0xc1, 0xb3, 0x18, 0x0d, 0xae, 0xf9, 0x40, 0x94, 0x65, 0xe5, 0x42, 0xaf, 0xc1, 0xab,
        0xc7,
    ],
];

// Known store table matching retail RVA 0x6e110 (TrustOpenStores visits indices 0, 1, 2, 3, 5).
const KNOWN_STORES: [(u32, &str, bool); 5] = [
    (CERT_SYSTEM_STORE_CURRENT_USER, "ROOT", true),
    (CERT_SYSTEM_STORE_CURRENT_USER, "TRUST", true),
    (CERT_SYSTEM_STORE_CURRENT_USER, "CA", true),
    (CERT_SYSTEM_STORE_CURRENT_USER, "MY", false),
    (CERT_SYSTEM_STORE_LOCAL_MACHINE, "MY", false),
];

// Track allocations returned by TrustDecode so TrustFreeDecode never frees foreign pointers.
static DECODE_ALLOCS: LazyLock<Mutex<HashSet<usize>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

unsafe fn open_known_store(h_prov: usize, index: usize) -> *mut c_void {
    let Some(&(location, name, protected)) = KNOWN_STORES.get(index) else {
        return null_mut();
    };
    let wide = to_wide_z(name);
    let ro_flags = location | CERT_STORE_READONLY_FLAG | CERT_STORE_NO_CRYPT_RELEASE_FLAG;
    if protected {
        return crypt32::CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W as *const u8,
            0,
            h_prov,
            ro_flags,
            wide.as_ptr().cast(),
        );
    }
    let rw_flags = location | CERT_STORE_OPEN_EXISTING_FLAG | CERT_STORE_NO_CRYPT_RELEASE_FLAG;
    let store = crypt32::CertOpenStore(
        CERT_STORE_PROV_SYSTEM_W as *const u8,
        0,
        h_prov,
        rw_flags,
        wide.as_ptr().cast(),
    );
    if !store.is_null() {
        return store;
    }
    crypt32::CertOpenStore(
        CERT_STORE_PROV_SYSTEM_W as *const u8,
        0,
        h_prov,
        ro_flags,
        wide.as_ptr().cast(),
    )
}

unsafe fn close_stores(handles: &[*mut c_void]) {
    for &h in handles {
        if !h.is_null() {
            crypt32::CertCloseStore(h, 0);
        }
    }
}

/// Extract an X.509 v3 extension's OCTET STRING payload from `p_cert_info.rg_extension` first,
/// falling back to parsing `p_cert_context.pb_cert_encoded` when `CertCreateCertificateContext`
/// leaves `rg_extension` empty.
unsafe fn find_cert_extension_bytes(
    cert_ctx: Guest,
    cert_info: Guest,
    oid: &str,
) -> Option<Vec<u8>> {
    let c_ext = cert_info.u32(offset_of!(CertInfo, c_extension)).ok()?;
    let rg_ext = cert_info.pointer(offset_of!(CertInfo, rg_extension)).ok()?;
    if c_ext > 0 && c_ext <= 256 && rg_ext.0 != 0 {
        for i in 0..c_ext as usize {
            let ext_g = rg_ext.add(i * 32).ok()?;
            if ext_g.pointer(0).ok()?.ascii(256).ok()? != oid {
                continue;
            }
            let cb = ext_g.u32(16).ok()? as usize;
            let pb = ext_g.pointer(24).ok()?;
            return pb.bytes(cb, MAX_CERT_DER_BYTES).ok();
        }
    }

    let cb_der = cert_ctx
        .u32(offset_of!(CertContext, cb_cert_encoded))
        .ok()? as usize;
    if cb_der == 0 || cb_der > MAX_CERT_DER_BYTES {
        return None;
    }
    let pb_der = cert_ctx
        .pointer(offset_of!(CertContext, pb_cert_encoded))
        .ok()?;
    let der = pb_der.bytes(cb_der, MAX_CERT_DER_BYTES).ok()?;
    let (outer, rest) = parse_der_elem(&der)?;
    if !rest.is_empty() {
        return None;
    }
    let parsed = parse_x509_cert(outer)?;
    let (tbs_elem, _) = parse_der_elem(parsed.tbs_raw)?;
    if tbs_elem.tag != 0x30 {
        return None;
    }
    let tbs_kids = der_children_bounded(tbs_elem.val, 16)?;
    let start = usize::from(tbs_kids.first().is_some_and(|e| e.tag == 0xa0));
    let explicit = tbs_kids.iter().skip(start + 6).find(|e| e.tag == 0xa3)?;
    let (ext_seq, _) = parse_der_elem(explicit.val)?;
    if ext_seq.tag != 0x30 {
        return None;
    }
    for ext in der_children_bounded(ext_seq.val, 256)? {
        if ext.tag != 0x30 {
            continue;
        }
        let kids = der_children_bounded(ext.val, 4)?;
        if kids.len() < 2 || kids[0].tag != 0x06 {
            continue;
        }
        if decode_oid_str(kids[0].val) != oid {
            continue;
        }
        let val_elem = if kids.len() == 2 {
            kids[1]
        } else if kids[1].tag == 0x01 {
            kids[2]
        } else {
            continue;
        };
        if val_elem.tag == 0x04 {
            return Some(val_elem.val.to_vec());
        }
    }
    None
}

unsafe fn decode_local_struct(
    dw_encoding: u32,
    struct_type: usize,
    encoded: &[u8],
) -> Option<Vec<u8>> {
    if encoded.is_empty() || encoded.len() > MAX_DECODE_INPUT as usize {
        return None;
    }
    let mut cb: u32 = 0;
    let ok = crypt32::CryptDecodeObject(
        dw_encoding,
        struct_type as LPCSTR,
        encoded.as_ptr(),
        encoded.len() as u32,
        CRYPT_DECODE_NOCOPY_FLAG,
        null_mut(),
        &mut cb,
    );
    if ok == FALSE || cb == 0 || cb > MAX_DECODE_ALLOC {
        return None;
    }
    let mut buf = vec![0u8; cb as usize];
    let ok = crypt32::CryptDecodeObject(
        dw_encoding,
        struct_type as LPCSTR,
        encoded.as_ptr(),
        encoded.len() as u32,
        CRYPT_DECODE_NOCOPY_FLAG,
        buf.as_mut_ptr().cast(),
        &mut cb,
    );
    if ok == FALSE {
        return None;
    }
    Some(buf)
}

unsafe fn check_aki_v1_match(
    dw_encoding: u32,
    child_ctx: Guest,
    child_info: Guest,
    issuer_info: Guest,
) -> bool {
    let Some(ext_bytes) = find_cert_extension_bytes(child_ctx, child_info, OID_AKI_V1) else {
        return false;
    };
    let Some(buf) = decode_local_struct(dw_encoding, X509_AUTHORITY_KEY_ID, &ext_bytes) else {
        return false;
    };
    if buf.len() < 48 {
        return false;
    }
    let aki = Guest::new(buf.as_ptr());
    let issuer_cb = aki.u32(0x10).unwrap_or(0);
    let serial_cb = aki.u32(0x20).unwrap_or(0);
    if issuer_cb == 0 || serial_cb == 0 {
        return false;
    }
    let Ok(aki_issuer) = aki.add(0x10) else {
        return false;
    };
    let Ok(aki_serial) = aki.add(0x20) else {
        return false;
    };
    let Ok(iss_name) = issuer_info.add(offset_of!(CertInfo, issuer)) else {
        return false;
    };
    let Ok(iss_serial) = issuer_info.add(offset_of!(CertInfo, serial_number)) else {
        return false;
    };
    crypt32::CertCompareCertificateName(dw_encoding, aki_issuer.ptr(), iss_name.ptr()) != FALSE
        && crypt32::CertCompareIntegerBlob(aki_serial.ptr(), iss_serial.ptr()) != FALSE
}

unsafe fn check_aki_v2_match(
    dw_encoding: u32,
    child_ctx: Guest,
    child_info: Guest,
    issuer_info: Guest,
) -> bool {
    let Some(ext_bytes) = find_cert_extension_bytes(child_ctx, child_info, OID_AKI_V2) else {
        return false;
    };
    let Some(buf) = decode_local_struct(dw_encoding, X509_AUTHORITY_KEY_ID2, &ext_bytes) else {
        return false;
    };
    if buf.len() < 48 {
        return false;
    }
    let aki2 = Guest::new(buf.as_ptr());
    let c_alt = aki2.u32(0x10).unwrap_or(0) as usize;
    let Ok(rg_alt) = aki2.pointer(0x18) else {
        return false;
    };
    if c_alt == 0 || c_alt > 128 || rg_alt.0 == 0 {
        return false;
    }
    let mut dir_name_blob = None;
    for i in 0..c_alt {
        let Ok(entry) = rg_alt.add(i * 24) else {
            return false;
        };
        if entry.u32(0).unwrap_or(0) == CERT_ALT_NAME_DIRECTORY_NAME {
            dir_name_blob = entry.add(8).ok();
            break;
        }
    }
    let Some(aki_issuer) = dir_name_blob else {
        return false;
    };
    let Ok(aki_serial) = aki2.add(0x20) else {
        return false;
    };
    let Ok(iss_name) = issuer_info.add(offset_of!(CertInfo, issuer)) else {
        return false;
    };
    let Ok(iss_serial) = issuer_info.add(offset_of!(CertInfo, serial_number)) else {
        return false;
    };
    crypt32::CertCompareCertificateName(dw_encoding, aki_issuer.ptr(), iss_name.ptr()) != FALSE
        && crypt32::CertCompareIntegerBlob(aki_serial.ptr(), iss_serial.ptr()) != FALSE
}

unsafe fn score_issuer_confidence(
    dw_encoding: u32,
    child_ctx: Guest,
    child_info: Guest,
    issuer_ctx: Guest,
    verify_time: &[u8; 8],
    sig_check_flags: u32,
) -> (u32, u32) {
    let mut conf = 0u32;
    if (sig_check_flags & CERT_STORE_SIGNATURE_FLAG) == 0 {
        conf |= CERT_CONFIDENCE_SIG;
    }
    let Ok(issuer_info) = issuer_ctx.pointer(offset_of!(CertContext, p_cert_info)) else {
        return (
            conf,
            if conf & CERT_CONFIDENCE_SIG == 0 {
                TRUST_E_CERT_SIGNATURE
            } else {
                0
            },
        );
    };
    if issuer_info.span(size_of::<CertInfo>(), false).is_err() {
        return (
            conf,
            if conf & CERT_CONFIDENCE_SIG == 0 {
                TRUST_E_CERT_SIGNATURE
            } else {
                0
            },
        );
    }
    if crypt32::CertVerifyTimeValidity(verify_time.as_ptr().cast(), issuer_info.ptr()) == 0 {
        conf |= CERT_CONFIDENCE_TIME;
    }
    if crypt32::CertVerifyValidityNesting(child_info.ptr(), issuer_info.ptr()) != FALSE {
        conf |= CERT_CONFIDENCE_TIMENEST;
    }
    if check_aki_v1_match(dw_encoding, child_ctx, child_info, issuer_info)
        || check_aki_v2_match(dw_encoding, child_ctx, child_info, issuer_info)
    {
        conf |= CERT_CONFIDENCE_AUTHIDEXT;
    }
    if (conf & CERT_CONFIDENCE_SIG) == 0 {
        (conf, TRUST_E_CERT_SIGNATURE)
    } else {
        if conf & CERT_CONFIDENCE_AUTHIDEXT != 0 {
            conf |= CERT_CONFIDENCE_HYGIENE;
        }
        (conf, 0)
    }
}

unsafe fn query_eku_oids(
    p_cert_context: *const c_void,
    dw_flags: u32,
) -> Result<Option<Vec<String>>, u32> {
    let mut cb: u32 = 0;
    set_last_error(0);
    let ok = crypt32::CertGetEnhancedKeyUsage(p_cert_context, dw_flags, null_mut(), &mut cb);
    let status = last_error();
    if ok == FALSE {
        if status == CRYPT_E_NOT_FOUND {
            return Ok(None);
        }
        return Err(if status != 0 { status } else { INVALID });
    }
    if cb == 0 || status == CRYPT_E_NOT_FOUND {
        return Ok(None);
    }
    if cb < 16 || cb > MAX_EKU_BUFFER {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mut buf = vec![0u8; cb as usize];
    set_last_error(0);
    let ok = crypt32::CertGetEnhancedKeyUsage(
        p_cert_context,
        dw_flags,
        buf.as_mut_ptr().cast(),
        &mut cb,
    );
    let status = last_error();
    if ok == FALSE {
        return Err(if status != 0 { status } else { INVALID });
    }
    let usage = Guest::new(buf.as_ptr());
    let count = usage.u32(0).map_err(|_| err::ERROR_INVALID_DATA)? as usize;
    if count == 0 {
        return if status == CRYPT_E_NOT_FOUND {
            Ok(None)
        } else {
            Ok(Some(Vec::new()))
        };
    }
    if count > 1024 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let ptr_arr = usage.pointer(8).map_err(|_| err::ERROR_INVALID_DATA)?;
    let mut oids = Vec::with_capacity(count);
    for i in 0..count {
        let oid_ptr = ptr_arr
            .pointer(i * 8)
            .map_err(|_| err::ERROR_INVALID_DATA)?;
        let oid = oid_ptr.ascii(256).map_err(|_| err::ERROR_INVALID_DATA)?;
        oids.push(oid);
    }
    Ok(Some(oids))
}

// ---------------------------------------------------------------------------
// Exported Win64 retail functions must precede the test module for build.rs.
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CryptSIPGetInfo(p_sip_info: *mut c_void) {
    let out = Guest::new(p_sip_info);
    if out.span(16, true).is_err() {
        set_last_error(INVALID);
        return;
    }
    let _ = out.put_u32(0, 16);
    let _ = out.put_u32(4, SIP_GUIDS.len() as u32);
    let _ = out.put_ptr(8, Guest::new(SIP_GUIDS.as_ptr()));
}

pub unsafe extern "win64" fn CryptSIPGetRegWorkingFlags(pdw_state: *mut u32) {
    super::registration::WintrustGetRegPolicyFlags(pdw_state);
}

pub unsafe extern "win64" fn MsCatConstructHashTag(
    cb_digest: u32,
    pb_digest: *const u8,
    ppwsz_member_tag: *mut *mut u16,
) -> BOOL {
    let out = Guest::new(ppwsz_member_tag);
    if out.span(8, true).is_err() {
        set_last_error(INVALID);
        return FALSE;
    }
    if cb_digest > MAX_HASH_TAG_BYTES {
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    }
    let digest = if cb_digest == 0 {
        Vec::new()
    } else {
        match Guest::new(pb_digest).bytes(cb_digest as usize, MAX_HASH_TAG_BYTES as usize) {
            Ok(bytes) => bytes,
            Err(code) => {
                set_last_error(code);
                return FALSE;
            }
        }
    };
    let Some(byte_len) = digest
        .len()
        .checked_mul(2)
        .and_then(|chars| chars.checked_add(1))
        .and_then(|units| units.checked_mul(2))
    else {
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    };
    let mem = LocalAlloc(0, byte_len);
    if mem.is_null() {
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = Vec::with_capacity(byte_len);
    for byte in digest {
        let hi = u16::from(HEX[(byte >> 4) as usize]);
        let lo = u16::from(HEX[(byte & 0x0f) as usize]);
        encoded.extend_from_slice(&hi.to_le_bytes());
        encoded.extend_from_slice(&lo.to_le_bytes());
    }
    encoded.extend_from_slice(&0u16.to_le_bytes());
    if Guest::new(mem).write(0, &encoded).is_err() || out.put_ptr(0, Guest::new(mem)).is_err() {
        LocalFree(mem);
        set_last_error(INVALID);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn MsCatFreeHashTag(pwsz_member_tag: *mut u16) {
    let _ = LocalFree(pwsz_member_tag.cast());
}

pub unsafe extern "win64" fn TrustDecode(
    _dw_trust_type: u32,
    ppv_struct: *mut *mut c_void,
    pcb_struct: *mut u32,
    cb_hint: u32,
    dw_cert_encoding_type: u32,
    lpsz_struct_type: LPCSTR,
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
) -> BOOL {
    let out_ptr = Guest::new(ppv_struct);
    let out_cb = Guest::new(pcb_struct);
    if out_ptr.span(8, true).is_err()
        || out_cb.span(4, true).is_err()
        || spans_overlap(out_ptr.0, 8, out_cb.0, 4)
        || lpsz_struct_type.is_null()
        || cb_encoded > MAX_DECODE_INPUT
        || (cb_encoded > 0
            && Guest::new(pb_encoded)
                .span(cb_encoded as usize, false)
                .is_err())
    {
        set_last_error(INVALID);
        return FALSE;
    }
    if (lpsz_struct_type as usize) > 0xffff && Guest::new(lpsz_struct_type).ascii(256).is_err() {
        set_last_error(INVALID);
        return FALSE;
    }
    if out_ptr.put_ptr(0, Guest(0)).is_err() {
        set_last_error(INVALID);
        return FALSE;
    }
    if cb_hint > MAX_DECODE_ALLOC {
        set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }

    let mut cap = if cb_hint == 0 {
        let mut required: u32 = 0;
        let ok = crypt32::CryptDecodeObject(
            dw_cert_encoding_type,
            lpsz_struct_type,
            pb_encoded,
            cb_encoded,
            dw_flags,
            null_mut(),
            &mut required,
        );
        if ok == FALSE {
            return FALSE;
        }
        if required == 0 {
            set_last_error(err::ERROR_INVALID_DATA);
            return FALSE;
        }
        if required > MAX_DECODE_ALLOC {
            set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        required
    } else {
        cb_hint
    };

    for attempt in 0..2 {
        let buf = LocalAlloc(LPTR, cap as usize);
        if buf.is_null() {
            set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        let mut actual = cap;
        set_last_error(0);
        let ok = crypt32::CryptDecodeObject(
            dw_cert_encoding_type,
            lpsz_struct_type,
            pb_encoded,
            cb_encoded,
            dw_flags,
            buf,
            &mut actual,
        );
        if ok != FALSE && actual <= cap {
            DECODE_ALLOCS.lock().unwrap().insert(buf as usize);
            if out_ptr.put_ptr(0, Guest::new(buf)).is_err() || out_cb.put_u32(0, actual).is_err() {
                DECODE_ALLOCS.lock().unwrap().remove(&(buf as usize));
                LocalFree(buf);
                let _ = out_ptr.put_ptr(0, Guest(0));
                set_last_error(INVALID);
                return FALSE;
            }
            return TRUE;
        }
        let status = last_error();
        LocalFree(buf);
        if (ok != FALSE || status == err::ERROR_MORE_DATA)
            && actual > cap
            && actual <= MAX_DECODE_ALLOC
            && attempt == 0
        {
            cap = actual;
            continue;
        }
        if actual > MAX_DECODE_ALLOC {
            set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        } else if status != 0 {
            set_last_error(status);
        }
        return FALSE;
    }

    FALSE
}

pub unsafe extern "win64" fn TrustFreeDecode(
    _dw_trust_type: u32,
    ppv_struct: *mut *mut c_void,
) -> BOOL {
    let slot = Guest::new(ppv_struct);
    let Ok(ptr) = slot.pointer(0) else {
        set_last_error(INVALID);
        return FALSE;
    };
    if slot.span(8, true).is_err() {
        set_last_error(INVALID);
        return FALSE;
    }
    if ptr.0 == 0 {
        return TRUE;
    }
    if !DECODE_ALLOCS.lock().unwrap().remove(&ptr.0) {
        set_last_error(INVALID);
        return FALSE;
    }
    if slot.put_ptr(0, Guest(0)).is_err() {
        DECODE_ALLOCS.lock().unwrap().insert(ptr.0);
        set_last_error(INVALID);
        return FALSE;
    }
    if !LocalFree(ptr.ptr()).is_null() {
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn TrustFindIssuerCertificate(
    p_child_context: *const c_void,
    dw_encoding: u32,
    c_stores: u32,
    rgh_stores: *const *mut c_void,
    psft_verify_as_of: *const c_void,
    pdw_confidence: *mut u32,
    pdw_error: *mut u32,
    dw_reserved: u32,
) -> *mut c_void {
    let child = Guest::new(p_child_context);
    let stores = Guest::new(rgh_stores);
    let verify_slot = Guest::new(psft_verify_as_of);
    let conf_out = Guest::new(pdw_confidence);
    let err_out = Guest::new(pdw_error);

    if p_child_context.is_null()
        || rgh_stores.is_null()
        || psft_verify_as_of.is_null()
        || dw_reserved != 0
        || c_stores > MAX_STORES
        || child.span(size_of::<CertContext>(), false).is_err()
        || stores.span(c_stores as usize * 8, false).is_err()
        || (!pdw_confidence.is_null() && conf_out.span(4, true).is_err())
        || (!pdw_error.is_null() && err_out.span(4, true).is_err())
    {
        set_last_error(INVALID);
        return null_mut();
    }
    let Ok(verify_time) = verify_slot.read::<8>(0) else {
        set_last_error(INVALID);
        return null_mut();
    };
    let Ok(child_info) = child.pointer(offset_of!(CertContext, p_cert_info)) else {
        set_last_error(INVALID);
        return null_mut();
    };
    // Crypt32 reads the encoded certificate and issuer name during signature
    // verification and CERT_FIND_ISSUER_OF. Validate both nested spans.
    let valid_data = |base: Guest, length: usize, data: usize| {
        let Ok(n) = base.u32(length) else {
            return false;
        };
        n != 0
            && n as usize <= MAX_CERT_DER_BYTES
            && base
                .pointer(data)
                .is_ok_and(|p| p.span(n as usize, false).is_ok())
    };
    let issuer = offset_of!(CertInfo, issuer);
    if child_info.span(size_of::<CertInfo>(), false).is_err()
        || !valid_data(
            child,
            offset_of!(CertContext, cb_cert_encoded),
            offset_of!(CertContext, pb_cert_encoded),
        )
        || !valid_data(
            child_info,
            issuer,
            issuer + offset_of!(CryptDataBlob, pb_data),
        )
    {
        set_last_error(INVALID);
        return null_mut();
    }
    if !pdw_error.is_null() && err_out.put_u32(0, 0).is_err() {
        set_last_error(INVALID);
        return null_mut();
    }

    let mut best_cert: *mut c_void = null_mut();
    let mut best_conf: u32 = 0;
    let mut best_err: u32 = 0;

    for i in 0..c_stores as usize {
        let Ok(store) = stores.pointer(i * 8) else {
            break;
        };
        if store.0 == 0 {
            continue;
        }
        let mut prev: *mut c_void = null_mut();
        for _ in 0..MAX_CERTS_PER_STORE {
            let mut sig_flags = CERT_STORE_SIGNATURE_FLAG;
            let cand = crypt32::CertGetIssuerCertificateFromStore(
                store.ptr(),
                p_child_context,
                prev,
                &mut sig_flags,
            );
            prev = cand;
            if cand.is_null() {
                break;
            }
            let (cand_conf, cand_err) = score_issuer_confidence(
                dw_encoding,
                child,
                child_info,
                Guest::new(cand),
                &verify_time,
                sig_flags,
            );
            if cand_conf > best_conf {
                if !best_cert.is_null() {
                    crypt32::CertFreeCertificateContext(best_cert);
                }
                best_cert = crypt32::CertDuplicateCertificateContext(cand);
                best_conf = cand_conf;
                best_err = cand_err;
            }
            if cand_conf >= CERT_CONFIDENCE_HIGHEST {
                crypt32::CertFreeCertificateContext(cand);
                if !pdw_error.is_null() {
                    let _ = err_out.put_u32(0, best_err);
                }
                if !pdw_confidence.is_null() {
                    let _ = conf_out.put_u32(0, best_conf);
                }
                return best_cert;
            }
        }
        if !prev.is_null() {
            crypt32::CertFreeCertificateContext(prev);
        }
    }

    if !pdw_error.is_null() {
        let _ = err_out.put_u32(0, best_err);
    }
    if !pdw_confidence.is_null() {
        let _ = conf_out.put_u32(0, best_conf);
    }
    best_cert
}

pub unsafe extern "win64" fn TrustOpenStores(
    h_prov: usize,
    pc_stores: *mut u32,
    prgh_stores: *mut *mut c_void,
    dw_flags: u32,
) -> BOOL {
    let count_out = Guest::new(pc_stores);
    if count_out.span(4, true).is_err() || dw_flags != 0 {
        set_last_error(INVALID);
        return FALSE;
    }
    let root = open_known_store(h_prov, 0);
    if root.is_null() {
        set_last_error(TRUST_E_SYSTEM_ERROR);
        return FALSE;
    }
    let mut opened = Vec::with_capacity(KNOWN_STORES.len());
    opened.push(root);
    for idx in 1..KNOWN_STORES.len() {
        let h = open_known_store(h_prov, idx);
        if !h.is_null() {
            opened.push(h);
        }
    }
    let total = opened.len() as u32;
    if prgh_stores.is_null() {
        let _ = count_out.put_u32(0, total);
        close_stores(&opened);
        set_last_error(err::ERROR_MORE_DATA);
        return TRUE;
    }
    let Ok(cap) = count_out.u32(0) else {
        close_stores(&opened);
        set_last_error(INVALID);
        return FALSE;
    };
    if cap < total {
        let _ = count_out.put_u32(0, total);
        close_stores(&opened);
        set_last_error(err::ERROR_MORE_DATA);
        return FALSE;
    }
    let stores_out = Guest::new(prgh_stores);
    if stores_out.span(opened.len() * 8, true).is_err()
        || spans_overlap(stores_out.0, opened.len() * 8, count_out.0, 4)
    {
        close_stores(&opened);
        set_last_error(INVALID);
        return FALSE;
    }
    for (i, &h) in opened.iter().enumerate() {
        if stores_out.put_ptr(i * 8, Guest::new(h)).is_err() {
            close_stores(&opened);
            set_last_error(INVALID);
            return FALSE;
        }
    }
    let _ = count_out.put_u32(0, total);
    TRUE
}

pub unsafe extern "win64" fn WTHelperCheckCertUsage(
    p_cert_context: *const c_void,
    psz_oid: LPCSTR,
) -> BOOL {
    let cert = Guest::new(p_cert_context);
    if cert.span(size_of::<CertContext>(), false).is_err() || psz_oid.is_null() {
        set_last_error(INVALID);
        return FALSE;
    }
    let Ok(target_oid) = Guest::new(psz_oid).ascii(128) else {
        set_last_error(INVALID);
        return FALSE;
    };
    if target_oid.is_empty() {
        set_last_error(INVALID);
        return FALSE;
    }

    match query_eku_oids(p_cert_context, CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG) {
        Ok(Some(oids)) => {
            if !oids.iter().any(|o| o == &target_oid) {
                set_last_error(CERT_E_WRONG_USAGE);
                return FALSE;
            }
        }
        Ok(None) => {}
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    }

    match query_eku_oids(p_cert_context, CERT_FIND_PROP_ONLY_ENHKEY_USAGE_FLAG) {
        Ok(Some(oids)) => {
            if oids.iter().any(|o| o == OID_YESNO_TRUST_ATTR)
                || !oids.iter().any(|o| o == &target_oid)
            {
                set_last_error(CERT_E_WRONG_USAGE);
                return FALSE;
            }
        }
        Ok(None) => {}
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    }

    TRUE
}

pub unsafe extern "win64" fn WTHelperGetAgencyInfo(
    p_cert: *const c_void,
    pcb_agency_info: *mut u32,
    p_agency_info: *mut c_void,
) -> BOOL {
    let cert = Guest::new(p_cert);
    let cb_slot = Guest::new(pcb_agency_info);
    if cert.span(size_of::<CertContext>(), false).is_err() || cb_slot.span(4, true).is_err() {
        set_last_error(INVALID);
        return FALSE;
    }
    let Ok(caller_cap) = cb_slot.u32(0) else {
        set_last_error(INVALID);
        return FALSE;
    };
    if cb_slot.put_u32(0, 0).is_err() {
        set_last_error(INVALID);
        return FALSE;
    }
    let Ok(cert_info) = cert.pointer(offset_of!(CertContext, p_cert_info)) else {
        set_last_error(INVALID);
        return FALSE;
    };
    if cert_info.span(size_of::<CertInfo>(), false).is_err() {
        set_last_error(INVALID);
        return FALSE;
    }

    let Some(ext_bytes) = find_cert_extension_bytes(cert, cert_info, OID_SPC_SP_AGENCY_INFO) else {
        return FALSE;
    };
    let mut needed: u32 = 0;
    let ok = crypt32::CryptDecodeObject(
        X509_ASN_ENCODING,
        SPC_SP_AGENCY_INFO_STRUCT as LPCSTR,
        ext_bytes.as_ptr(),
        ext_bytes.len() as u32,
        0,
        null_mut(),
        &mut needed,
    );
    if ok == FALSE || needed == 0 {
        return FALSE;
    }
    if cb_slot.put_u32(0, needed).is_err() {
        set_last_error(INVALID);
        return FALSE;
    }
    if p_agency_info.is_null() || caller_cap < needed {
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if Guest::new(p_agency_info)
        .span(needed as usize, true)
        .is_err()
    {
        set_last_error(INVALID);
        return FALSE;
    }
    let mut actual = caller_cap;
    let ok = crypt32::CryptDecodeObject(
        X509_ASN_ENCODING,
        SPC_SP_AGENCY_INFO_STRUCT as LPCSTR,
        ext_bytes.as_ptr(),
        ext_bytes.len() as u32,
        0,
        p_agency_info,
        &mut actual,
    );
    if ok != FALSE {
        let _ = cb_slot.put_u32(0, actual);
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn WTHelperIsInRootStore(
    p_prov_data: *const c_void,
    p_cert_context: *const c_void,
) -> BOOL {
    let prov = Guest::new(p_prov_data);
    let cert = Guest::new(p_cert_context);
    if prov.span(PROVIDER_SIZE, false).is_err()
        || cert.span(size_of::<CertContext>(), false).is_err()
    {
        set_last_error(INVALID);
        return FALSE;
    }
    let Ok(ch_stores) = prov.u32(offset_of!(CryptProviderData, ch_stores)) else {
        return FALSE;
    };
    if ch_stores < 1 {
        return FALSE;
    }
    let Ok(pah_stores) = prov.pointer(offset_of!(CryptProviderData, pah_stores)) else {
        return FALSE;
    };
    let Ok(h_root) = pah_stores.pointer(0) else {
        return FALSE;
    };
    if h_root.0 == 0 {
        return FALSE;
    }
    let Ok(cert_store) = cert.pointer(offset_of!(CertContext, h_cert_store)) else {
        return FALSE;
    };
    if cert_store == h_root {
        return TRUE;
    }

    let mut cb: u32 = 0;
    if crypt32::CertGetCertificateContextProperty(
        p_cert_context,
        CERT_SHA1_HASH_PROP_ID,
        null_mut(),
        &mut cb,
    ) == FALSE
        || cb == 0
        || cb > 1024
    {
        return FALSE;
    }
    let mut hash = vec![0u8; cb as usize];
    if crypt32::CertGetCertificateContextProperty(
        p_cert_context,
        CERT_SHA1_HASH_PROP_ID,
        hash.as_mut_ptr().cast(),
        &mut cb,
    ) == FALSE
        || cb == 0
    {
        return FALSE;
    }
    let blob = CryptDataBlob {
        cb_data: cb,
        pb_data: hash.as_ptr(),
    };
    let encoding = prov
        .u32(offset_of!(CryptProviderData, dw_encoding))
        .unwrap_or(X509_ASN_ENCODING);
    let found = crypt32::CertFindCertificateInStore(
        h_root.ptr(),
        encoding,
        0,
        CERT_FIND_SHA1_HASH,
        std::ptr::from_ref(&blob).cast(),
        null_mut(),
    );
    if found.is_null() {
        FALSE
    } else {
        crypt32::CertFreeCertificateContext(found);
        TRUE
    }
}

pub unsafe extern "win64" fn WTHelperOpenKnownStores(p_prov_data: *mut c_void) -> BOOL {
    let prov = Guest::new(p_prov_data);
    if prov.span(PROVIDER_SIZE, true).is_err() {
        set_last_error(INVALID);
        return FALSE;
    }
    let Ok(cb_struct) = prov.u32(0) else {
        set_last_error(INVALID);
        return FALSE;
    };
    if cb_struct != 0 && (cb_struct as usize) < PROVIDER_SIZE {
        set_last_error(INVALID);
        return FALSE;
    }

    let append_owned = |store: *mut c_void| -> bool {
        if store.is_null() {
            return false;
        }
        let result = super::provider::append_known_store(prov, Guest::new(store));
        // add_store duplicates the store handle for SoftpubCleanup; release our temporary ref.
        crypt32::CertCloseStore(store, 0);
        super::guest::boolean(result) != FALSE
    };

    let h_prov = prov
        .pointer(offset_of!(CryptProviderData, h_prov))
        .map(|g| g.0)
        .unwrap_or(0);
    if let Ok(wtd) = prov.pointer(offset_of!(CryptProviderData, p_wintrust_data)) {
        if wtd.0 != 0 && wtd.span(48, false).is_ok() && wtd.u32(0x20) == Ok(WTD_CHOICE_CERT) {
            if let Ok(p_cert) = wtd.pointer(0x28) {
                if p_cert.0 != 0
                    && p_cert.span(4, false).is_ok()
                    && p_cert.u32(0).unwrap_or(0) > 0x28
                    && p_cert.span(0x2c, false).is_ok()
                {
                    let cert_flags = p_cert.u32(0x28).unwrap_or(0);
                    if (cert_flags & WTCI_DONT_OPEN_STORES) != 0 {
                        let mem = crypt32::CertOpenStore(
                            CERT_STORE_PROV_MEMORY as *const u8,
                            0,
                            0,
                            0,
                            null(),
                        );
                        return BOOL::from(append_owned(mem));
                    }
                    if (cert_flags & WTCI_OPEN_ONLY_ROOT) != 0 {
                        let root = open_known_store(h_prov, 0);
                        return BOOL::from(append_owned(root));
                    }
                }
            }
        }
    }

    let mut count: u32 = 0;
    let _ = TrustOpenStores(h_prov, &mut count, null_mut(), 0);
    if count == 0 || count > MAX_STORES {
        return FALSE;
    }
    let mut handles = vec![null_mut(); count as usize];
    if TrustOpenStores(h_prov, &mut count, handles.as_mut_ptr(), 0) == FALSE {
        return FALSE;
    }
    let valid = &handles[..(count as usize).min(handles.len())];
    if valid.is_empty() {
        return FALSE;
    }
    let mut all_ok = true;
    for &h in valid {
        if all_ok {
            if !append_owned(h) {
                all_ok = false;
            }
        } else if !h.is_null() {
            crypt32::CertCloseStore(h, 0);
        }
    }
    BOOL::from(all_ok)
}

#[cfg(test)]
mod tests {
    use super::super::provider::SoftpubCleanup;
    use super::super::registration::{WintrustGetRegPolicyFlags, WintrustSetRegPolicyFlags};
    use super::*;
    use crate::misc::secur32::tests::{TEST_CA_DER, TEST_LEAF_DER};
    use crate::types::S_OK;

    const E_ACCESSDENIED_U32: u32 = 0x8007_0005;

    // Synthetic public P-256 certificate with AKI v2 (keyId + authorityCertIssuer + serial).
    // Valid 2026-12-13 16:09:09Z to 2026-12-21 16:09:09Z; never enters any trust store.
    const TEST_AKI_CERT_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0xa5, 0x30, 0x82, 0x01, 0x4b, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x04,
        0x01, 0x00, 0x20, 0x03, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03,
        0x02, 0x30, 0x1c, 0x31, 0x1a, 0x30, 0x18, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x11, 0x4c,
        0x6f, 0x63, 0x61, 0x6c, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x69, 0x73, 0x73, 0x75, 0x65,
        0x72, 0x30, 0x1e, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32, 0x31, 0x33, 0x31, 0x36, 0x30, 0x39,
        0x30, 0x39, 0x5a, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32, 0x32, 0x31, 0x31, 0x36, 0x30, 0x39,
        0x30, 0x39, 0x5a, 0x30, 0x1c, 0x31, 0x1a, 0x30, 0x18, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c,
        0x11, 0x4c, 0x6f, 0x63, 0x61, 0x6c, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x69, 0x73, 0x73,
        0x75, 0x65, 0x72, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
        0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
        0x7b, 0x2e, 0x22, 0xb4, 0x5d, 0x88, 0x31, 0xf4, 0x27, 0x9f, 0xb0, 0x39, 0x57, 0x0b, 0x17,
        0xcf, 0xa7, 0x0e, 0x7c, 0xb4, 0x7c, 0x3c, 0x1d, 0xf1, 0x78, 0xc5, 0x2b, 0xe5, 0x9a, 0x61,
        0xaa, 0xa2, 0x8e, 0x47, 0x77, 0xe9, 0xdd, 0x6f, 0xb1, 0xd1, 0xea, 0x78, 0x2e, 0x46, 0x46,
        0xb4, 0xcc, 0x4e, 0x1d, 0xfe, 0x98, 0x77, 0x42, 0x48, 0x73, 0x3c, 0xe4, 0xc2, 0xa6, 0x53,
        0x53, 0xe2, 0xb6, 0xa3, 0xa3, 0x7b, 0x30, 0x79, 0x30, 0x1d, 0x06, 0x03, 0x55, 0x1d, 0x0e,
        0x04, 0x16, 0x04, 0x14, 0x86, 0x8c, 0xc2, 0x96, 0x62, 0xea, 0x0a, 0xcc, 0xc3, 0xc3, 0xc8,
        0xd3, 0x01, 0xf9, 0x15, 0x35, 0x94, 0x08, 0x5c, 0x34, 0x30, 0x47, 0x06, 0x03, 0x55, 0x1d,
        0x23, 0x04, 0x40, 0x30, 0x3e, 0x80, 0x14, 0x86, 0x8c, 0xc2, 0x96, 0x62, 0xea, 0x0a, 0xcc,
        0xc3, 0xc3, 0xc8, 0xd3, 0x01, 0xf9, 0x15, 0x35, 0x94, 0x08, 0x5c, 0x34, 0xa1, 0x20, 0xa4,
        0x1e, 0x30, 0x1c, 0x31, 0x1a, 0x30, 0x18, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x11, 0x4c,
        0x6f, 0x63, 0x61, 0x6c, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x69, 0x73, 0x73, 0x75, 0x65,
        0x72, 0x82, 0x04, 0x01, 0x00, 0x20, 0x03, 0x30, 0x0f, 0x06, 0x03, 0x55, 0x1d, 0x13, 0x01,
        0x01, 0xff, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xff, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86,
        0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x20, 0x5f, 0xe8,
        0x58, 0x42, 0xb0, 0x7a, 0x33, 0x06, 0x48, 0xad, 0x78, 0x27, 0xb7, 0xd7, 0xbc, 0x3e, 0xee,
        0x1b, 0xb3, 0x1a, 0x47, 0x66, 0xae, 0x78, 0x25, 0x62, 0x44, 0x73, 0xac, 0x72, 0x56, 0x91,
        0x02, 0x21, 0x00, 0xf4, 0xa5, 0xef, 0x03, 0x8b, 0xfd, 0x8a, 0x9e, 0xa9, 0xc5, 0xd3, 0xbf,
        0x1f, 0x14, 0xf3, 0x57, 0x5e, 0x01, 0xd2, 0x3b, 0x79, 0x3c, 0x08, 0xac, 0xb3, 0xb6, 0xbc,
        0x1f, 0x5f, 0x6d, 0x04, 0x3d,
    ];

    // Synthetic X.509 v3 cert with extension 1.3.6.1.4.1.311.2.1.10 (SpcSpAgencyInformation,
    // pwszPolicyDisplayText = "Agency").
    const TEST_AGENCY_CERT_DER: &[u8] = &[
        0x30, 0x81, 0xf8, 0x30, 0x81, 0xab, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x42, 0x30,
        0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x30, 0x16, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55,
        0x04, 0x03, 0x0c, 0x0b, 0x41, 0x67, 0x65, 0x6e, 0x63, 0x79, 0x20, 0x54, 0x65, 0x73, 0x74,
        0x30, 0x1e, 0x17, 0x0d, 0x32, 0x35, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30,
        0x30, 0x5a, 0x17, 0x0d, 0x33, 0x35, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30,
        0x30, 0x5a, 0x30, 0x16, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x0b,
        0x41, 0x67, 0x65, 0x6e, 0x63, 0x79, 0x20, 0x54, 0x65, 0x73, 0x74, 0x30, 0x2a, 0x30, 0x05,
        0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
        0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16,
        0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0xa3, 0x1e, 0x30, 0x1c, 0x30,
        0x1a, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x0a, 0x04, 0x0c,
        0x30, 0x0a, 0xa1, 0x08, 0x81, 0x06, 0x41, 0x67, 0x65, 0x6e, 0x63, 0x79, 0x30, 0x05, 0x06,
        0x03, 0x2b, 0x65, 0x70, 0x03, 0x41, 0x00, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
        0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
        0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
        0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
        0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
    ];

    const TEST_AGENCY_DER: &[u8] = &[
        0x30, 0x0a, 0xa1, 0x08, 0x81, 0x06, b'A', b'g', b'e', b'n', b'c', b'y',
    ];

    #[test]
    fn retail_exports_registered_and_withheld_stay_stubs() {
        for (name, expected) in [
            ("CryptSIPGetInfo", CryptSIPGetInfo as *const ()),
            (
                "CryptSIPGetRegWorkingFlags",
                CryptSIPGetRegWorkingFlags as *const (),
            ),
            ("MsCatConstructHashTag", MsCatConstructHashTag as *const ()),
            ("MsCatFreeHashTag", MsCatFreeHashTag as *const ()),
            ("TrustDecode", TrustDecode as *const ()),
            (
                "TrustFindIssuerCertificate",
                TrustFindIssuerCertificate as *const (),
            ),
            ("TrustFreeDecode", TrustFreeDecode as *const ()),
            ("TrustOpenStores", TrustOpenStores as *const ()),
            (
                "WTHelperCheckCertUsage",
                WTHelperCheckCertUsage as *const (),
            ),
            ("WTHelperGetAgencyInfo", WTHelperGetAgencyInfo as *const ()),
            ("WTHelperIsInRootStore", WTHelperIsInRootStore as *const ()),
            (
                "WTHelperOpenKnownStores",
                WTHelperOpenKnownStores as *const (),
            ),
        ] {
            let ptr = crate::lookup("wintrust.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        for withheld in [
            "AddPersonalTrustDBPages",
            "CatalogCompactHashDatabase",
            "CryptCATAdminPauseServiceForBackup",
            "CryptCATVerifyMember",
        ] {
            let ptr = crate::lookup("wintrust.dll", withheld).expect(withheld);
            assert!(crate::is_wine_stub(ptr), "{withheld} must remain wine stub");
        }
    }

    #[test]
    fn sip_info_working_flags_and_hash_tag_roundtrip() {
        unsafe {
            // CryptSIPGetInfo: unaligned output + negative null pointer
            let mut raw = [0xccu8; 18];
            CryptSIPGetInfo(raw.as_mut_ptr().add(1).cast());
            assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
            let info = Guest::new(raw.as_ptr().add(1));
            assert_eq!(info.u32(0), Ok(16));
            assert_eq!(info.u32(4), Ok(6));
            let guids = info.pointer(8).unwrap();
            assert_eq!(guids.read::<16>(0), Ok(SIP_GUIDS[0]));
            assert_eq!(guids.read::<16>(5 * 16), Ok(SIP_GUIDS[5]));

            set_last_error(0);
            CryptSIPGetInfo(null_mut());
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // CryptSIPGetRegWorkingFlags mirrors WintrustGetRegPolicyFlags
            let mut prior = 0u32;
            WintrustGetRegPolicyFlags(&mut prior);
            assert_eq!(WintrustSetRegPolicyFlags(0x0002_3c42), TRUE);
            let mut unaligned = [0x55u8; 6];
            CryptSIPGetRegWorkingFlags(unaligned.as_mut_ptr().add(1).cast());
            assert_eq!((unaligned[0], unaligned[5]), (0x55, 0x55));
            assert_eq!(
                u32::from_le_bytes(unaligned[1..5].try_into().unwrap()),
                0x0002_3c42
            );
            let _ = WintrustSetRegPolicyFlags(prior);
            set_last_error(0);
            CryptSIPGetRegWorkingFlags(null_mut());
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // MsCatConstructHashTag / MsCatFreeHashTag
            let digest = [0x00u8, 0xab, 0x5f, 0x10, 0xfe];
            let mut ptr_slot = [0x77u8; 10];
            let out_ptr: *mut *mut u16 = ptr_slot.as_mut_ptr().add(1).cast();
            assert_eq!(
                MsCatConstructHashTag(digest.len() as u32, digest.as_ptr(), out_ptr),
                TRUE
            );
            assert_eq!((ptr_slot[0], ptr_slot[9]), (0x77, 0x77));
            let tag_ptr = out_ptr.read_unaligned();
            assert!(!tag_ptr.is_null());
            assert_eq!(Guest::new(tag_ptr).wide().unwrap(), "00AB5F10FE");
            MsCatFreeHashTag(tag_ptr);
            MsCatFreeHashTag(null_mut());

            // Empty digest produces valid NUL-terminated empty UTF-16 string
            let mut empty_tag: *mut u16 = null_mut();
            assert_eq!(MsCatConstructHashTag(0, null(), &mut empty_tag), TRUE);
            assert!(!empty_tag.is_null());
            assert_eq!(Guest::new(empty_tag).wide().unwrap(), "");
            MsCatFreeHashTag(empty_tag);

            // Negative cases
            assert_eq!(MsCatConstructHashTag(4, digest.as_ptr(), null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(MsCatConstructHashTag(4, null(), &mut empty_tag), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                MsCatConstructHashTag(MAX_HASH_TAG_BYTES + 1, digest.as_ptr(), &mut empty_tag),
                FALSE
            );
            assert_eq!(last_error(), E_OUTOFMEMORY as u32);
        }
    }

    #[test]
    fn trust_decode_and_free_handle_retry_unaligned_and_invalid_inputs() {
        unsafe {
            // Tiny hint forces ERROR_MORE_DATA retry and decodes SPC_SP_AGENCY_INFO
            let mut ptr_buf = [0x33u8; 10];
            let mut cb_buf = [0x44u8; 6];
            let ppv: *mut *mut c_void = ptr_buf.as_mut_ptr().add(1).cast();
            let pcb: *mut u32 = cb_buf.as_mut_ptr().add(1).cast();
            assert_eq!(
                TrustDecode(
                    1,
                    ppv,
                    pcb,
                    4,
                    X509_ASN_ENCODING,
                    SPC_SP_AGENCY_INFO_STRUCT as LPCSTR,
                    TEST_AGENCY_DER.as_ptr(),
                    TEST_AGENCY_DER.len() as u32,
                    0,
                ),
                TRUE
            );
            assert_eq!((ptr_buf[0], ptr_buf[9]), (0x33, 0x33));
            assert_eq!((cb_buf[0], cb_buf[5]), (0x44, 0x44));
            let decoded = Guest::new(ppv.read_unaligned());
            assert_ne!(decoded.0, 0);
            assert!(pcb.read_unaligned() >= 32);
            let text_ptr = decoded.pointer(8).unwrap();
            assert_eq!(text_ptr.wide().unwrap(), "Agency");
            assert_eq!(TrustFreeDecode(1, ppv), TRUE);
            assert!(ppv.read_unaligned().is_null());
            // Second free on cleared NULL slot is a safe no-op returning TRUE
            assert_eq!(TrustFreeDecode(1, ppv), TRUE);

            // Hint == 0 queries required size first
            let mut decoded_ptr: *mut c_void = null_mut();
            let mut decoded_cb = 0u32;
            assert_eq!(
                TrustDecode(
                    1,
                    &mut decoded_ptr,
                    &mut decoded_cb,
                    0,
                    X509_ASN_ENCODING,
                    SPC_SP_AGENCY_INFO_STRUCT as LPCSTR,
                    TEST_AGENCY_DER.as_ptr(),
                    TEST_AGENCY_DER.len() as u32,
                    0,
                ),
                TRUE
            );
            assert!(!decoded_ptr.is_null() && decoded_cb >= 32);
            assert_eq!(TrustFreeDecode(1, &mut decoded_ptr), TRUE);

            // Negative: foreign pointer rejected by TrustFreeDecode
            let mut bogus: *mut c_void = 0x1234_5678usize as *mut c_void;
            assert_eq!(TrustFreeDecode(1, &mut bogus), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // Negative: malformed DER fails cleanly and clears *ppvStruct
            let bad = [0xffu8, 0x00, 0x01];
            decoded_ptr = 0xdead_beefusize as *mut c_void;
            assert_eq!(
                TrustDecode(
                    1,
                    &mut decoded_ptr,
                    &mut decoded_cb,
                    32,
                    X509_ASN_ENCODING,
                    SPC_SP_AGENCY_INFO_STRUCT as LPCSTR,
                    bad.as_ptr(),
                    bad.len() as u32,
                    0,
                ),
                FALSE
            );
            assert!(decoded_ptr.is_null());
        }
    }

    #[test]
    fn check_cert_usage_and_get_agency_info() {
        unsafe {
            let leaf = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                TEST_LEAF_DER.as_ptr(),
                TEST_LEAF_DER.len() as u32,
            );
            let ca = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                TEST_CA_DER.as_ptr(),
                TEST_CA_DER.len() as u32,
            );
            let agency_cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                TEST_AGENCY_CERT_DER.as_ptr(),
                TEST_AGENCY_CERT_DER.len() as u32,
            );
            assert!(!leaf.is_null() && !ca.is_null() && !agency_cert.is_null());

            // TEST_LEAF_DER carries EKU 1.3.6.1.5.5.7.3.1 (ServerAuth)
            assert_eq!(
                WTHelperCheckCertUsage(leaf, b"1.3.6.1.5.5.7.3.1\0".as_ptr()),
                TRUE
            );
            assert_eq!(
                WTHelperCheckCertUsage(leaf, b"1.3.6.1.5.5.7.3.3\0".as_ptr()),
                FALSE
            );
            assert_eq!(last_error(), CERT_E_WRONG_USAGE);

            // TEST_CA_DER has no EKU extension/property -> unconstrained
            assert_eq!(
                WTHelperCheckCertUsage(ca, b"1.3.6.1.5.5.7.3.3\0".as_ptr()),
                TRUE
            );

            // EKU property with szOID_YESNO_TRUST_ATTR (1.3.6.1.4.1.311.10.4.1) must fail
            let eku_with_yesno: &[u8] = &[
                0x30, 0x16, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x06, 0x0a,
                0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0a, 0x04, 0x01,
            ];
            let prop_blob = CryptDataBlob {
                cb_data: eku_with_yesno.len() as u32,
                pb_data: eku_with_yesno.as_ptr(),
            };
            assert_eq!(
                crypt32::CertSetCertificateContextProperty(
                    leaf,
                    9, // CERT_ENHKEY_USAGE_PROP_ID
                    0,
                    std::ptr::from_ref(&prop_blob).cast(),
                ),
                TRUE
            );
            assert_eq!(
                WTHelperCheckCertUsage(leaf, b"1.3.6.1.5.5.7.3.1\0".as_ptr()),
                FALSE
            );
            assert_eq!(last_error(), CERT_E_WRONG_USAGE);

            assert_eq!(
                WTHelperCheckCertUsage(null(), b"1.3.6.1.5.5.7.3.1\0".as_ptr()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // WTHelperGetAgencyInfo: absent on TEST_CA_DER, present on TEST_AGENCY_CERT_DER
            let mut cb = 64u32;
            assert_eq!(WTHelperGetAgencyInfo(ca, &mut cb, null_mut()), FALSE);
            assert_eq!(cb, 0);

            let mut need = 0u32;
            assert_eq!(
                WTHelperGetAgencyInfo(agency_cert, &mut need, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(need >= 32);

            let mut small = need - 1;
            let mut small_buf = vec![0u8; small as usize];
            assert_eq!(
                WTHelperGetAgencyInfo(agency_cert, &mut small, small_buf.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(small, need);

            let mut out_buf = vec![0xaau8; need as usize + 2];
            let mut out_cb = need;
            assert_eq!(
                WTHelperGetAgencyInfo(agency_cert, &mut out_cb, out_buf.as_mut_ptr().add(1).cast(),),
                TRUE
            );
            assert_eq!((out_buf[0], out_buf[need as usize + 1]), (0xaa, 0xaa));
            let decoded = Guest::new(out_buf.as_ptr().add(1));
            assert_eq!(decoded.pointer(8).unwrap().wide().unwrap(), "Agency");

            assert_eq!(
                WTHelperGetAgencyInfo(null(), &mut out_cb, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            crypt32::CertFreeCertificateContext(agency_cert);
            crypt32::CertFreeCertificateContext(ca);
            crypt32::CertFreeCertificateContext(leaf);
        }
    }

    #[test]
    fn trust_find_issuer_certificate_scores_confidence_and_validates_args() {
        unsafe {
            let store =
                crypt32::CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, null());
            assert!(!store.is_null());
            let mut ca_ctx = null_mut();
            let mut aki_ctx = null_mut();
            assert_eq!(
                crypt32::CertAddEncodedCertificateToStore(
                    store,
                    X509_ASN_ENCODING,
                    TEST_CA_DER.as_ptr(),
                    TEST_CA_DER.len() as u32,
                    4,
                    &mut ca_ctx,
                ),
                TRUE
            );
            assert_eq!(
                crypt32::CertAddEncodedCertificateToStore(
                    store,
                    X509_ASN_ENCODING,
                    TEST_AKI_CERT_DER.as_ptr(),
                    TEST_AKI_CERT_DER.len() as u32,
                    4,
                    &mut aki_ctx,
                ),
                TRUE
            );
            let leaf = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                TEST_LEAF_DER.as_ptr(),
                TEST_LEAF_DER.len() as u32,
            );
            assert!(!leaf.is_null());

            // 1. AKI v2 full match at valid time (2026-12-15T00:00:00Z -> FILETIME)
            let valid_ft_aki: u64 = 134_417_664_000_000_000;
            let mut ft_raw = [0x99u8; 10];
            ft_raw[1..9].copy_from_slice(&valid_ft_aki.to_le_bytes());
            let mut conf = 0u32;
            let mut err_code = u32::MAX;
            let found_aki = TrustFindIssuerCertificate(
                aki_ctx,
                X509_ASN_ENCODING,
                1,
                &store,
                ft_raw.as_ptr().add(1).cast(),
                &mut conf,
                &mut err_code,
                0,
            );
            assert!(!found_aki.is_null());
            assert_eq!(conf, CERT_CONFIDENCE_HIGHEST);
            assert_eq!(err_code, 0);
            crypt32::CertFreeCertificateContext(found_aki);

            // 2. Ed25519 leaf -> CA (SIG + TIME + TIMENEST = 0x1110_0000)
            let found_ca = TrustFindIssuerCertificate(
                leaf,
                X509_ASN_ENCODING,
                1,
                &store,
                ft_raw.as_ptr().add(1).cast(),
                &mut conf,
                &mut err_code,
                0,
            );
            assert!(!found_ca.is_null());
            assert_eq!(
                conf,
                CERT_CONFIDENCE_SIG | CERT_CONFIDENCE_TIME | CERT_CONFIDENCE_TIMENEST
            );
            assert_eq!(err_code, 0);
            crypt32::CertFreeCertificateContext(found_ca);

            // 3. Out-of-window time (2018-01-01T00:00:00Z) clears CERT_CONFIDENCE_TIME
            let old_ft: u64 = 131_592_384_000_000_000;
            let found_old = TrustFindIssuerCertificate(
                aki_ctx,
                X509_ASN_ENCODING,
                1,
                &store,
                std::ptr::from_ref(&old_ft).cast(),
                &mut conf,
                &mut err_code,
                0,
            );
            assert!(!found_old.is_null());
            assert_eq!(
                conf,
                CERT_CONFIDENCE_SIG
                    | CERT_CONFIDENCE_TIMENEST
                    | CERT_CONFIDENCE_AUTHIDEXT
                    | CERT_CONFIDENCE_HYGIENE
            );
            assert_eq!(err_code, 0);
            crypt32::CertFreeCertificateContext(found_old);

            // 4. Tampered leaf signature clears CERT_CONFIDENCE_SIG and reports TRUST_E_CERT_SIGNATURE
            let mut bad_leaf_der = TEST_LEAF_DER.to_vec();
            let last_idx = bad_leaf_der.len() - 1;
            bad_leaf_der[last_idx] ^= 0xff;
            let bad_leaf = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                bad_leaf_der.as_ptr(),
                bad_leaf_der.len() as u32,
            );
            assert!(!bad_leaf.is_null());
            let found_bad = TrustFindIssuerCertificate(
                bad_leaf,
                X509_ASN_ENCODING,
                1,
                &store,
                std::ptr::from_ref(&valid_ft_aki).cast(),
                &mut conf,
                &mut err_code,
                0,
            );
            assert!(!found_bad.is_null());
            assert_eq!(conf & CERT_CONFIDENCE_SIG, 0);
            assert_eq!(err_code, TRUST_E_CERT_SIGNATURE);
            crypt32::CertFreeCertificateContext(found_bad);
            crypt32::CertFreeCertificateContext(bad_leaf);

            // 5. Negative: non-zero reserved / null args
            assert!(TrustFindIssuerCertificate(
                leaf,
                X509_ASN_ENCODING,
                1,
                &store,
                std::ptr::from_ref(&valid_ft_aki).cast(),
                &mut conf,
                &mut err_code,
                1,
            )
            .is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            crypt32::CertFreeCertificateContext(leaf);
            crypt32::CertFreeCertificateContext(aki_ctx);
            crypt32::CertFreeCertificateContext(ca_ctx);
            crypt32::CertCloseStore(store, 0);
        }
    }

    #[test]
    fn trust_open_stores_known_stores_and_root_store_check() {
        unsafe {
            // TrustOpenStores size query (prghStores == NULL -> TRUE + ERROR_MORE_DATA)
            let mut count = 0u32;
            assert_eq!(TrustOpenStores(0, &mut count, null_mut(), 0), TRUE);
            assert_eq!(last_error(), err::ERROR_MORE_DATA);
            assert_eq!(count, KNOWN_STORES.len() as u32);

            // Undersized buffer -> FALSE + ERROR_MORE_DATA
            let mut small = [null_mut(); 1];
            let mut small_count = 1u32;
            assert_eq!(
                TrustOpenStores(0, &mut small_count, small.as_mut_ptr(), 0),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_MORE_DATA);
            assert_eq!(small_count, count);

            // Full open + verify ROOT store preserves read-only ACL
            let mut stores = vec![null_mut(); count as usize];
            let mut got = count;
            assert_eq!(TrustOpenStores(0, &mut got, stores.as_mut_ptr(), 0), TRUE);
            assert_eq!(got, count);
            assert!(stores.iter().all(|h| !h.is_null()));
            let root_cert = crypt32::CertEnumCertificatesInStore(stores[0], null_mut());
            if !root_cert.is_null() {
                assert_eq!(crypt32::CertDeleteCertificateFromStore(root_cert), FALSE);
                assert_eq!(last_error(), E_ACCESSDENIED_U32);
            }
            close_stores(&stores);

            // Invalid flags rejected
            assert_eq!(TrustOpenStores(0, &mut got, null_mut(), 1), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // WTHelperOpenKnownStores with WTCI_DONT_OPEN_STORES -> 1 writable memory store
            let mut prov_bytes = [0u8; PROVIDER_SIZE + 2];
            prov_bytes[0] = 0x61;
            prov_bytes[PROVIDER_SIZE + 1] = 0x62;
            let prov = Guest::new(prov_bytes.as_mut_ptr().add(1));
            let mut wtd_bytes = [0u8; 88];
            let wtd = Guest::new(wtd_bytes.as_mut_ptr());
            let mut cert_info_bytes = [0u8; 48];
            let wt_cert = Guest::new(cert_info_bytes.as_mut_ptr());
            wt_cert.put_u32(0, 48).unwrap();
            wt_cert.put_u32(0x28, WTCI_DONT_OPEN_STORES).unwrap();
            wtd.put_u32(0, 88).unwrap();
            wtd.put_u32(0x20, WTD_CHOICE_CERT).unwrap();
            wtd.put_ptr(0x28, wt_cert).unwrap();
            prov.put_u32(0, PROVIDER_SIZE as u32).unwrap();
            prov.put_ptr(offset_of!(CryptProviderData, p_wintrust_data), wtd)
                .unwrap();
            prov.put_u32(
                offset_of!(CryptProviderData, dw_encoding),
                X509_ASN_ENCODING,
            )
            .unwrap();

            assert_eq!(WTHelperOpenKnownStores(prov.ptr()), TRUE);
            assert_eq!(prov.u32(offset_of!(CryptProviderData, ch_stores)), Ok(1));
            let h_mem = prov
                .pointer(offset_of!(CryptProviderData, pah_stores))
                .unwrap()
                .pointer(0)
                .unwrap();
            assert_ne!(h_mem.0, 0);

            let mut added_ca = null_mut();
            assert_eq!(
                crypt32::CertAddEncodedCertificateToStore(
                    h_mem.ptr(),
                    X509_ASN_ENCODING,
                    TEST_CA_DER.as_ptr(),
                    TEST_CA_DER.len() as u32,
                    4,
                    &mut added_ca,
                ),
                TRUE
            );
            let standalone_ca = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                TEST_CA_DER.as_ptr(),
                TEST_CA_DER.len() as u32,
            );
            let leaf = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                TEST_LEAF_DER.as_ptr(),
                TEST_LEAF_DER.len() as u32,
            );

            // Fast path (same store handle) + SHA-1 hash lookup path + negative miss
            assert_eq!(WTHelperIsInRootStore(prov.ptr(), added_ca), TRUE);
            assert_eq!(WTHelperIsInRootStore(prov.ptr(), standalone_ca), TRUE);
            assert_eq!(WTHelperIsInRootStore(prov.ptr(), leaf), FALSE);

            crypt32::CertFreeCertificateContext(added_ca);
            crypt32::CertFreeCertificateContext(standalone_ca);
            assert_eq!(SoftpubCleanup(prov.ptr()), S_OK);
            assert_eq!(prov.u32(offset_of!(CryptProviderData, ch_stores)), Ok(0));
            assert_eq!(WTHelperIsInRootStore(prov.ptr(), leaf), FALSE);

            // WTCI_OPEN_ONLY_ROOT opens 1 store (ROOT)
            wt_cert.put_u32(0x28, WTCI_OPEN_ONLY_ROOT).unwrap();
            assert_eq!(WTHelperOpenKnownStores(prov.ptr()), TRUE);
            assert_eq!(prov.u32(offset_of!(CryptProviderData, ch_stores)), Ok(1));
            assert_eq!(WTHelperIsInRootStore(prov.ptr(), leaf), FALSE);
            assert_eq!(SoftpubCleanup(prov.ptr()), S_OK);

            // Default path (no WTD override) opens all 5 known stores
            prov.put_ptr(offset_of!(CryptProviderData, p_wintrust_data), Guest(0))
                .unwrap();
            assert_eq!(WTHelperOpenKnownStores(prov.ptr()), TRUE);
            assert_eq!(
                prov.u32(offset_of!(CryptProviderData, ch_stores)),
                Ok(KNOWN_STORES.len() as u32)
            );
            assert_eq!(SoftpubCleanup(prov.ptr()), S_OK);
            assert_eq!((prov_bytes[0], prov_bytes[PROVIDER_SIZE + 1]), (0x61, 0x62));

            crypt32::CertFreeCertificateContext(leaf);
            assert_eq!(WTHelperOpenKnownStores(null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
