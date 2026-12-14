//! Verified Win64 `mscorwks.dll` declarative-security metadata and Authenticode
//! issuer-key-hash exports:
//! - `GetPermissionRequests` (`mscorwks.dll` ord 84, RVA `0x738250`)
//! - `TranslateSecurityAttributes` (`mscorwks.dll` ord 130, RVA `0x718dd0`,
//!   inner `0x7158f0`, attribute reader `0x1350a0`, named-arg parser `0x130578`,
//!   assembly-ref resolver `0x61c7d0`, serializer `0x241440`, alloc `0x198ce0`)
//! - `_AxlGetIssuerPublicKeyHash` (`mscorwks.dll` ord 33, RVA `0x2bbd70`,
//!   chain helper `0x2bbc00`, hex allocator `0x2ba610`, hex encoder `0x2ba5b0`)
//!
//! Corroborated against .NET 2.0 / SSCLI 2.0 public contracts (`corperm.h`,
//! `corerror.h`, `clr/src/vm/comsecurityruntime.cpp`,
//! `clr/src/vm/securityattributes.cpp`, Microsoft Learn `_AxlGetIssuerPublicKeyHash`)
//! and static Win64 ABI verification of retail `mscorwks.dll`.

use crate::com::{guid, Guid};
use crate::kernel32::memory::{
    guest_io_accessible, inaccessible, read_guest_io_bytes, read_terminated_text, GetProcessHeap,
    HeapAlloc, HeapFree,
};
use crate::misc::clr::metadata::read_compressed_uint;
use crate::misc::combase::interface::method;
use crate::misc::crypt32::{
    CertFreeCertificateChain, CertGetCertificateChain, CryptHashCertificate,
};
use crate::misc::rometadata::{
    MetaDataGetDispenser, CLSID_CorMetaDataDispenser, IID_IMetaDataAssemblyImport,
    IID_IMetaDataDispenserEx,
};
use crate::types::{
    E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, LPCWSTR, LPWSTR, S_OK,
};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{copy_nonoverlapping, null, null_mut};

// ---------------------------------------------------------------------------
// Verified HRESULTs & constants (corerror.h / wincrypt.h / retail mscorwks.dll)
// ---------------------------------------------------------------------------

const CLDB_E_RECORD_NOTFOUND: HRESULT = 0x8013_1130u32 as i32;
const CORSECATTR_E_BAD_ATTRIBUTE: HRESULT = 0x8013_143Au32 as i32;
const CORSECATTR_E_NO_FIELD: HRESULT = 0x8013_143Eu32 as i32;
const CORSECATTR_E_NO_PROPERTY: HRESULT = 0x8013_143Fu32 as i32;
const CORSECATTR_E_TRUNCATED: HRESULT = 0x8013_1440u32 as i32;
const CORSECATTR_E_BAD_ACTION: HRESULT = 0x8013_1442u32 as i32;
const CORSECATTR_E_BAD_ACTION_ASM: HRESULT = 0x8013_1443u32 as i32;
const CORSECATTR_E_BAD_ACTION_OTHER: HRESULT = 0x8013_1444u32 as i32;
const CORSECATTR_E_BAD_PARENT: HRESULT = 0x8013_1445u32 as i32;
const CORSECATTR_E_BAD_NAME: HRESULT = 0x8013_1448u32 as i32;
const CORSECATTR_E_ABSTRACT: HRESULT = 0x8013_1449u32 as i32;

const CERT_E_CHAINING: HRESULT = 0x800B_010Au32 as i32;
const CERT_TRUST_IS_PARTIAL_CHAIN: u32 = 0x0001_0000;
const CERT_TRUST_IS_SELF_SIGNED: u32 = 0x0000_0008;
const CALG_SHA1: u32 = 0x0000_8004;
const AXL_CHAIN_FLAGS: u32 = 0x0000_1000; // Verified at mscorwks.dll RVA 0x2bbdb9

// CorDeclSecurity / System.Security.Permissions.SecurityAction values
const DCL_DEMAND: u32 = 2;
const DCL_ASSERT: u32 = 3;
const DCL_DENY: u32 = 4;
const DCL_PERMIT_ONLY: u32 = 5;
const DCL_LINKTIME_CHECK: u32 = 6;
const DCL_INHERITANCE_CHECK: u32 = 7;
const DCL_REQUEST_MINIMUM: u32 = 8;
const DCL_REQUEST_OPTIONAL: u32 = 9;
const DCL_REQUEST_REFUSE: u32 = 10;

// ECMA-335 II.23.3 CustomAttribute / CorSecAttr named-argument serialization tags
const SERIALIZATION_TYPE_FIELD: u8 = 0x53;
const SERIALIZATION_TYPE_PROPERTY: u8 = 0x54;
const ELEMENT_TYPE_BOOLEAN: u8 = 0x02;
const ELEMENT_TYPE_CHAR: u8 = 0x03;
const ELEMENT_TYPE_I1: u8 = 0x04;
const ELEMENT_TYPE_U1: u8 = 0x05;
const ELEMENT_TYPE_I2: u8 = 0x06;
const ELEMENT_TYPE_U2: u8 = 0x07;
const ELEMENT_TYPE_I4: u8 = 0x08;
const ELEMENT_TYPE_U4: u8 = 0x09;
const ELEMENT_TYPE_I8: u8 = 0x0A;
const ELEMENT_TYPE_U8: u8 = 0x0B;
const ELEMENT_TYPE_R4: u8 = 0x0C;
const ELEMENT_TYPE_R8: u8 = 0x0D;
const ELEMENT_TYPE_STRING: u8 = 0x0E;
const ELEMENT_TYPE_SZARRAY: u8 = 0x1D;
const SERIALIZATION_TYPE_TYPE: u8 = 0x50;
const SERIALIZATION_TYPE_ENUM: u8 = 0x55;

const AF_PUBLIC_KEY: u32 = 0x0001;
const MSCORLIB_ASM_NAME: &str =
    "mscorlib, Version=2.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089";

const IID_IMD_INTERNAL_IMPORT: Guid = guid("ce0f34ed-bbc6-11d2-941e-0000f8083460");

const MAX_STR_CHARS: usize = 32768;
const MAX_ATTR_COUNT: u32 = 4096;
const MAX_ATTR_BLOB_BYTES: usize = 4 * 1024 * 1024;
const MAX_PERM_BLOB_BYTES: usize = 16 * 1024 * 1024;
const MAX_ARRAY_ELEMS: u32 = 16384;

// ---------------------------------------------------------------------------
// Verified Win64 ABI structures
// ---------------------------------------------------------------------------

/// Win64 `CORSEC_ATTRIBUTE` (stride `0x30` verified at `mscorwks.dll` RVA `0x1353ac`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CorSecAttribute {
    pub dw_error_index: u32,
    pub _pad0: u32,
    pub p_name: *const u8,
    pub p_scope: *const c_void,
    pub tk_assembly_ref: u32,
    pub _pad1: u32,
    pub pb_values: *const u8,
    pub cb_values: u32,
    pub w_values: u16,
    pub _pad2: u16,
}

const _: () = {
    assert!(size_of::<CorSecAttribute>() == 0x30);
    assert!(offset_of!(CorSecAttribute, dw_error_index) == 0x00);
    assert!(offset_of!(CorSecAttribute, p_name) == 0x08);
    assert!(offset_of!(CorSecAttribute, tk_assembly_ref) == 0x18);
    assert!(offset_of!(CorSecAttribute, pb_values) == 0x20);
    assert!(offset_of!(CorSecAttribute, cb_values) == 0x28);
    assert!(offset_of!(CorSecAttribute, w_values) == 0x2C);
};

/// Win64 `CORSEC_ATTRSET` / `CORSEC_PSET` (verified at `mscorwks.dll` RVAs `0x7158f0`, `0x1350a0`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CorSecAttrSet {
    pub tk_obj: u32,
    pub dw_action: u32,
    pub dw_attr_count: u32,
    pub _pad0: u32,
    pub p_attrs: *const CorSecAttribute,
    pub p_import: *mut c_void,
    pub p_asm_import: *mut c_void,
    pub p_app_domain: *mut c_void,
}

const _: () = {
    assert!(size_of::<CorSecAttrSet>() == 0x30);
    assert!(offset_of!(CorSecAttrSet, tk_obj) == 0x00);
    assert!(offset_of!(CorSecAttrSet, dw_action) == 0x04);
    assert!(offset_of!(CorSecAttrSet, dw_attr_count) == 0x08);
    assert!(offset_of!(CorSecAttrSet, p_attrs) == 0x10);
    assert!(offset_of!(CorSecAttrSet, p_import) == 0x18);
    assert!(offset_of!(CorSecAttrSet, p_asm_import) == 0x20);
    assert!(offset_of!(CorSecAttrSet, p_app_domain) == 0x28);
};

/// Win64 `ASSEMBLYMETADATA` (size `0x38` verified at `mscorwks.dll` RVA `0x61c80a`).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct AssemblyMetaData {
    us_major_version: u16,
    us_minor_version: u16,
    us_build_number: u16,
    us_revision_number: u16,
    sz_locale: LPWSTR,
    cb_locale: u32,
    _pad0: u32,
    r_processor: *mut u32,
    ul_processor: u32,
    _pad1: u32,
    r_os: *mut c_void,
    ul_os: u32,
    _pad2: u32,
}

const _: () = {
    assert!(size_of::<AssemblyMetaData>() == 0x38);
    assert!(offset_of!(AssemblyMetaData, sz_locale) == 0x08);
    assert!(offset_of!(AssemblyMetaData, cb_locale) == 0x10);
};

/// Win64 `HENUMInternal` matching `clr53.rs` `IMDInternalImport`.
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct HEnumInternal {
    tk_kind: u32,
    ul_count: u32,
    enum_type: u32,
    ul_start: u32,
    ul_end: u32,
    ul_cur: u32,
    cursor: [u8; 32],
}

const _: () = {
    assert!(size_of::<HEnumInternal>() == 56);
};

/// Win64 `CERT_CHAIN_PARA` (32-byte minimal form verified at `mscorwks.dll` RVA `0x2bbdc1`).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct CertChainParaRaw {
    cb_size: u32,
    dw_usage_match_type: u32,
    c_usage_identifier: u32,
    _pad0: u32,
    rgpsz_usage_identifier: *const *const u8,
    _reserved: u64,
}

const _: () = {
    assert!(size_of::<CertChainParaRaw>() == 0x20);
};

/// Win64 `CERT_CONTEXT` (40 bytes; `pCertInfo` at `+0x18` verified at `mscorwks.dll` RVA `0x2bbc83`).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct CertContextRaw {
    dw_cert_encoding_type: u32,
    _pad0: u32,
    pb_cert_encoded: *const u8,
    cb_cert_encoded: u32,
    _pad1: u32,
    p_cert_info: *const u8,
    h_cert_store: *mut c_void,
}

const _: () = {
    assert!(size_of::<CertContextRaw>() == 0x28);
    assert!(offset_of!(CertContextRaw, p_cert_info) == 0x18);
    assert!(offset_of!(CertContextRaw, h_cert_store) == 0x20);
};

/// Win64 `CERT_TRUST_STATUS` (8 bytes).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct CertTrustStatusRaw {
    dw_error_status: u32,
    dw_info_status: u32,
}

/// Win64 `CERT_CHAIN_CONTEXT` header (offsets `+0x04`, `+0x0c`, `+0x10` verified at RVA `0x2bbc3f`).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct CertChainContextRaw {
    cb_size: u32,
    trust_status: CertTrustStatusRaw,
    c_chain: u32,
    rgp_chain: *const *const CertSimpleChainRaw,
}

const _: () = {
    assert!(offset_of!(CertChainContextRaw, trust_status) == 0x04);
    assert!(offset_of!(CertChainContextRaw, c_chain) == 0x0C);
    assert!(offset_of!(CertChainContextRaw, rgp_chain) == 0x10);
};

/// Win64 `CERT_SIMPLE_CHAIN` header (offsets `+0x0c`, `+0x10` verified at RVA `0x2bbc4f`).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct CertSimpleChainRaw {
    cb_size: u32,
    trust_status: CertTrustStatusRaw,
    c_element: u32,
    rgp_element: *const *const CertChainElementRaw,
}

const _: () = {
    assert!(offset_of!(CertSimpleChainRaw, c_element) == 0x0C);
    assert!(offset_of!(CertSimpleChainRaw, rgp_element) == 0x10);
};

/// Win64 `CERT_CHAIN_ELEMENT` header (`pCertContext` at `+0x08` verified at RVA `0x2bbc71`).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct CertChainElementRaw {
    cb_size: u32,
    _pad0: u32,
    p_cert_context: *const CertContextRaw,
    trust_status: CertTrustStatusRaw,
}

const _: () = {
    assert!(offset_of!(CertChainElementRaw, p_cert_context) == 0x08);
    assert!(offset_of!(CertChainElementRaw, trust_status) == 0x10);
};

// Offsets inside Win64 `CERT_INFO::SubjectPublicKeyInfo.PublicKey` verified at RVA `0x2bbca3`:
const CERT_INFO_SPKI_PUBKEY_CB_OFF: usize = 0x78;
const CERT_INFO_SPKI_PUBKEY_PB_OFF: usize = 0x80;
const CERT_INFO_MIN_SIZE: usize = 0x90;

// ---------------------------------------------------------------------------
// Checked guest memory, RAII lifetime, and heap allocation helpers
// ---------------------------------------------------------------------------

struct OwnedCom(*mut c_void);

impl OwnedCom {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                if let Ok(release) = method(self.0, 2) {
                    crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

struct OwnedChain(*mut c_void);

impl Drop for OwnedChain {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                CertFreeCertificateChain(self.0);
            }
        }
    }
}

struct OwnedMdEnum {
    imd: *mut c_void,
    henum: HEnumInternal,
    active: bool,
}

impl Drop for OwnedMdEnum {
    fn drop(&mut self) {
        unsafe {
            if self.active && !self.imd.is_null() {
                if let Ok(close_fn) = method(self.imd, 21) {
                    crate::call_guest8(
                        close_fn,
                        self.imd as u64,
                        (&mut self.henum as *mut HEnumInternal) as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    );
                }
            }
        }
    }
}

#[inline]
fn hresult_from_win32(err: u32) -> HRESULT {
    let signed = err as i32;
    if signed <= 0 {
        signed
    } else {
        ((err & 0xFFFF) | 0x8007_0000) as i32
    }
}

fn outputs_valid(outputs: &[(usize, usize)]) -> bool {
    outputs.iter().enumerate().all(|(i, &(start, len))| {
        len == 0 || (start != 0 && crate::kernel32::memory::guest_io_accessible(start, len, true)
            && outputs[..i].iter().all(|&(other, n)| {
                n == 0 || start >= other.saturating_add(n) || other >= start.saturating_add(len)
            }))
    })
}

#[inline]
unsafe fn read_struct_checked<T: Copy>(ptr: *const T) -> Result<T, HRESULT> {
    if ptr.is_null() || inaccessible(ptr as usize, size_of::<T>(), false).is_some() {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

unsafe fn alloc_process_heap_bytes(bytes: &[u8]) -> Result<*mut u8, HRESULT> {
    let heap = GetProcessHeap();
    if heap.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let mem = HeapAlloc(heap, 0, bytes.len());
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !bytes.is_empty() {
        copy_nonoverlapping(bytes.as_ptr(), mem.cast::<u8>(), bytes.len());
    }
    Ok(mem.cast::<u8>())
}

unsafe fn free_process_heap_ptr(ptr: *mut u8) {
    if !ptr.is_null() {
        let heap = GetProcessHeap();
        if !heap.is_null() {
            HeapFree(heap, 0, ptr.cast());
        }
    }
}

unsafe fn alloc_lower_hex_wide(bytes: &[u8]) -> Result<LPWSTR, HRESULT> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let char_count = bytes
        .len()
        .checked_mul(2)
        .and_then(|n| n.checked_add(1))
        .ok_or(E_OUTOFMEMORY)?;
    let byte_len = char_count.checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let heap = GetProcessHeap();
    if heap.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let mem = HeapAlloc(heap, 0, byte_len);
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let mut wide = Vec::with_capacity(char_count);
    for &b in bytes {
        wide.push(u16::from(HEX[(b >> 4) as usize]));
        wide.push(u16::from(HEX[(b & 0x0F) as usize]));
    }
    wide.push(0);
    copy_nonoverlapping(wide.as_ptr().cast::<u8>(), mem.cast::<u8>(), byte_len);
    Ok(mem.cast::<u16>())
}

unsafe fn sha1_bytes(input: &[u8]) -> Result<[u8; 20], HRESULT> {
    let mut digest = [0u8; 20];
    let mut cb_digest = digest.len() as u32;
    let ok = CryptHashCertificate(
        0,
        CALG_SHA1,
        0,
        input.as_ptr(),
        u32::try_from(input.len()).map_err(|_| E_INVALIDARG)?,
        digest.as_mut_ptr(),
        &mut cb_digest,
    );
    if ok == FALSE || cb_digest != 20 {
        let err = crate::teb::last_error();
        return Err(if err != 0 {
            hresult_from_win32(err)
        } else {
            E_FAIL
        });
    }
    Ok(digest)
}

fn format_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn encode_utf16le(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// Export 1: _AxlGetIssuerPublicKeyHash (mscorwks.dll ord 33, RVA 0x2bbd70)
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI _AxlGetIssuerPublicKeyHash(PCCERT_CONTEXT pCertContext, LPWSTR *ppwszPublicKeyHash)`
pub unsafe extern "win64" fn _AxlGetIssuerPublicKeyHash(
    p_cert_context: *const c_void,
    ppwsz_public_key_hash: *mut LPWSTR,
) -> HRESULT {
    if ppwsz_public_key_hash.is_null() {
        return E_INVALIDARG;
    }
    if inaccessible(ppwsz_public_key_hash as usize, size_of::<LPWSTR>(), true).is_some() {
        return E_POINTER;
    }
    ppwsz_public_key_hash.write_unaligned(null_mut());

    if p_cert_context.is_null() {
        return E_INVALIDARG;
    }
    let cert_ctx = match read_struct_checked(p_cert_context.cast::<CertContextRaw>()) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    if cert_ctx.pb_cert_encoded.is_null() || cert_ctx.cb_cert_encoded == 0 {
        return E_INVALIDARG;
    }
    if inaccessible(
        cert_ctx.pb_cert_encoded as usize,
        cert_ctx.cb_cert_encoded as usize,
        false,
    )
    .is_some()
    {
        return E_POINTER;
    }

    let para = CertChainParaRaw {
        cb_size: size_of::<CertChainParaRaw>() as u32,
        dw_usage_match_type: 0,
        c_usage_identifier: 0,
        _pad0: 0,
        rgpsz_usage_identifier: null(),
        _reserved: 0,
    };
    let mut raw_chain: *mut c_void = null_mut();
    let ok = CertGetCertificateChain(
        null_mut(),
        p_cert_context,
        null(),
        cert_ctx.h_cert_store,
        (&para as *const CertChainParaRaw).cast(),
        AXL_CHAIN_FLAGS,
        null_mut(),
        &mut raw_chain,
    );
    if ok == FALSE || raw_chain.is_null() {
        let le = crate::teb::last_error();
        return if le != 0 {
            hresult_from_win32(le)
        } else {
            E_FAIL
        };
    }
    let _chain_guard = OwnedChain(raw_chain);

    let chain_hdr = match read_struct_checked(raw_chain.cast::<CertChainContextRaw>()) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    if chain_hdr.c_chain == 0 || chain_hdr.rgp_chain.is_null() {
        return CERT_E_CHAINING;
    }
    let p_simple = match read_struct_checked(chain_hdr.rgp_chain) {
        Ok(p) if !p.is_null() => p,
        _ => return CERT_E_CHAINING,
    };
    let simple = match read_struct_checked(p_simple) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if simple.c_element == 0 || simple.rgp_element.is_null() {
        return CERT_E_CHAINING;
    }

    // Verified at mscorwks.dll RVA 0x2bbc5a..0x2bbc83:
    // - If cElement == 1: reject partial chain / non-self-signed leaf with CERT_E_CHAINING;
    //   otherwise the self-signed certificate is its own issuer (rgpElement[0]).
    // - If cElement >= 2: use immediate issuer rgpElement[1].
    let issuer_elem_ptr = if simple.c_element == 1 {
        if (chain_hdr.trust_status.dw_error_status & CERT_TRUST_IS_PARTIAL_CHAIN) != 0 {
            return CERT_E_CHAINING;
        }
        let p_elem0 = match read_struct_checked(simple.rgp_element) {
            Ok(p) if !p.is_null() => p,
            _ => return CERT_E_CHAINING,
        };
        let elem0 = match read_struct_checked(p_elem0) {
            Ok(e) => e,
            Err(hr) => return hr,
        };
        if (elem0.trust_status.dw_info_status & CERT_TRUST_IS_SELF_SIGNED) == 0 {
            return CERT_E_CHAINING;
        }
        elem0.p_cert_context
    } else {
        let p_elem1 = match read_struct_checked(simple.rgp_element.add(1)) {
            Ok(p) if !p.is_null() => p,
            _ => return CERT_E_CHAINING,
        };
        let elem1 = match read_struct_checked(p_elem1) {
            Ok(e) => e,
            Err(hr) => return hr,
        };
        elem1.p_cert_context
    };

    let issuer_ctx = match read_struct_checked(issuer_elem_ptr) {
        Ok(c) => c,
        Err(_) => return CERT_E_CHAINING,
    };
    if issuer_ctx.p_cert_info.is_null()
        || inaccessible(issuer_ctx.p_cert_info as usize, CERT_INFO_MIN_SIZE, false).is_some()
    {
        return CERT_E_CHAINING;
    }
    let cb_pub = issuer_ctx
        .p_cert_info
        .add(CERT_INFO_SPKI_PUBKEY_CB_OFF)
        .cast::<u32>()
        .read_unaligned();
    let pb_pub = issuer_ctx
        .p_cert_info
        .add(CERT_INFO_SPKI_PUBKEY_PB_OFF)
        .cast::<*const u8>()
        .read_unaligned();
    if pb_pub.is_null() || cb_pub == 0 || cb_pub as usize > MAX_ATTR_BLOB_BYTES {
        return CERT_E_CHAINING;
    }
    if inaccessible(pb_pub as usize, cb_pub as usize, false).is_some() {
        return E_POINTER;
    }
    let mut pub_bytes = vec![0u8; cb_pub as usize];
    if read_guest_io_bytes(pb_pub, &mut pub_bytes).is_err() {
        return E_POINTER;
    }

    let digest = match sha1_bytes(&pub_bytes) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let wide_hex = match alloc_lower_hex_wide(&digest) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    ppwsz_public_key_hash.write_unaligned(wide_hex);
    S_OK
}

// ---------------------------------------------------------------------------
// Export 2: GetPermissionRequests (mscorwks.dll ord 84, RVA 0x738250)
// ---------------------------------------------------------------------------

/// `HRESULT STDMETHODCALLTYPE GetPermissionRequests(LPCWSTR pwszFileName, BYTE **ppbMinimal, DWORD *pcbMinimal, BYTE **ppbOptional, DWORD *pcbOptional, BYTE **ppbRefused, DWORD *pcbRefused)`
pub unsafe extern "win64" fn GetPermissionRequests(
    pwsz_file_name: LPCWSTR,
    ppb_minimal: *mut *mut u8,
    pcb_minimal: *mut u32,
    ppb_optional: *mut *mut u8,
    pcb_optional: *mut u32,
    ppb_refused: *mut *mut u8,
    pcb_refused: *mut u32,
) -> HRESULT {
    let outputs = [
        (ppb_minimal as usize, 8), (pcb_minimal as usize, 4),
        (ppb_optional as usize, 8), (pcb_optional as usize, 4),
        (ppb_refused as usize, 8), (pcb_refused as usize, 4),
    ];
    if !outputs_valid(&outputs) {
        return E_POINTER;
    }
    ppb_minimal.write_unaligned(null_mut());
    pcb_minimal.write_unaligned(0);
    ppb_optional.write_unaligned(null_mut());
    pcb_optional.write_unaligned(0);
    ppb_refused.write_unaligned(null_mut());
    pcb_refused.write_unaligned(0);

    if pwsz_file_name.is_null() {
        return E_INVALIDARG;
    }
    let path = match read_terminated_text(pwsz_file_name as usize, true, MAX_STR_CHARS) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(err) => {
            return if err == 0x57 {
                E_INVALIDARG
            } else {
                E_POINTER
            };
        }
    };
    let path = crate::strings::to_wide_z(&path);

    let mut raw_disp: *mut c_void = null_mut();
    let hr = MetaDataGetDispenser(
        &CLSID_CorMetaDataDispenser,
        &IID_IMetaDataDispenserEx,
        &mut raw_disp,
    );
    if hr < 0 || raw_disp.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let disp = OwnedCom(raw_disp);

    // IMetaDataDispenser::OpenScope (slot 4)
    let open_scope = match method(disp.as_ptr(), 4) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut raw_asm_import: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        open_scope,
        disp.as_ptr() as u64,
        path.as_ptr() as u64,
        0,
        (&IID_IMetaDataAssemblyImport as *const Guid) as u64,
        (&mut raw_asm_import as *mut *mut c_void) as u64,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 || raw_asm_import.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let asm_import = OwnedCom(raw_asm_import);

    let mut raw_imd: *mut c_void = null_mut();
    let hr = super::GetMetaDataInternalInterfaceFromPublic(
        asm_import.as_ptr(),
        &IID_IMD_INTERNAL_IMPORT,
        &mut raw_imd,
    );
    if hr < 0 || raw_imd.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let imd = OwnedCom(raw_imd);

    // IMDInternalImport::GetAssemblyFromScope (slot 83)
    let get_asm_from_scope = match method(imd.as_ptr(), 83) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut tk_assembly: u32 = 0;
    let hr = crate::call_guest8(
        get_asm_from_scope,
        imd.as_ptr() as u64,
        (&mut tk_assembly as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }

    // IMDInternalImport::EnumPermissionSetsInit (slot 22)
    let enum_perm_init = match method(imd.as_ptr(), 22) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let enum_next = match method(imd.as_ptr(), 18) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let get_perm_props = match method(imd.as_ptr(), 72) {
        Ok(f) => f,
        Err(hr) => return hr,
    };

    let mut md_enum = OwnedMdEnum {
        imd: imd.as_ptr(),
        henum: HEnumInternal {
            tk_kind: 0,
            ul_count: 0,
            enum_type: 0,
            ul_start: 0,
            ul_end: 0,
            ul_cur: 0,
            cursor: [0u8; 32],
        },
        active: false,
    };
    let hr = crate::call_guest8(
        enum_perm_init,
        imd.as_ptr() as u64,
        tk_assembly as u64,
        0,
        (&mut md_enum.henum as *mut HEnumInternal) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    md_enum.active = true;

    let mut minimal: Option<Vec<u8>> = None;
    let mut optional: Option<Vec<u8>> = None;
    let mut refused: Option<Vec<u8>> = None;

    let mut tk_perm: u32 = 0;
    let mut remaining = MAX_PERM_BLOB_BYTES;
    while (crate::call_guest8(
        enum_next,
        imd.as_ptr() as u64,
        (&mut md_enum.henum as *mut HEnumInternal) as u64,
        (&mut tk_perm as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as u8)
        != 0
    {
        let mut action: u32 = 0;
        let mut pv_perm: *const c_void = null();
        let mut cb_perm: u32 = 0;
        let hr = crate::call_guest8(
            get_perm_props,
            imd.as_ptr() as u64,
            tk_perm as u64,
            (&mut action as *mut u32) as u64,
            (&mut pv_perm as *mut *const c_void) as u64,
            (&mut cb_perm as *mut u32) as u64,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return hr;
        }
        if !matches!(action, DCL_REQUEST_MINIMUM | DCL_REQUEST_OPTIONAL | DCL_REQUEST_REFUSE)
            || cb_perm == 0
        {
            continue;
        }
        if cb_perm as usize > remaining {
            return E_OUTOFMEMORY;
        }
        remaining -= cb_perm as usize;
        if !guest_io_accessible(pv_perm as usize, cb_perm as usize, false) {
            return E_POINTER;
        }
        let mut blob = vec![0u8; cb_perm as usize];
        if read_guest_io_bytes(pv_perm.cast(), &mut blob).is_err() {
            return E_POINTER;
        }
        match action {
            DCL_REQUEST_MINIMUM => minimal = Some(blob),
            DCL_REQUEST_OPTIONAL => optional = Some(blob),
            DCL_REQUEST_REFUSE => refused = Some(blob),
            _ => {}
        }
    }

    if !outputs_valid(&outputs) {
        return E_POINTER;
    }
    let mut min_ptr: *mut u8 = null_mut();
    let mut opt_ptr: *mut u8 = null_mut();
    let mut ref_ptr: *mut u8 = null_mut();

    if let Some(ref bytes) = minimal {
        match alloc_process_heap_bytes(bytes) {
            Ok(p) => min_ptr = p,
            Err(hr) => return hr,
        }
    }
    if let Some(ref bytes) = optional {
        match alloc_process_heap_bytes(bytes) {
            Ok(p) => opt_ptr = p,
            Err(hr) => {
                free_process_heap_ptr(min_ptr);
                return hr;
            }
        }
    }
    if let Some(ref bytes) = refused {
        match alloc_process_heap_bytes(bytes) {
            Ok(p) => ref_ptr = p,
            Err(hr) => {
                free_process_heap_ptr(opt_ptr);
                free_process_heap_ptr(min_ptr);
                return hr;
            }
        }
    }

    if let Some(ref bytes) = minimal {
        ppb_minimal.write_unaligned(min_ptr);
        pcb_minimal.write_unaligned(bytes.len() as u32);
    }
    if let Some(ref bytes) = optional {
        ppb_optional.write_unaligned(opt_ptr);
        pcb_optional.write_unaligned(bytes.len() as u32);
    }
    if let Some(ref bytes) = refused {
        ppb_refused.write_unaligned(ref_ptr);
        pcb_refused.write_unaligned(bytes.len() as u32);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Export 3: TranslateSecurityAttributes (mscorwks.dll ord 130, RVA 0x718dd0)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum AttrValue {
    Bool(bool),
    Char(u16),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Str(Option<String>),
    TypeName(Option<String>),
    Enum(i64),
    Array(Option<Vec<AttrValue>>),
}

impl AttrValue {
    fn as_bool(&self) -> Option<bool> {
        match *self {
            AttrValue::Bool(v) => Some(v),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match *self {
            AttrValue::I64(v) => Some(v),
            AttrValue::U64(v) => i64::try_from(v).ok(),
            AttrValue::Enum(v) => Some(v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<Option<&str>> {
        match self {
            AttrValue::Str(s) | AttrValue::TypeName(s) => Some(s.as_deref()),
            _ => None,
        }
    }

    fn to_xml_string(&self) -> Option<String> {
        match self {
            AttrValue::Bool(v) => Some(if *v { "true" } else { "false" }.to_string()),
            AttrValue::Char(c) => char::from_u32(u32::from(*c)).map(|ch| ch.to_string()),
            AttrValue::I64(v) => Some(v.to_string()),
            AttrValue::U64(v) => Some(v.to_string()),
            AttrValue::F32(v) => Some(v.to_string()),
            AttrValue::F64(v) => Some(v.to_string()),
            AttrValue::Str(Some(s)) | AttrValue::TypeName(Some(s)) => Some(s.clone()),
            AttrValue::Str(None) | AttrValue::TypeName(None) => None,
            AttrValue::Enum(v) => Some(v.to_string()),
            AttrValue::Array(Some(items)) => {
                let parts: Vec<String> = items.iter().filter_map(Self::to_xml_string).collect();
                Some(parts.join(";"))
            }
            AttrValue::Array(None) => None,
        }
    }
}

struct NamedArg {
    is_field: bool,
    name: String,
    value: AttrValue,
}

fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize, len: usize) -> Result<&'a [u8], HRESULT> {
    let end = pos.checked_add(len).ok_or(CORSECATTR_E_TRUNCATED)?;
    let slice = buf.get(*pos..end).ok_or(CORSECATTR_E_TRUNCATED)?;
    *pos = end;
    Ok(slice)
}

fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8, HRESULT> {
    Ok(read_bytes(buf, pos, 1)?[0])
}

fn read_u16_le(buf: &[u8], pos: &mut usize) -> Result<u16, HRESULT> {
    let b = read_bytes(buf, pos, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32_le(buf: &[u8], pos: &mut usize) -> Result<u32, HRESULT> {
    let b = read_bytes(buf, pos, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u64_le(buf: &[u8], pos: &mut usize) -> Result<u64, HRESULT> {
    let b = read_bytes(buf, pos, 8)?;
    Ok(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn read_ser_string(buf: &[u8], pos: &mut usize) -> Result<Option<String>, HRESULT> {
    let first = *buf.get(*pos).ok_or(CORSECATTR_E_TRUNCATED)?;
    if first == 0xFF {
        *pos += 1;
        return Ok(None);
    }
    let len = read_compressed_uint(buf, pos).ok_or(CORSECATTR_E_TRUNCATED)? as usize;
    if len > MAX_STR_CHARS * 4 {
        return Err(CORSECATTR_E_TRUNCATED);
    }
    let raw = read_bytes(buf, pos, len)?;
    let s = std::str::from_utf8(raw).map_err(|_| CORSECATTR_E_TRUNCATED)?;
    Ok(Some(s.to_string()))
}

fn read_typed_value(
    buf: &[u8],
    pos: &mut usize,
    ty: u8,
    enum_name: Option<&str>,
    elem_ty: Option<(u8, Option<&str>)>,
) -> Result<AttrValue, HRESULT> {
    match ty {
        ELEMENT_TYPE_BOOLEAN => Ok(AttrValue::Bool(read_u8(buf, pos)? != 0)),
        ELEMENT_TYPE_CHAR => Ok(AttrValue::Char(read_u16_le(buf, pos)?)),
        ELEMENT_TYPE_I1 => Ok(AttrValue::I64(i64::from(read_u8(buf, pos)? as i8))),
        ELEMENT_TYPE_U1 => Ok(AttrValue::U64(u64::from(read_u8(buf, pos)?))),
        ELEMENT_TYPE_I2 => Ok(AttrValue::I64(i64::from(read_u16_le(buf, pos)? as i16))),
        ELEMENT_TYPE_U2 => Ok(AttrValue::U64(u64::from(read_u16_le(buf, pos)?))),
        ELEMENT_TYPE_I4 => Ok(AttrValue::I64(i64::from(read_u32_le(buf, pos)? as i32))),
        ELEMENT_TYPE_U4 => Ok(AttrValue::U64(u64::from(read_u32_le(buf, pos)?))),
        ELEMENT_TYPE_I8 => Ok(AttrValue::I64(read_u64_le(buf, pos)? as i64)),
        ELEMENT_TYPE_U8 => Ok(AttrValue::U64(read_u64_le(buf, pos)?)),
        ELEMENT_TYPE_R4 => Ok(AttrValue::F32(f32::from_bits(read_u32_le(buf, pos)?))),
        ELEMENT_TYPE_R8 => Ok(AttrValue::F64(f64::from_bits(read_u64_le(buf, pos)?))),
        ELEMENT_TYPE_STRING => Ok(AttrValue::Str(read_ser_string(buf, pos)?)),
        SERIALIZATION_TYPE_TYPE => Ok(AttrValue::TypeName(read_ser_string(buf, pos)?)),
        SERIALIZATION_TYPE_ENUM => {
            let ename = enum_name.unwrap_or("");
            let val = if ename.ends_with("IsolatedStorageContainment") {
                read_u64_le(buf, pos)? as i64
            } else {
                i64::from(read_u32_le(buf, pos)? as i32)
            };
            Ok(AttrValue::Enum(val))
        }
        ELEMENT_TYPE_SZARRAY => {
            let (inner_ty, inner_enum) = elem_ty.ok_or(CORSECATTR_E_TRUNCATED)?;
            let count = read_u32_le(buf, pos)?;
            if count == 0xFFFF_FFFF {
                return Ok(AttrValue::Array(None));
            }
            if count > MAX_ARRAY_ELEMS {
                return Err(CORSECATTR_E_TRUNCATED);
            }
            let mut items = Vec::with_capacity(count as usize);
            for _ in 0..count {
                items.push(read_typed_value(buf, pos, inner_ty, inner_enum, None)?);
            }
            Ok(AttrValue::Array(Some(items)))
        }
        _ => Err(CORSECATTR_E_TRUNCATED),
    }
}

fn parse_named_args(blob: &[u8], count: u16) -> Result<Vec<NamedArg>, HRESULT> {
    let mut pos = 0usize;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let tag = read_u8(blob, &mut pos)?;
        let is_field = match tag {
            SERIALIZATION_TYPE_FIELD => true,
            SERIALIZATION_TYPE_PROPERTY => false,
            _ => return Err(CORSECATTR_E_TRUNCATED),
        };
        let ty = read_u8(blob, &mut pos)?;
        let mut enum_name: Option<String> = None;
        let mut elem_spec: Option<(u8, Option<String>)> = None;
        match ty {
            SERIALIZATION_TYPE_ENUM => {
                let s = read_ser_string(blob, &mut pos)?.ok_or(CORSECATTR_E_TRUNCATED)?;
                if s.is_empty() {
                    return Err(CORSECATTR_E_TRUNCATED);
                }
                enum_name = Some(s);
            }
            ELEMENT_TYPE_SZARRAY => {
                let ety = read_u8(blob, &mut pos)?;
                let eenum = if ety == SERIALIZATION_TYPE_ENUM {
                    let s = read_ser_string(blob, &mut pos)?.ok_or(CORSECATTR_E_TRUNCATED)?;
                    if s.is_empty() {
                        return Err(CORSECATTR_E_TRUNCATED);
                    }
                    Some(s)
                } else {
                    None
                };
                elem_spec = Some((ety, eenum));
            }
            ELEMENT_TYPE_BOOLEAN
            | ELEMENT_TYPE_CHAR
            | ELEMENT_TYPE_I1
            | ELEMENT_TYPE_U1
            | ELEMENT_TYPE_I2
            | ELEMENT_TYPE_U2
            | ELEMENT_TYPE_I4
            | ELEMENT_TYPE_U4
            | ELEMENT_TYPE_I8
            | ELEMENT_TYPE_U8
            | ELEMENT_TYPE_R4
            | ELEMENT_TYPE_R8
            | ELEMENT_TYPE_STRING
            | SERIALIZATION_TYPE_TYPE => {}
            _ => return Err(CORSECATTR_E_TRUNCATED),
        }

        let name = read_ser_string(blob, &mut pos)?.ok_or(CORSECATTR_E_TRUNCATED)?;
        if name.is_empty() {
            return Err(CORSECATTR_E_TRUNCATED);
        }
        let elem_ref = elem_spec
            .as_ref()
            .map(|(et, en)| (*et, en.as_deref()));
        let value = read_typed_value(blob, &mut pos, ty, enum_name.as_deref(), elem_ref)?;
        out.push(NamedArg {
            is_field,
            name,
            value,
        });
    }
    Ok(out)
}

unsafe fn resolve_assembly_ref(
    p_asm_import: *mut c_void,
    tk_assembly_ref: u32,
) -> Result<String, HRESULT> {
    if (tk_assembly_ref & 0xFF00_0000) != 0x2300_0000 || (tk_assembly_ref & 0x00FF_FFFF) == 0 {
        return Err(CORSECATTR_E_BAD_ATTRIBUTE);
    }
    if p_asm_import.is_null() {
        return Err(E_INVALIDARG);
    }
    // IMetaDataAssemblyImport::GetAssemblyRefProps (slot 4, verified at RVA 0x61c853)
    let get_ar_props = method(p_asm_import, 4)?;
    let mut name_buf = [0u16; 512];
    let mut locale_buf = [0u16; 128];
    let mut name_cch: u32 = 0;
    let mut pub_key_ptr: *const c_void = null();
    let mut pub_key_len: u32 = 0;
    let mut flags: u32 = 0;
    let mut meta = AssemblyMetaData {
        us_major_version: 0,
        us_minor_version: 0,
        us_build_number: 0,
        us_revision_number: 0,
        sz_locale: locale_buf.as_mut_ptr(),
        cb_locale: locale_buf.len() as u32,
        _pad0: 0,
        r_processor: null_mut(),
        ul_processor: 0,
        _pad1: 0,
        r_os: null_mut(),
        ul_os: 0,
        _pad2: 0,
    };

    let hr = crate::call_guest11(
        get_ar_props,
        [
            p_asm_import as u64,
            tk_assembly_ref as u64,
            (&mut pub_key_ptr as *mut *const c_void) as u64,
            (&mut pub_key_len as *mut u32) as u64,
            name_buf.as_mut_ptr() as u64,
            name_buf.len() as u64,
            (&mut name_cch as *mut u32) as u64,
            (&mut meta as *mut AssemblyMetaData) as u64,
            0,
            0,
            (&mut flags as *mut u32) as u64,
        ],
    )
    .ok_or(E_FAIL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }

    if name_cch as usize > name_buf.len() || meta.cb_locale as usize > locale_buf.len() {
        return Err(E_INVALIDARG);
    }
    let used_name = name_cch as usize;
    let name_end = name_buf[..used_name]
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(used_name);
    let asm_name = String::from_utf16_lossy(&name_buf[..name_end]);
    if asm_name.is_empty() {
        return Err(CLDB_E_RECORD_NOTFOUND);
    }

    let used_loc = (meta.cb_locale as usize).min(locale_buf.len());
    let loc_end = locale_buf[..used_loc]
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(used_loc);
    let locale_raw = String::from_utf16_lossy(&locale_buf[..loc_end]);
    let culture = if locale_raw.is_empty() {
        "neutral"
    } else {
        locale_raw.as_str()
    };

    let pkt_str = if !pub_key_ptr.is_null() && pub_key_len > 0 {
        if pub_key_len as usize > 65536
            || inaccessible(pub_key_ptr as usize, pub_key_len as usize, false).is_some()
        {
            return Err(E_POINTER);
        }
        let mut pk = vec![0u8; pub_key_len as usize];
        read_guest_io_bytes(pub_key_ptr.cast(), &mut pk).map_err(|_| E_POINTER)?;
        if (flags & AF_PUBLIC_KEY) != 0 {
            let digest = sha1_bytes(&pk)?;
            let mut tok = [0u8; 8];
            for i in 0..8 {
                tok[i] = digest[19 - i];
            }
            format_hex_lower(&tok)
        } else {
            format_hex_lower(&pk)
        }
    } else {
        "null".to_string()
    };

    Ok(format!(
        "{}, Version={}.{}.{}.{}, Culture={}, PublicKeyToken={}",
        asm_name,
        meta.us_major_version,
        meta.us_minor_version,
        meta.us_build_number,
        meta.us_revision_number,
        culture,
        pkt_str,
    ))
}

fn format_security_perm_flags(flags: u32) -> String {
    const TABLE: &[(u32, &str)] = &[
        (0x0001, "Assertion"),
        (0x0002, "UnmanagedCode"),
        (0x0004, "SkipVerification"),
        (0x0008, "Execution"),
        (0x0010, "ControlThread"),
        (0x0020, "ControlEvidence"),
        (0x0040, "ControlPolicy"),
        (0x0080, "SerializationFormatter"),
        (0x0100, "ControlDomainPolicy"),
        (0x0200, "ControlPrincipal"),
        (0x0400, "ControlAppDomain"),
        (0x0800, "RemotingConfiguration"),
        (0x1000, "Infrastructure"),
        (0x2000, "BindingRedirects"),
    ];
    if flags == 0x3FFF {
        return "AllFlags".to_string();
    }
    let mut parts = Vec::new();
    for &(bit, label) in TABLE {
        if (flags & bit) != 0 {
            parts.push(label);
        }
    }
    if parts.is_empty() {
        "NoFlags".to_string()
    } else {
        parts.join(", ")
    }
}

fn format_reflection_perm_flags(flags: u32) -> String {
    const TABLE: &[(u32, &str)] = &[
        (0x01, "TypeInformation"),
        (0x02, "MemberAccess"),
        (0x04, "ReflectionEmit"),
        (0x08, "RestrictedMemberAccess"),
    ];
    let mut parts = Vec::new();
    for &(bit, label) in TABLE {
        if (flags & bit) != 0 {
            parts.push(label);
        }
    }
    if parts.is_empty() {
        "NoFlags".to_string()
    } else {
        parts.join(", ")
    }
}

fn format_ui_window(val: i64) -> &'static str {
    match val {
        0 => "NoWindows",
        1 => "SafeSubWindows",
        2 => "SafeTopLevelWindows",
        3 => "AllWindows",
        _ => "NoWindows",
    }
}

fn format_ui_clipboard(val: i64) -> &'static str {
    match val {
        0 => "NoClipboard",
        1 => "OwnClipboard",
        2 => "AllClipboard",
        _ => "NoClipboard",
    }
}

fn format_security_zone(val: i64) -> &'static str {
    match val {
        0 => "MyComputer",
        1 => "Intranet",
        2 => "Trusted",
        3 => "Internet",
        4 => "Untrusted",
        _ => "NoZone",
    }
}

fn format_host_protection_resources(flags: u32) -> String {
    const TABLE: &[(u32, &str)] = &[
        (0x001, "Synchronization"),
        (0x002, "SharedState"),
        (0x004, "ExternalProcessMgmt"),
        (0x008, "SelfAffectingProcessMgmt"),
        (0x010, "ExternalThreading"),
        (0x020, "SelfAffectingThreading"),
        (0x040, "SecurityInfrastructure"),
        (0x080, "UI"),
        (0x100, "MayLeakOnAbort"),
    ];
    if flags == 0x1FF {
        return "All".to_string();
    }
    let mut parts = Vec::new();
    for &(bit, label) in TABLE {
        if (flags & bit) != 0 {
            parts.push(label);
        }
    }
    if parts.is_empty() {
        "None".to_string()
    } else {
        parts.join(", ")
    }
}

fn build_ipermission_xml(class_name: &str, asm_name: &str, attrs: &[(String, String)]) -> String {
    let mut xml = format!(
        "<IPermission class=\"{}, {}\"\r\nversion=\"1\"",
        xml_escape(class_name),
        xml_escape(asm_name),
    );
    for (k, v) in attrs {
        xml.push_str("\r\n");
        xml.push_str(&xml_escape(k));
        xml.push_str("=\"");
        xml.push_str(&xml_escape(v));
        xml.push('"');
    }
    xml.push_str("/>\r\n");
    xml
}

fn missing_member_hr(is_field: bool) -> HRESULT {
    if is_field {
        CORSECATTR_E_NO_FIELD
    } else {
        CORSECATTR_E_NO_PROPERTY
    }
}

enum TranslatedEntry {
    CasPermission(String),
    CasUnrestrictedSet,
    CasRawXml(String),
    NonCasPermission(String),
}

fn translate_one_attribute(
    class_name: &str,
    asm_name: &str,
    args: &[NamedArg],
) -> Result<TranslatedEntry, HRESULT> {
    if class_name == "System.Security.Permissions.SecurityAttribute"
        || class_name == "System.Security.Permissions.CodeAccessSecurityAttribute"
    {
        return Err(CORSECATTR_E_ABSTRACT);
    }

    match class_name {
        "System.Security.Permissions.SecurityPermissionAttribute" => {
            let mut unrestricted = false;
            let mut flags: u32 = 0;
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Flags" => {
                        flags = arg.value.as_i64().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? as u32;
                    }
                    prop => {
                        let bit = match prop {
                            "Assertion" => 0x0001u32,
                            "UnmanagedCode" => 0x0002,
                            "SkipVerification" => 0x0004,
                            "Execution" => 0x0008,
                            "ControlThread" => 0x0010,
                            "ControlEvidence" => 0x0020,
                            "ControlPolicy" => 0x0040,
                            "SerializationFormatter" => 0x0080,
                            "ControlDomainPolicy" => 0x0100,
                            "ControlPrincipal" => 0x0200,
                            "ControlAppDomain" => 0x0400,
                            "RemotingConfiguration" => 0x0800,
                            "Infrastructure" => 0x1000,
                            "BindingRedirects" => 0x2000,
                            _ => return Err(CORSECATTR_E_NO_PROPERTY),
                        };
                        if arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            flags |= bit;
                        } else {
                            flags &= !bit;
                        }
                    }
                }
            }
            let attrs = if unrestricted {
                vec![("Unrestricted".to_string(), "true".to_string())]
            } else if flags != 0 {
                vec![("Flags".to_string(), format_security_perm_flags(flags))]
            } else {
                Vec::new()
            };
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.SecurityPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.FileIOPermissionAttribute" => {
            let mut unrestricted = false;
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Read" | "Write" | "Append" | "PathDiscovery" | "ChangeAccessControl"
                    | "ViewAccessControl" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            attrs.push((arg.name.clone(), s.to_string()));
                        }
                    }
                    "All" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            for k in ["Read", "Write", "Append", "PathDiscovery"] {
                                attrs.push((k.to_string(), s.to_string()));
                            }
                        }
                    }
                    "ViewAndModify" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            for k in ["Read", "Write", "Append", "PathDiscovery"] {
                                attrs.push((k.to_string(), s.to_string()));
                            }
                        }
                    }
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            if unrestricted {
                attrs.clear();
                attrs.push(("Unrestricted".to_string(), "true".to_string()));
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.FileIOPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.EnvironmentPermissionAttribute" => {
            let mut unrestricted = false;
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Read" | "Write" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            attrs.push((arg.name.clone(), s.to_string()));
                        }
                    }
                    "All" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            attrs.push(("Read".to_string(), s.to_string()));
                            attrs.push(("Write".to_string(), s.to_string()));
                        }
                    }
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            if unrestricted {
                attrs.clear();
                attrs.push(("Unrestricted".to_string(), "true".to_string()));
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.EnvironmentPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.RegistryPermissionAttribute" => {
            let mut unrestricted = false;
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Read" | "Write" | "Create" | "ChangeAccessControl" | "ViewAccessControl" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            attrs.push((arg.name.clone(), s.to_string()));
                        }
                    }
                    "All" | "ViewAndModify" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            for k in ["Read", "Write", "Create"] {
                                attrs.push((k.to_string(), s.to_string()));
                            }
                        }
                    }
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            if unrestricted {
                attrs.clear();
                attrs.push(("Unrestricted".to_string(), "true".to_string()));
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.RegistryPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.ReflectionPermissionAttribute" => {
            let mut unrestricted = false;
            let mut flags: u32 = 0;
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Flags" => {
                        flags = arg.value.as_i64().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? as u32;
                    }
                    "TypeInformation" => {
                        if arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            flags |= 0x01;
                        }
                    }
                    "MemberAccess" => {
                        if arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            flags |= 0x02;
                        }
                    }
                    "ReflectionEmit" => {
                        if arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            flags |= 0x04;
                        }
                    }
                    "RestrictedMemberAccess" => {
                        if arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            flags |= 0x08;
                        }
                    }
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            let attrs = if unrestricted {
                vec![("Unrestricted".to_string(), "true".to_string())]
            } else if flags != 0 {
                vec![("Flags".to_string(), format_reflection_perm_flags(flags))]
            } else {
                Vec::new()
            };
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.ReflectionPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.UIPermissionAttribute" => {
            let mut unrestricted = false;
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Window" => {
                        let v = arg.value.as_i64().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                        attrs.push(("Window".to_string(), format_ui_window(v).to_string()));
                    }
                    "Clipboard" => {
                        let v = arg.value.as_i64().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                        attrs.push(("Clipboard".to_string(), format_ui_clipboard(v).to_string()));
                    }
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            if unrestricted {
                attrs.clear();
                attrs.push(("Unrestricted".to_string(), "true".to_string()));
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.UIPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.PermissionSetAttribute" => {
            let mut unrestricted = false;
            let mut name_opt: Option<String> = None;
            let mut xml_opt: Option<String> = None;
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Name" => {
                        name_opt = arg
                            .value
                            .as_str()
                            .ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?
                            .map(|s| s.to_string());
                    }
                    "XML" => {
                        xml_opt = arg
                            .value
                            .as_str()
                            .ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?
                            .map(|s| s.to_string());
                    }
                    "UnicodeEncoded" | "File" | "Hex" => {}
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            if unrestricted || matches!(name_opt.as_deref(), Some("FullTrust")) {
                return Ok(TranslatedEntry::CasUnrestrictedSet);
            }
            if let Some(raw_xml) = xml_opt {
                let trimmed = raw_xml.trim();
                if !trimmed.starts_with("<PermissionSet") {
                    return Err(CORSECATTR_E_BAD_ATTRIBUTE);
                }
                return Ok(TranslatedEntry::CasRawXml(trimmed.to_string()));
            }
            if matches!(name_opt.as_deref(), Some("Execution")) {
                return Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                    "System.Security.Permissions.SecurityPermission",
                    asm_name,
                    &[("Flags".to_string(), "Execution".to_string())],
                )));
            }
            Ok(TranslatedEntry::CasPermission(String::new()))
        }
        "System.Security.Permissions.StrongNameIdentityPermissionAttribute" => {
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "PublicKey" | "Name" | "Version" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            let xml_key = if arg.name == "PublicKey" {
                                "PublicKeyBlob"
                            } else {
                                arg.name.as_str()
                            };
                            attrs.push((xml_key.to_string(), s.to_string()));
                        }
                    }
                    "Unrestricted" => {}
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.StrongNameIdentityPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.UrlIdentityPermissionAttribute" => {
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Url" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            attrs.push(("Url".to_string(), s.to_string()));
                        }
                    }
                    "Unrestricted" => {}
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.UrlIdentityPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.ZoneIdentityPermissionAttribute" => {
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Zone" => {
                        let v = arg.value.as_i64().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                        attrs.push(("Zone".to_string(), format_security_zone(v).to_string()));
                    }
                    "Unrestricted" => {}
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.ZoneIdentityPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.SiteIdentityPermissionAttribute" => {
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Site" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            attrs.push(("Site".to_string(), s.to_string()));
                        }
                    }
                    "Unrestricted" => {}
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.SiteIdentityPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.PublisherIdentityPermissionAttribute" => {
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "X509Certificate" | "SignedFile" | "CertFile" => {
                        if let Some(s) = arg.value.as_str().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            attrs.push((arg.name.clone(), s.to_string()));
                        }
                    }
                    "Unrestricted" => {}
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.PublisherIdentityPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.IsolatedStorageFilePermissionAttribute" => {
            let mut unrestricted = false;
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "UsageAllowed" | "UserQuota" => {
                        if let Some(v) = arg.value.to_xml_string() {
                            attrs.push((arg.name.clone(), v));
                        }
                    }
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            if unrestricted {
                attrs.clear();
                attrs.push(("Unrestricted".to_string(), "true".to_string()));
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.IsolatedStorageFilePermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.HostProtectionAttribute" => {
            let mut flags: u32 = 0;
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {}
                    "Resources" => {
                        flags = arg.value.as_i64().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? as u32;
                    }
                    prop => {
                        let bit = match prop {
                            "Synchronization" => 0x001u32,
                            "SharedState" => 0x002,
                            "ExternalProcessMgmt" => 0x004,
                            "SelfAffectingProcessMgmt" => 0x008,
                            "ExternalThreading" => 0x010,
                            "SelfAffectingThreading" => 0x020,
                            "SecurityInfrastructure" => 0x040,
                            "UI" => 0x080,
                            "MayLeakOnAbort" => 0x100,
                            _ => return Err(CORSECATTR_E_NO_PROPERTY),
                        };
                        if arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)? {
                            flags |= bit;
                        } else {
                            flags &= !bit;
                        }
                    }
                }
            }
            let attrs = if flags != 0 {
                vec![(
                    "Resources".to_string(),
                    format_host_protection_resources(flags),
                )]
            } else {
                Vec::new()
            };
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.HostProtectionPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.KeyContainerPermissionAttribute" => {
            let mut unrestricted = false;
            let mut attrs = Vec::new();
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Flags" | "KeyStore" | "ProviderName" | "ProviderType" | "KeyContainerName"
                    | "KeySpec" => {
                        if let Some(v) = arg.value.to_xml_string() {
                            attrs.push((arg.name.clone(), v));
                        }
                    }
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            if unrestricted {
                attrs.clear();
                attrs.push(("Unrestricted".to_string(), "true".to_string()));
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.KeyContainerPermission",
                asm_name,
                &attrs,
            )))
        }
        "System.Security.Permissions.GacIdentityPermissionAttribute" => {
            for arg in args {
                if arg.name != "Unrestricted" {
                    return Err(missing_member_hr(arg.is_field));
                }
            }
            Ok(TranslatedEntry::CasPermission(build_ipermission_xml(
                "System.Security.Permissions.GacIdentityPermission",
                asm_name,
                &[],
            )))
        }
        // Non-CAS built-in permission: PrincipalPermissionAttribute -> Non-CAS output blob!
        "System.Security.Permissions.PrincipalPermissionAttribute" => {
            let mut unrestricted = false;
            let mut authenticated = true;
            let mut name_val: Option<String> = None;
            let mut role_val: Option<String> = None;
            for arg in args {
                if arg.is_field {
                    return Err(CORSECATTR_E_NO_FIELD);
                }
                match arg.name.as_str() {
                    "Unrestricted" => {
                        unrestricted = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Authenticated" => {
                        authenticated = arg.value.as_bool().ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?;
                    }
                    "Name" => {
                        name_val = arg
                            .value
                            .as_str()
                            .ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?
                            .map(|s| s.to_string());
                    }
                    "Role" => {
                        role_val = arg
                            .value
                            .as_str()
                            .ok_or(CORSECATTR_E_BAD_ATTRIBUTE)?
                            .map(|s| s.to_string());
                    }
                    _ => return Err(CORSECATTR_E_NO_PROPERTY),
                }
            }
            let xml = if unrestricted {
                build_ipermission_xml(
                    "System.Security.Permissions.PrincipalPermission",
                    asm_name,
                    &[("Unrestricted".to_string(), "true".to_string())],
                )
            } else {
                let mut inner = String::from("<Identity");
                inner.push_str(if authenticated {
                    " Authenticated=\"true\""
                } else {
                    " Authenticated=\"false\""
                });
                if let Some(n) = name_val {
                    inner.push_str(" ID=\"");
                    inner.push_str(&xml_escape(&n));
                    inner.push('"');
                }
                if let Some(r) = role_val {
                    inner.push_str(" Role=\"");
                    inner.push_str(&xml_escape(&r));
                    inner.push('"');
                }
                inner.push_str("/>\r\n");
                format!(
                    "<IPermission class=\"System.Security.Permissions.PrincipalPermission, {}\"\r\nversion=\"1\">\r\n{}</IPermission>\r\n",
                    xml_escape(asm_name),
                    inner
                )
            };
            Ok(TranslatedEntry::NonCasPermission(xml))
        }
        // A third-party attribute can implement arbitrary CreatePermission
        // logic. Its class name alone says nothing about the result.
        _ => Err(CORSECATTR_E_BAD_NAME),
    }
}

fn serialize_permission_set_xml(unrestricted: bool, entries: &[String]) -> String {
    if unrestricted {
        return "<PermissionSet class=\"System.Security.PermissionSet\"\r\nversion=\"1\"\r\nUnrestricted=\"true\"/>\r\n"
            .to_string();
    }
    let mut xml = String::from(
        "<PermissionSet class=\"System.Security.PermissionSet\"\r\nversion=\"1\">\r\n",
    );
    for entry in entries {
        xml.push_str(entry);
    }
    xml.push_str("</PermissionSet>\r\n");
    xml
}

/// `HRESULT STDMETHODCALLTYPE TranslateSecurityAttributes(CORSEC_ATTRSET *pPset, BYTE **ppbOutput, DWORD *pcbOutput, BYTE **ppbNonCasOutput, DWORD *pcbNonCasOutput, DWORD *pdwErrorIndex)`
pub unsafe extern "win64" fn TranslateSecurityAttributes(
    p_pset: *const CorSecAttrSet,
    ppb_output: *mut *mut u8,
    pcb_output: *mut u32,
    ppb_non_cas_output: *mut *mut u8,
    pcb_non_cas_output: *mut u32,
    pdw_error_index: *mut u32,
) -> HRESULT {
    let outputs = [
        (ppb_output as usize, 8), (pcb_output as usize, 4),
        (ppb_non_cas_output as usize, 8), (pcb_non_cas_output as usize, 4),
        (pdw_error_index as usize, if pdw_error_index.is_null() { 0 } else { 4 }),
    ];
    if !outputs_valid(&outputs) {
        return E_POINTER;
    }
    ppb_output.write_unaligned(null_mut());
    pcb_output.write_unaligned(0);
    ppb_non_cas_output.write_unaligned(null_mut());
    pcb_non_cas_output.write_unaligned(0);

    let initial_err_idx = if !pdw_error_index.is_null() {
        Some(pdw_error_index.read_unaligned())
    } else {
        None
    };

    if p_pset.is_null() {
        return E_INVALIDARG;
    }
    let pset = match read_struct_checked(p_pset) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    // Validate CorDeclSecurity action and tkObj compatibility (SSCLI 2.0 corperm.h).
    let is_asm_action = matches!(
        pset.dw_action,
        DCL_REQUEST_MINIMUM | DCL_REQUEST_OPTIONAL | DCL_REQUEST_REFUSE
    );
    let is_member_action = matches!(
        pset.dw_action,
        DCL_DEMAND
            | DCL_ASSERT
            | DCL_DENY
            | DCL_PERMIT_ONLY
            | DCL_LINKTIME_CHECK
            | DCL_INHERITANCE_CHECK
    );
    if !is_asm_action && !is_member_action {
        return CORSECATTR_E_BAD_ACTION;
    }
    if pset.tk_obj != 0 {
        match pset.tk_obj & 0xFF00_0000 {
            0x2000_0000 => {
                if !is_asm_action {
                    return CORSECATTR_E_BAD_ACTION_ASM;
                }
            }
            0x0200_0000 | 0x0600_0000 => {
                if !is_member_action {
                    return CORSECATTR_E_BAD_ACTION_OTHER;
                }
            }
            _ => return CORSECATTR_E_BAD_PARENT,
        }
    }

    if pset.dw_attr_count == 0 {
        return S_OK;
    }
    if pset.dw_attr_count > MAX_ATTR_COUNT {
        return E_INVALIDARG;
    }
    if pset.p_attrs.is_null() {
        return E_INVALIDARG;
    }
    let attrs_bytes = match (pset.dw_attr_count as usize).checked_mul(size_of::<CorSecAttribute>()) {
        Some(n) => n,
        None => return E_INVALIDARG,
    };
    if inaccessible(pset.p_attrs as usize, attrs_bytes, false).is_some() {
        return E_POINTER;
    }

    let mut cas_unrestricted = false;
    let mut cas_raw_override: Option<String> = None;
    let mut cas_entries: Vec<String> = Vec::new();
    let mut non_cas_entries: Vec<String> = Vec::new();
    let mut saw_cas = false;

    // Finish reading the guest graph before invoking an assembly importer.
    let mut attrs = Vec::with_capacity(pset.dw_attr_count as usize);
    let mut remaining = MAX_PERM_BLOB_BYTES;
    for i in 0..(pset.dw_attr_count as usize) {
        let attr = pset.p_attrs.add(i).read_unaligned();
        if !pdw_error_index.is_null() {
            pdw_error_index.write_unaligned(attr.dw_error_index);
        }

        if attr.p_name.is_null() {
            return CORSECATTR_E_BAD_NAME;
        }
        let class_name = match read_terminated_text(attr.p_name as usize, false, MAX_STR_CHARS) {
            Ok(s) if !s.is_empty() => s,
            Ok(_) => return CORSECATTR_E_BAD_NAME,
            Err(err) => {
                return if err == 0x57 {
                    CORSECATTR_E_BAD_NAME
                } else {
                    E_POINTER
                };
            }
        };

        let cost = class_name.len() + attr.cb_values as usize;
        if cost > remaining { return E_OUTOFMEMORY; }
        remaining -= cost;

        let named_args = if attr.w_values > 0 {
            if attr.pb_values.is_null() || attr.cb_values == 0 {
                return CORSECATTR_E_TRUNCATED;
            }
            if (attr.cb_values as usize) > MAX_ATTR_BLOB_BYTES {
                return E_OUTOFMEMORY;
            }
            if inaccessible(attr.pb_values as usize, attr.cb_values as usize, false).is_some() {
                return E_POINTER;
            }
            let mut val_bytes = vec![0u8; attr.cb_values as usize];
            if read_guest_io_bytes(attr.pb_values, &mut val_bytes).is_err() {
                return E_POINTER;
            }
            match parse_named_args(&val_bytes, attr.w_values) {
                Ok(v) => v,
                Err(hr) => return hr,
            }
        } else {
            Vec::new()
        };

        attrs.push((attr.dw_error_index, attr.tk_assembly_ref, class_name, named_args));
    }
    let mut output_budget = MAX_PERM_BLOB_BYTES / 2;
    for (index, token, class_name, named_args) in attrs {
        if !pdw_error_index.is_null() {
            pdw_error_index.write_unaligned(index);
        }
        if token != 0 {
            let resolved = resolve_assembly_ref(pset.p_asm_import, token);
            if !outputs_valid(&outputs) { return E_POINTER; }
            match resolved {
                Ok(name) if name.eq_ignore_ascii_case(MSCORLIB_ASM_NAME) => {}
                Ok(_) => return CORSECATTR_E_BAD_NAME,
                Err(hr) => return hr,
            }
        }
        let translated = translate_one_attribute(&class_name, MSCORLIB_ASM_NAME, &named_args);
        if let Ok(TranslatedEntry::CasPermission(s) | TranslatedEntry::NonCasPermission(s)
            | TranslatedEntry::CasRawXml(s)) = &translated {
            if s.len() > output_budget { return E_OUTOFMEMORY; }
            output_budget -= s.len();
        }
        match translated {
            Ok(TranslatedEntry::CasPermission(entry)) => {
                saw_cas = true;
                if !entry.is_empty() {
                    cas_entries.push(entry);
                }
            }
            Ok(TranslatedEntry::CasUnrestrictedSet) => {
                saw_cas = true;
                cas_unrestricted = true;
            }
            Ok(TranslatedEntry::CasRawXml(raw)) => {
                saw_cas = true;
                cas_raw_override = Some(raw);
            }
            Ok(TranslatedEntry::NonCasPermission(entry)) => {
                non_cas_entries.push(entry);
            }
            Err(hr) => return hr,
        }
    }

    let cas_blob = if saw_cas {
        let xml = if cas_unrestricted {
            serialize_permission_set_xml(true, &[])
        } else if let Some(raw) = cas_raw_override {
            raw
        } else {
            serialize_permission_set_xml(false, &cas_entries)
        };
        Some(encode_utf16le(&xml))
    } else {
        None
    };

    let non_cas_blob = if !non_cas_entries.is_empty() {
        let xml = serialize_permission_set_xml(false, &non_cas_entries);
        Some(encode_utf16le(&xml))
    } else {
        None
    };

    let mut cas_ptr: *mut u8 = null_mut();
    let mut non_cas_ptr: *mut u8 = null_mut();

    if let Some(ref bytes) = cas_blob {
        match alloc_process_heap_bytes(bytes) {
            Ok(p) => cas_ptr = p,
            Err(hr) => return hr,
        }
    }
    if let Some(ref bytes) = non_cas_blob {
        match alloc_process_heap_bytes(bytes) {
            Ok(p) => non_cas_ptr = p,
            Err(hr) => {
                free_process_heap_ptr(cas_ptr);
                return hr;
            }
        }
    }

    if let Some(ref bytes) = cas_blob {
        ppb_output.write_unaligned(cas_ptr);
        pcb_output.write_unaligned(bytes.len() as u32);
    }
    if let Some(ref bytes) = non_cas_blob {
        ppb_non_cas_output.write_unaligned(non_cas_ptr);
        pcb_non_cas_output.write_unaligned(bytes.len() as u32);
    }
    if let Some(orig) = initial_err_idx {
        pdw_error_index.write_unaligned(orig);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::kernel32::file::{CreateFileW, DeleteFileW, WriteFile};
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::crypt32::{
        CertAddEncodedCertificateToStore, CertCloseStore, CertCreateCertificateContext,
        CertFreeCertificateContext, CertOpenStore,
    };
    use crate::misc::rometadata::open_scope_from_bytes;
    use crate::strings::{read_wide_z, to_wide_z};
    use crate::types::{HANDLE, INVALID_HANDLE_VALUE};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    // Synthetic Ed25519 Test CA (self-signed; SPKI PublicKey SHA-1 = de3cdd00b6c3e05791a7ba5158fad7ec4b22859c)
    const TEST_CA_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0x2F, 0x30, 0x81, 0xE2, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02, 0x10,
        0x00, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06,
        0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F,
        0x72, 0x79, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D, 0x32,
        0x30, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F, 0x32,
        0x30, 0x39, 0x35, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30,
        0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72,
        0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43,
        0x41, 0x30, 0x2A, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x03, 0x21, 0x00, 0xC9, 0xDF,
        0xC5, 0xF9, 0x98, 0x74, 0x8D, 0xAC, 0x1F, 0xD1, 0x1A, 0x1E, 0xEB, 0x8B, 0x3D, 0x7C, 0xB7,
        0x3E, 0x2D, 0x94, 0xCC, 0x7B, 0x36, 0xD6, 0xC5, 0x3F, 0x5E, 0xD3, 0x6D, 0x62, 0x5B, 0x03,
        0xA3, 0x42, 0x30, 0x40, 0x30, 0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x01, 0x01, 0xFF, 0x04,
        0x05, 0x30, 0x03, 0x01, 0x01, 0xFF, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01,
        0xFF, 0x04, 0x04, 0x03, 0x02, 0x01, 0x06, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E, 0x04,
        0x16, 0x04, 0x14, 0xDE, 0x3C, 0xDD, 0x00, 0xB6, 0xC3, 0xE0, 0x57, 0x91, 0xA7, 0xBA, 0x51,
        0x58, 0xFA, 0xD7, 0xEC, 0x4B, 0x22, 0x85, 0x9C, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70,
        0x03, 0x41, 0x00, 0x30, 0x82, 0x52, 0xB8, 0x65, 0x95, 0x78, 0x8F, 0x16, 0xCC, 0x90, 0x9B,
        0x53, 0xAD, 0x3F, 0x06, 0xA0, 0xB8, 0xD3, 0xC3, 0xF1, 0x88, 0xBC, 0xAB, 0xC1, 0xE1, 0x7B,
        0xC3, 0x49, 0x45, 0xBD, 0x18, 0x87, 0x68, 0x69, 0x53, 0x74, 0x9A, 0xB1, 0xA1, 0xF3, 0x3E,
        0xBC, 0x1E, 0x29, 0xFA, 0x49, 0x6D, 0x5E, 0xCD, 0x19, 0x92, 0xB6, 0x4E, 0xE5, 0xEE, 0x68,
        0x9C, 0xB4, 0x5F, 0x9E, 0x0F, 0x5B, 0x04,
    ];

    // Synthetic Ed25519 Test Leaf signed by TEST_CA_DER
    const TEST_LEAF_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0x82, 0x30, 0x82, 0x01, 0x34, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02,
        0x10, 0x01, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A,
        0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74,
        0x6F, 0x72, 0x79, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D,
        0x32, 0x30, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F,
        0x32, 0x30, 0x39, 0x35, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A,
        0x30, 0x1B, 0x31, 0x19, 0x30, 0x17, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x10, 0x74, 0x65,
        0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D, 0x70, 0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30,
        0x2A, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x03, 0x21, 0x00, 0x64, 0x12, 0x69, 0x0A,
        0x76, 0x96, 0x67, 0x9F, 0x8D, 0x7E, 0x53, 0xCE, 0x59, 0xA0, 0x95, 0x62, 0x95, 0xED, 0xFE,
        0xBF, 0xBA, 0xD1, 0xB8, 0xCE, 0x98, 0x10, 0x3C, 0xE7, 0xFE, 0x3D, 0x15, 0x04, 0xA3, 0x81,
        0x96, 0x30, 0x81, 0x93, 0x30, 0x09, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x04, 0x02, 0x30, 0x00,
        0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x07,
        0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04, 0x0C, 0x30, 0x0A, 0x06, 0x08, 0x2B,
        0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x21, 0x06, 0x03, 0x55, 0x1D, 0x11, 0x04,
        0x1A, 0x30, 0x18, 0x82, 0x10, 0x74, 0x65, 0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D, 0x70,
        0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x87, 0x04, 0x7F, 0x00, 0x00, 0x01, 0x30, 0x1D, 0x06,
        0x03, 0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14, 0x13, 0xAF, 0xD3, 0x84, 0xCA, 0xC2, 0x1E,
        0xC9, 0x60, 0x11, 0xE3, 0x10, 0x7F, 0x67, 0x39, 0x27, 0xB5, 0xCF, 0x48, 0x10, 0x30, 0x1F,
        0x06, 0x03, 0x55, 0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14, 0xDE, 0x3C, 0xDD, 0x00,
        0xB6, 0xC3, 0xE0, 0x57, 0x91, 0xA7, 0xBA, 0x51, 0x58, 0xFA, 0xD7, 0xEC, 0x4B, 0x22, 0x85,
        0x9C, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x03, 0x41, 0x00, 0x6E, 0x85, 0x65, 0xC4,
        0x03, 0x91, 0xBC, 0x68, 0x8A, 0x98, 0xFD, 0xC1, 0xC0, 0x3F, 0x33, 0xA2, 0xEF, 0x34, 0x3F,
        0x39, 0xB7, 0x15, 0x6B, 0xFF, 0xD3, 0xEB, 0xC9, 0xB4, 0xE1, 0x7F, 0xD7, 0x3D, 0x21, 0xC1,
        0x27, 0x5C, 0xE9, 0xE2, 0xD5, 0x0C, 0xED, 0xAF, 0x45, 0x39, 0x22, 0x06, 0x8C, 0x32, 0x4C,
        0x68, 0xFD, 0xFB, 0xF5, 0x62, 0xA9, 0x6F, 0x73, 0x38, 0xBA, 0x01, 0x47, 0x14, 0x74, 0x03,
    ];

    fn push_compressed_uint(out: &mut Vec<u8>, v: u32) {
        if v < 0x80 {
            out.push(v as u8);
        } else if v < 0x4000 {
            out.push(((v >> 8) as u8) | 0x80);
            out.push((v & 0xFF) as u8);
        } else {
            out.push(((v >> 24) as u8) | 0xC0);
            out.push(((v >> 16) & 0xFF) as u8);
            out.push(((v >> 8) & 0xFF) as u8);
            out.push((v & 0xFF) as u8);
        }
    }

    fn push_ser_str(out: &mut Vec<u8>, s: &str) {
        push_compressed_uint(out, s.len() as u32);
        out.extend_from_slice(s.as_bytes());
    }

    fn align4(buf: &mut Vec<u8>) {
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
    }

    fn build_synthetic_pe(
        with_assembly: bool,
        decl_rows: &[(u16, u16, &[u8])],
        asm_refs: &[(&str, [u16; 4], &[u8])],
    ) -> Vec<u8> {
        let mut strings = vec![0u8];
        let mut add_str = |s: &str| -> u16 {
            let idx = strings.len() as u16;
            strings.extend_from_slice(s.as_bytes());
            strings.push(0);
            idx
        };

        let mut blobs = vec![0u8];
        let mut add_blob = |data: &[u8]| -> u16 {
            let idx = blobs.len() as u16;
            push_compressed_uint(&mut blobs, data.len() as u32);
            blobs.extend_from_slice(data);
            idx
        };

        let guids: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mod_name = add_str("Perm86Mod.dll");
        let td_mod_name = add_str("<Module>");
        let td_cls_name = add_str("PermTarget");
        let td_cls_ns = add_str("PermNs");
        let asm_name = if with_assembly {
            add_str("Perm86Probe")
        } else {
            0
        };

        let ar_rows: Vec<(u16, [u16; 4], u16)> = asm_refs
            .iter()
            .map(|&(name, ver, pkt)| (add_str(name), ver, add_blob(pkt)))
            .collect();
        let ds_rows: Vec<(u16, u16, u16)> = decl_rows
            .iter()
            .map(|&(act, parent, data)| (act, parent, add_blob(data)))
            .collect();

        let mut valid: u64 = (1u64 << 0x00) | (1u64 << 0x02);
        let mut counts = vec![1u32, 2u32];
        if !ds_rows.is_empty() {
            valid |= 1u64 << 0x0E;
            counts.push(ds_rows.len() as u32);
        }
        if with_assembly {
            valid |= 1u64 << 0x20;
            counts.push(1u32);
        }
        if !ar_rows.is_empty() {
            valid |= 1u64 << 0x23;
            counts.push(ar_rows.len() as u32);
        }
        let sorted: u64 = if !ds_rows.is_empty() {
            1u64 << 0x0E
        } else {
            0
        };

        let mut tilde = Vec::new();
        tilde.extend_from_slice(&0u32.to_le_bytes());
        tilde.extend_from_slice(&[2, 0, 0, 1]);
        tilde.extend_from_slice(&valid.to_le_bytes());
        tilde.extend_from_slice(&sorted.to_le_bytes());
        for c in counts {
            tilde.extend_from_slice(&c.to_le_bytes());
        }
        // Module (10 bytes)
        for v in [0u16, mod_name, 1, 0, 0] {
            tilde.extend_from_slice(&v.to_le_bytes());
        }
        // TypeDef 1 (<Module>) & 2 (PermNs.PermTarget) (14 bytes each)
        tilde.extend_from_slice(&0u32.to_le_bytes());
        for v in [td_mod_name, 0u16, 0, 1, 1] {
            tilde.extend_from_slice(&v.to_le_bytes());
        }
        tilde.extend_from_slice(&0x0010_0001u32.to_le_bytes());
        for v in [td_cls_name, td_cls_ns, 0, 1, 1] {
            tilde.extend_from_slice(&v.to_le_bytes());
        }
        // DeclSecurity (6 bytes each)
        for &(act, parent, bidx) in &ds_rows {
            tilde.extend_from_slice(&act.to_le_bytes());
            tilde.extend_from_slice(&parent.to_le_bytes());
            tilde.extend_from_slice(&bidx.to_le_bytes());
        }
        // Assembly (22 bytes)
        if with_assembly {
            tilde.extend_from_slice(&CALG_SHA1.to_le_bytes());
            for v in [2u16, 0, 0, 0] {
                tilde.extend_from_slice(&v.to_le_bytes());
            }
            tilde.extend_from_slice(&0u32.to_le_bytes());
            for v in [0u16, asm_name, 0] {
                tilde.extend_from_slice(&v.to_le_bytes());
            }
        }
        // AssemblyRef (20 bytes each)
        for &(nidx, ver, pkidx) in &ar_rows {
            for v in ver {
                tilde.extend_from_slice(&v.to_le_bytes());
            }
            tilde.extend_from_slice(&0u32.to_le_bytes());
            for v in [pkidx, nidx, 0, 0] {
                tilde.extend_from_slice(&v.to_le_bytes());
            }
        }

        align4(&mut tilde);
        align4(&mut strings);
        align4(&mut blobs);

        let ver_str = b"v2.0.50727\0\0";
        let streams: [(&[u8], &[u8]); 4] = [
            (b"#~\0\0", &tilde),
            (b"#Strings\0\0\0\0", &strings),
            (b"#GUID\0\0\0", &guids),
            (b"#Blob\0\0\0", &blobs),
        ];
        let hdr_len: u32 = 16
            + ver_str.len() as u32
            + 4
            + streams.iter().map(|(n, _)| 8 + n.len() as u32).sum::<u32>();
        let mut bsjb = Vec::new();
        bsjb.extend_from_slice(&0x424A_5342u32.to_le_bytes());
        bsjb.extend_from_slice(&1u16.to_le_bytes());
        bsjb.extend_from_slice(&1u16.to_le_bytes());
        bsjb.extend_from_slice(&0u32.to_le_bytes());
        bsjb.extend_from_slice(&(ver_str.len() as u32).to_le_bytes());
        bsjb.extend_from_slice(ver_str);
        bsjb.extend_from_slice(&0u16.to_le_bytes());
        bsjb.extend_from_slice(&(streams.len() as u16).to_le_bytes());
        let mut off = hdr_len;
        for (name, body) in streams {
            bsjb.extend_from_slice(&off.to_le_bytes());
            bsjb.extend_from_slice(&(body.len() as u32).to_le_bytes());
            bsjb.extend_from_slice(name);
            off += body.len() as u32;
        }
        for (_, body) in streams {
            bsjb.extend_from_slice(body);
        }

        let sec_raw = 0x80 + bsjb.len();
        let sec_raw_aligned = ((sec_raw + 0x1FF) / 0x200) * 0x200;
        let sec_virt_aligned = ((sec_raw_aligned + 0xFFF) / 0x1000) * 0x1000;
        let mut img = vec![0u8; 0x200 + sec_raw_aligned];
        img[0..2].copy_from_slice(b"MZ");
        img[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        img[0x80..0x84].copy_from_slice(b"PE\0\0");
        img[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        img[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        img[0x94..0x96].copy_from_slice(&0x00F0u16.to_le_bytes());
        img[0x96..0x98].copy_from_slice(&0x2022u16.to_le_bytes());
        let opt = 0x98;
        img[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes());
        img[opt + 24..opt + 32].copy_from_slice(&0x1_8000_0000u64.to_le_bytes());
        img[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        img[opt + 36..opt + 40].copy_from_slice(&0x0200u32.to_le_bytes());
        img[opt + 56..opt + 60].copy_from_slice(&((0x1000 + sec_virt_aligned) as u32).to_le_bytes());
        img[opt + 60..opt + 64].copy_from_slice(&0x0200u32.to_le_bytes());
        img[opt + 68..opt + 70].copy_from_slice(&3u16.to_le_bytes());
        img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        img[opt + 224..opt + 228].copy_from_slice(&0x1000u32.to_le_bytes());
        img[opt + 228..opt + 232].copy_from_slice(&72u32.to_le_bytes());
        let sh = 0x188;
        img[sh..sh + 6].copy_from_slice(b".meta\0");
        img[sh + 8..sh + 12].copy_from_slice(&(sec_raw as u32).to_le_bytes());
        img[sh + 12..sh + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        img[sh + 16..sh + 20].copy_from_slice(&(sec_raw_aligned as u32).to_le_bytes());
        img[sh + 20..sh + 24].copy_from_slice(&0x0200u32.to_le_bytes());
        img[sh + 36..sh + 40].copy_from_slice(&0x4000_0040u32.to_le_bytes());
        // COR20 header at 0x200
        img[0x200..0x204].copy_from_slice(&72u32.to_le_bytes());
        img[0x204..0x206].copy_from_slice(&2u16.to_le_bytes());
        img[0x206..0x208].copy_from_slice(&5u16.to_le_bytes());
        img[0x208..0x20C].copy_from_slice(&0x1080u32.to_le_bytes());
        img[0x20C..0x210].copy_from_slice(&(bsjb.len() as u32).to_le_bytes());
        img[0x210..0x214].copy_from_slice(&1u32.to_le_bytes());
        img[0x280..0x280 + bsjb.len()].copy_from_slice(&bsjb);
        img
    }

    unsafe fn write_temp_guest_file(tag: &str, bytes: &[u8]) -> Vec<u16> {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let name = format!("C:\\perm86_{tag}_{pid}_{id}.dll");
        let w = to_wide_z(&name);
        let h: HANDLE = CreateFileW(
            w.as_ptr(),
            0x4000_0000, // GENERIC_WRITE
            0,
            null_mut(),
            2, // CREATE_ALWAYS
            0x80,
            null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE, "CreateFileW failed for {name}");
        let mut written = 0u32;
        let ok = WriteFile(
            h,
            bytes.as_ptr().cast(),
            bytes.len() as u32,
            &mut written,
            null_mut(),
        );
        CloseHandle(h);
        assert!(ok != FALSE && written as usize == bytes.len());
        w
    }

    fn decode_utf16le_bytes(bytes: &[u8]) -> String {
        assert_eq!(bytes.len() % 2, 0);
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn axl_issuer_public_key_hash_self_signed_chain_and_negative() {
        unsafe {
            let expected = "de3cdd00b6c3e05791a7ba5158fad7ec4b22859c";

            // 1. Self-signed CA certificate -> hashes CA's own public key
            let ca = CertCreateCertificateContext(1, TEST_CA_DER.as_ptr(), TEST_CA_DER.len() as u32);
            assert!(!ca.is_null());
            let mut hash_w: LPWSTR = null_mut();
            assert_eq!(_AxlGetIssuerPublicKeyHash(ca, &mut hash_w), S_OK);
            assert!(!hash_w.is_null());
            assert_eq!(read_wide_z(hash_w, 64), expected);
            assert_ne!(HeapFree(GetProcessHeap(), 0, hash_w.cast()), FALSE);
            CertFreeCertificateContext(ca);

            // 2. CA-issued leaf in memory store alongside CA -> resolves issuer CA and hashes CA key
            let store = CertOpenStore(2usize as *const u8, 0, 0, 0, null());
            assert!(!store.is_null());
            assert_ne!(
                CertAddEncodedCertificateToStore(
                    store,
                    1,
                    TEST_CA_DER.as_ptr(),
                    TEST_CA_DER.len() as u32,
                    4,
                    null_mut(),
                ),
                FALSE
            );
            let mut leaf_in_store: *mut c_void = null_mut();
            assert_ne!(
                CertAddEncodedCertificateToStore(
                    store,
                    1,
                    TEST_LEAF_DER.as_ptr(),
                    TEST_LEAF_DER.len() as u32,
                    4,
                    &mut leaf_in_store,
                ),
                FALSE
            );
            assert!(!leaf_in_store.is_null());
            let mut leaf_hash_w: LPWSTR = null_mut();
            assert_eq!(
                _AxlGetIssuerPublicKeyHash(leaf_in_store, &mut leaf_hash_w),
                S_OK
            );
            assert!(!leaf_hash_w.is_null());
            assert_eq!(read_wide_z(leaf_hash_w, 64), expected);
            assert_ne!(HeapFree(GetProcessHeap(), 0, leaf_hash_w.cast()), FALSE);
            CertFreeCertificateContext(leaf_in_store);
            CertCloseStore(store, 0);

            // 3. Orphan non-self-signed leaf without issuer -> CERT_E_CHAINING
            let orphan =
                CertCreateCertificateContext(1, TEST_LEAF_DER.as_ptr(), TEST_LEAF_DER.len() as u32);
            assert!(!orphan.is_null());
            let mut orphan_hash: LPWSTR = 0x1234usize as LPWSTR;
            assert_eq!(
                _AxlGetIssuerPublicKeyHash(orphan, &mut orphan_hash),
                CERT_E_CHAINING
            );
            assert!(orphan_hash.is_null());
            CertFreeCertificateContext(orphan);

            // 4. Invalid / null parameters
            assert_eq!(_AxlGetIssuerPublicKeyHash(null(), &mut orphan_hash), E_INVALIDARG);
            assert_eq!(_AxlGetIssuerPublicKeyHash(null(), null_mut()), E_INVALIDARG);
        }
    }

    #[test]
    fn get_permission_requests_extracts_declsecurity_and_rejects_bad_inputs() {
        let _mount = crate::path::tests::temp_mount(r"C:\");
        unsafe {
            let min_blob = encode_utf16le("<PermissionSet class=\"Min\"/>");
            let opt_blob = encode_utf16le("<PermissionSet class=\"Opt\"/>");
            let ref_blob = encode_utf16le("<PermissionSet class=\"Ref\"/>");
            let td_blob = encode_utf16le("<PermissionSet class=\"IgnoredTd\"/>");

            // HasDeclSecurity coded index: Assembly RID 1 => (1 << 2) | 2 = 6; TypeDef RID 2 => (2 << 2) | 0 = 8
            let pe_full = build_synthetic_pe(
                true,
                &[
                    (DCL_REQUEST_MINIMUM as u16, 6, &min_blob),
                    (DCL_REQUEST_OPTIONAL as u16, 6, &opt_blob),
                    (DCL_REQUEST_REFUSE as u16, 6, &ref_blob),
                    (DCL_DEMAND as u16, 8, &td_blob),
                ],
                &[],
            );
            let pe_empty = build_synthetic_pe(true, &[], &[]);
            let pe_no_asm = build_synthetic_pe(false, &[], &[]);

            let full_path = write_temp_guest_file("full", &pe_full);
            let empty_path = write_temp_guest_file("empty", &pe_empty);
            let no_asm_path = write_temp_guest_file("noasm", &pe_no_asm);

            let (mut pb_min, mut cb_min) = (null_mut(), 0u32);
            let (mut pb_opt, mut cb_opt) = (null_mut(), 0u32);
            let (mut pb_ref, mut cb_ref) = (null_mut(), 0u32);

            assert_eq!(
                GetPermissionRequests(
                    full_path.as_ptr(),
                    &mut pb_min,
                    &mut cb_min,
                    &mut pb_opt,
                    &mut cb_opt,
                    &mut pb_ref,
                    &mut cb_ref,
                ),
                S_OK
            );
            assert!(!pb_min.is_null() && cb_min as usize == min_blob.len());
            assert!(!pb_opt.is_null() && cb_opt as usize == opt_blob.len());
            assert!(!pb_ref.is_null() && cb_ref as usize == ref_blob.len());
            assert_eq!(std::slice::from_raw_parts(pb_min, cb_min as usize), &min_blob);
            assert_eq!(std::slice::from_raw_parts(pb_opt, cb_opt as usize), &opt_blob);
            assert_eq!(std::slice::from_raw_parts(pb_ref, cb_ref as usize), &ref_blob);
            free_process_heap_ptr(pb_min);
            free_process_heap_ptr(pb_opt);
            free_process_heap_ptr(pb_ref);

            // Assembly with no DeclSecurity requests -> S_OK, all NULL/0
            assert_eq!(
                GetPermissionRequests(
                    empty_path.as_ptr(),
                    &mut pb_min,
                    &mut cb_min,
                    &mut pb_opt,
                    &mut cb_opt,
                    &mut pb_ref,
                    &mut cb_ref,
                ),
                S_OK
            );
            assert!(pb_min.is_null() && cb_min == 0);
            assert!(pb_opt.is_null() && cb_opt == 0);
            assert!(pb_ref.is_null() && cb_ref == 0);

            // Module without Assembly table -> CLDB_E_RECORD_NOTFOUND
            assert_eq!(
                GetPermissionRequests(
                    no_asm_path.as_ptr(),
                    &mut pb_min,
                    &mut cb_min,
                    &mut pb_opt,
                    &mut cb_opt,
                    &mut pb_ref,
                    &mut cb_ref,
                ),
                CLDB_E_RECORD_NOTFOUND
            );

            // Null/empty path and null out pointer -> failure
            assert_eq!(
                GetPermissionRequests(
                    null(),
                    &mut pb_min,
                    &mut cb_min,
                    &mut pb_opt,
                    &mut cb_opt,
                    &mut pb_ref,
                    &mut cb_ref,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                GetPermissionRequests(
                    full_path.as_ptr(),
                    null_mut(),
                    &mut cb_min,
                    &mut pb_opt,
                    &mut cb_opt,
                    &mut pb_ref,
                    &mut cb_ref,
                ),
                E_POINTER
            );

            DeleteFileW(full_path.as_ptr());
            DeleteFileW(empty_path.as_ptr());
            DeleteFileW(no_asm_path.as_ptr());
        }
    }

    #[test]
    fn translate_security_attributes_cas_noncas_asmref_and_errors() {
        unsafe {
            // 1. Mixed CAS (SecurityPermissionAttribute: UnmanagedCode=true, Execution=true)
            //    + Non-CAS (PrincipalPermissionAttribute: Name="Alice", Role="Admin")
            let mut sec_blob = Vec::new();
            sec_blob.push(SERIALIZATION_TYPE_PROPERTY);
            sec_blob.push(ELEMENT_TYPE_BOOLEAN);
            push_ser_str(&mut sec_blob, "UnmanagedCode");
            sec_blob.push(1);
            sec_blob.push(SERIALIZATION_TYPE_PROPERTY);
            sec_blob.push(ELEMENT_TYPE_BOOLEAN);
            push_ser_str(&mut sec_blob, "Execution");
            sec_blob.push(1);

            let mut prin_blob = Vec::new();
            prin_blob.push(SERIALIZATION_TYPE_PROPERTY);
            prin_blob.push(ELEMENT_TYPE_STRING);
            push_ser_str(&mut prin_blob, "Name");
            push_ser_str(&mut prin_blob, "Alice");
            prin_blob.push(SERIALIZATION_TYPE_PROPERTY);
            prin_blob.push(ELEMENT_TYPE_STRING);
            push_ser_str(&mut prin_blob, "Role");
            push_ser_str(&mut prin_blob, "Admin");

            let sec_name = b"System.Security.Permissions.SecurityPermissionAttribute\0";
            let prin_name = b"System.Security.Permissions.PrincipalPermissionAttribute\0";
            let attrs = [
                CorSecAttribute {
                    dw_error_index: 10,
                    _pad0: 0,
                    p_name: sec_name.as_ptr(),
                    p_scope: null(),
                    tk_assembly_ref: 0,
                    _pad1: 0,
                    pb_values: sec_blob.as_ptr(),
                    cb_values: sec_blob.len() as u32,
                    w_values: 2,
                    _pad2: 0,
                },
                CorSecAttribute {
                    dw_error_index: 20,
                    _pad0: 0,
                    p_name: prin_name.as_ptr(),
                    p_scope: null(),
                    tk_assembly_ref: 0,
                    _pad1: 0,
                    pb_values: prin_blob.as_ptr(),
                    cb_values: prin_blob.len() as u32,
                    w_values: 2,
                    _pad2: 0,
                },
            ];
            let pset = CorSecAttrSet {
                tk_obj: 0x0600_0001,
                dw_action: DCL_DEMAND,
                dw_attr_count: 2,
                _pad0: 0,
                p_attrs: attrs.as_ptr(),
                p_import: null_mut(),
                p_asm_import: null_mut(),
                p_app_domain: null_mut(),
            };
            let (mut pb_out, mut cb_out) = (null_mut(), 0u32);
            let (mut pb_nc, mut cb_nc) = (null_mut(), 0u32);
            let mut err_idx = 0xDEAD_BEEFu32;
            assert_eq!(
                TranslateSecurityAttributes(
                    &pset,
                    &mut pb_out,
                    &mut cb_out,
                    &mut pb_nc,
                    &mut cb_nc,
                    &mut err_idx,
                ),
                S_OK
            );
            assert_eq!(err_idx, 0xDEAD_BEEF);
            assert!(!pb_out.is_null() && cb_out > 0);
            assert!(!pb_nc.is_null() && cb_nc > 0);
            let cas_xml = decode_utf16le_bytes(std::slice::from_raw_parts(pb_out, cb_out as usize));
            let nc_xml = decode_utf16le_bytes(std::slice::from_raw_parts(pb_nc, cb_nc as usize));
            assert!(cas_xml.contains("System.Security.Permissions.SecurityPermission"));
            assert!(cas_xml.contains("Flags=\"UnmanagedCode, Execution\""));
            assert!(nc_xml.contains("System.Security.Permissions.PrincipalPermission"));
            assert!(nc_xml.contains("ID=\"Alice\""));
            assert!(nc_xml.contains("Role=\"Admin\""));
            free_process_heap_ptr(pb_out);
            free_process_heap_ptr(pb_nc);

            // Assembly metadata alone cannot run a custom permission constructor.
            let pe_with_ref = build_synthetic_pe(
                true,
                &[],
                &[(
                    "CustomSecAsm",
                    [1, 2, 3, 4],
                    &[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88],
                )],
            );
            let mut asm_imp: *mut c_void = null_mut();
            assert_eq!(
                open_scope_from_bytes(
                    &pe_with_ref,
                    "<mem>".to_string(),
                    &IID_IMetaDataAssemblyImport,
                    &mut asm_imp,
                ),
                S_OK
            );
            let mut custom_blob = Vec::new();
            custom_blob.push(SERIALIZATION_TYPE_PROPERTY);
            custom_blob.push(ELEMENT_TYPE_STRING);
            push_ser_str(&mut custom_blob, "Scope");
            push_ser_str(&mut custom_blob, "Vault<1>");
            let custom_name = b"CustomSec.VaultPermissionAttribute\0";
            let custom_attr = CorSecAttribute {
                dw_error_index: 3,
                _pad0: 0,
                p_name: custom_name.as_ptr(),
                p_scope: null(),
                tk_assembly_ref: 0x2300_0001,
                _pad1: 0,
                pb_values: custom_blob.as_ptr(),
                cb_values: custom_blob.len() as u32,
                w_values: 1,
                _pad2: 0,
            };
            let custom_pset = CorSecAttrSet {
                tk_obj: 0x2000_0001,
                dw_action: DCL_REQUEST_MINIMUM,
                dw_attr_count: 1,
                _pad0: 0,
                p_attrs: &custom_attr,
                p_import: null_mut(),
                p_asm_import: asm_imp,
                p_app_domain: null_mut(),
            };
            assert_eq!(
                TranslateSecurityAttributes(
                    &custom_pset,
                    &mut pb_out,
                    &mut cb_out,
                    &mut pb_nc,
                    &mut cb_nc,
                    null_mut(),
                ),
                CORSECATTR_E_BAD_NAME
            );
            assert!(pb_out.is_null() && cb_out == 0 && pb_nc.is_null() && cb_nc == 0);

            // 3. Negative paths & error index reporting
            let bad_attr = CorSecAttribute {
                dw_error_index: 77,
                _pad0: 0,
                p_name: b"System.Security.Permissions.SecurityAttribute\0".as_ptr(),
                p_scope: null(),
                tk_assembly_ref: 0,
                _pad1: 0,
                pb_values: null(),
                cb_values: 0,
                w_values: 0,
                _pad2: 0,
            };
            let bad_pset = CorSecAttrSet {
                tk_obj: 0x0600_0001,
                dw_action: DCL_DEMAND,
                dw_attr_count: 1,
                _pad0: 0,
                p_attrs: &bad_attr,
                p_import: null_mut(),
                p_asm_import: null_mut(),
                p_app_domain: null_mut(),
            };
            let mut fail_idx = 0u32;
            assert_eq!(
                TranslateSecurityAttributes(
                    &bad_pset,
                    &mut pb_out,
                    &mut cb_out,
                    &mut pb_nc,
                    &mut cb_nc,
                    &mut fail_idx,
                ),
                CORSECATTR_E_ABSTRACT
            );
            assert_eq!(fail_idx, 77);

            // Truncated pbValues -> CORSECATTR_E_TRUNCATED
            let trunc = [SERIALIZATION_TYPE_PROPERTY, ELEMENT_TYPE_STRING];
            let trunc_attr = CorSecAttribute {
                dw_error_index: 91,
                _pad0: 0,
                p_name: sec_name.as_ptr(),
                p_scope: null(),
                tk_assembly_ref: 0,
                _pad1: 0,
                pb_values: trunc.as_ptr(),
                cb_values: trunc.len() as u32,
                w_values: 1,
                _pad2: 0,
            };
            let trunc_pset = CorSecAttrSet {
                tk_obj: 0,
                dw_action: DCL_DEMAND,
                dw_attr_count: 1,
                _pad0: 0,
                p_attrs: &trunc_attr,
                p_import: null_mut(),
                p_asm_import: null_mut(),
                p_app_domain: null_mut(),
            };
            assert_eq!(
                TranslateSecurityAttributes(
                    &trunc_pset,
                    &mut pb_out,
                    &mut cb_out,
                    &mut pb_nc,
                    &mut cb_nc,
                    &mut fail_idx,
                ),
                CORSECATTR_E_TRUNCATED
            );
            assert_eq!(fail_idx, 91);

            // Bad action on Assembly token -> CORSECATTR_E_BAD_ACTION_ASM
            let bad_asm_act = CorSecAttrSet {
                tk_obj: 0x2000_0001,
                dw_action: DCL_DEMAND,
                dw_attr_count: 0,
                _pad0: 0,
                p_attrs: null(),
                p_import: null_mut(),
                p_asm_import: null_mut(),
                p_app_domain: null_mut(),
            };
            assert_eq!(
                TranslateSecurityAttributes(
                    &bad_asm_act,
                    &mut pb_out,
                    &mut cb_out,
                    &mut pb_nc,
                    &mut cb_nc,
                    null_mut(),
                ),
                CORSECATTR_E_BAD_ACTION_ASM
            );

            // Missing AssemblyRef token -> CLDB_E_RECORD_NOTFOUND
            let bad_ar_attr = CorSecAttribute {
                dw_error_index: 55,
                _pad0: 0,
                p_name: custom_name.as_ptr(),
                p_scope: null(),
                tk_assembly_ref: 0x2300_0099,
                _pad1: 0,
                pb_values: null(),
                cb_values: 0,
                w_values: 0,
                _pad2: 0,
            };
            let bad_ar_pset = CorSecAttrSet {
                tk_obj: 0,
                dw_action: DCL_DEMAND,
                dw_attr_count: 1,
                _pad0: 0,
                p_attrs: &bad_ar_attr,
                p_import: null_mut(),
                p_asm_import: asm_imp,
                p_app_domain: null_mut(),
            };
            assert_eq!(
                TranslateSecurityAttributes(
                    &bad_ar_pset,
                    &mut pb_out,
                    &mut cb_out,
                    &mut pb_nc,
                    &mut cb_nc,
                    &mut fail_idx,
                ),
                CLDB_E_RECORD_NOTFOUND
            );
            assert_eq!(fail_idx, 55);

            com_call_release(asm_imp);
        }
    }
}
