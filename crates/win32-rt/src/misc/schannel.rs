// Ported from Wine 11.23 dlls/schannel/ (LGPL-2.1-or-later)

//! `schannel.dll`: Windows Schannel TLS/SSL Security Support Provider.
//!
//! Forwards core SSPI entry points, including `EnumerateSecurityPackagesA/W`,
//! directly to `crate::misc::secur32`. Implements `SpLsaModeInitialize`,
//! `SpUserModeInitialize`, `SslEmptyCacheA/W`, `SslCrackCertificate`,
//! `SslFreeCertificate`, `SslGenerateRandomBits`, and `SslGetMaximumKeySize`.

use crate::misc::{crypt32, cryptbase, secur32};
use crate::types::{err, BOOL, FALSE, LPCSTR, LPCWSTR, NTSTATUS, TRUE};
use std::ffi::c_void;
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;

const SEC_E_UNSUPPORTED_FUNCTION: i32 = 0x8009_0302u32 as i32;

const SECPKG_INTERFACE_VERSION: u32 = 0x0001_0000;
const SECPKG_INTERFACE_VERSION_8: u32 = 0x0080_0000;

const SECPKG_FLAG_INTEGRITY: u32 = 0x0000_0001;
const SECPKG_FLAG_PRIVACY: u32 = 0x0000_0002;
const SECPKG_FLAG_CONNECTION: u32 = 0x0000_0010;
const SECPKG_FLAG_MULTI_REQUIRED: u32 = 0x0000_0020;
const SECPKG_FLAG_EXTENDED_ERROR: u32 = 0x0000_0080;
const SECPKG_FLAG_IMPERSONATION: u32 = 0x0000_0100;
const SECPKG_FLAG_ACCEPT_WIN32_NAME: u32 = 0x0000_0200;
const SECPKG_FLAG_STREAM: u32 = 0x0000_0400;
// Wine 12.0-rc2 include/sspi.h assigns 0x2000 to SECPKG_FLAG_LOGON.
const SECPKG_FLAG_MUTUAL_AUTH: u32 = 0x0001_0000;

const SCHANNEL_CAPS: u32 = SECPKG_FLAG_MUTUAL_AUTH
    | SECPKG_FLAG_INTEGRITY
    | SECPKG_FLAG_PRIVACY
    | SECPKG_FLAG_CONNECTION
    | SECPKG_FLAG_MULTI_REQUIRED
    | SECPKG_FLAG_EXTENDED_ERROR
    | SECPKG_FLAG_IMPERSONATION
    | SECPKG_FLAG_ACCEPT_WIN32_NAME
    | SECPKG_FLAG_STREAM;

const UNISP_RPC_ID: u16 = 14;
const SCHANNEL_MAX_TOKEN: u32 = 0x4000;
const X509_ASN_ENCODING: u32 = 0x0000_0001;

// Provider names and metadata from Wine 12.0-rc2 dlls/secur32/schannel.c
// and include/sspi.h. Copyright (C) 2004-2005 Juan Lang and 2008 Henri
// Verbeet (LGPL-2.1-or-later). Use this runtime's mutual-auth capability.
pub(super) const UNISP_NAME_A: &str = "Microsoft Unified Security Protocol Provider";
const SCHANNEL_NAME_A: &str = "Schannel";
const SCHANNEL_COMMENT_A: &str = "Schannel Security Package";
pub(super) const SCHANNEL_PACKAGES: [(&str, &str); 2] = [
    (UNISP_NAME_A, UNISP_NAME_A),
    (SCHANNEL_NAME_A, SCHANNEL_COMMENT_A),
];

/// Win64 `SecPkgInfoA` / `SecPkgInfoW` (32 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct SecPkgInfo {
    f_capabilities: u32,
    w_version: u16,
    w_rpcid: u16,
    cb_max_token: u32,
    _pad: u32,
    name: usize,
    comment: usize,
}
const _: () = assert!(std::mem::size_of::<SecPkgInfo>() == 32);
const _: () = assert!(std::mem::offset_of!(SecPkgInfo, name) == 16);

impl SecPkgInfo {
    // Provider callbacks use static strings, whereas the SSPI enumeration
    // and query functions supply strings inside a FreeContextBuffer block.
    pub(super) fn schannel(name: usize, comment: usize) -> Self {
        Self {
            f_capabilities: SCHANNEL_CAPS,
            w_version: 1,
            w_rpcid: UNISP_RPC_ID,
            cb_max_token: SCHANNEL_MAX_TOKEN,
            _pad: 0,
            name,
            comment,
        }
    }
}

/// Win64 `SECPKG_FUNCTION_TABLE` (38 function pointers = 304 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct SecPkgFunctionTable {
    slots: [usize; 38],
}
const _: () = assert!(std::mem::size_of::<SecPkgFunctionTable>() == 38 * 8);

/// Win64 `SECPKG_USER_FUNCTION_TABLE` (14 function pointers = 112 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct SecPkgUserFunctionTable {
    slots: [usize; 14],
}
const _: () = assert!(std::mem::size_of::<SecPkgUserFunctionTable>() == 14 * 8);

/// Win64 `X509Certificate` (returned by `SslCrackCertificate`).
#[repr(C)]
struct X509Certificate {
    version: u32,
    serial_number: [u32; 4],
    signature_algorithm: u32,
    valid_from: i64,
    valid_until: i64,
    psz_issuer: *mut u8,
    psz_subject: *mut u8,
    p_public_key: *mut c_void,
    cert_context: *mut c_void,
}

fn static_wide_z(s: &str) -> usize {
    let v: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    Box::leak(v.into_boxed_slice()).as_ptr() as usize
}

unsafe extern "win64" fn sp_get_info_unified(pkg: *mut SecPkgInfo) -> NTSTATUS {
    if pkg.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static NAME: OnceLock<usize> = OnceLock::new();
    let name = *NAME.get_or_init(|| static_wide_z(UNISP_NAME_A));
    pkg.write_unaligned(SecPkgInfo::schannel(name, name));
    STATUS_SUCCESS
}

unsafe extern "win64" fn sp_get_info_schannel(pkg: *mut SecPkgInfo) -> NTSTATUS {
    if pkg.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static NAME: OnceLock<usize> = OnceLock::new();
    static COMMENT: OnceLock<usize> = OnceLock::new();
    let name = *NAME.get_or_init(|| static_wide_z(SCHANNEL_NAME_A));
    let comment = *COMMENT.get_or_init(|| static_wide_z(SCHANNEL_COMMENT_A));
    pkg.write_unaligned(SecPkgInfo::schannel(name, comment));
    STATUS_SUCCESS
}

// ============================================================================
// SSPI Forwarders to crate::misc::secur32
// ============================================================================

pub unsafe extern "win64" fn AcquireCredentialsHandleA(
    psz_principal: LPCSTR,
    psz_package: LPCSTR,
    f_credential_use: u32,
    pv_logon_id: *mut c_void,
    p_auth_data: *mut c_void,
    p_get_key_fn: *mut c_void,
    pv_get_key_argument: *mut c_void,
    ph_credential: *mut c_void,
    pts_expiry: *mut i64,
) -> i32 {
    secur32::AcquireCredentialsHandleA(
        psz_principal,
        psz_package,
        f_credential_use,
        pv_logon_id,
        p_auth_data,
        p_get_key_fn,
        pv_get_key_argument,
        ph_credential,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn AcquireCredentialsHandleW(
    psz_principal: LPCWSTR,
    psz_package: LPCWSTR,
    f_credential_use: u32,
    pv_logon_id: *mut c_void,
    p_auth_data: *mut c_void,
    p_get_key_fn: *mut c_void,
    pv_get_key_argument: *mut c_void,
    ph_credential: *mut c_void,
    pts_expiry: *mut i64,
) -> i32 {
    secur32::AcquireCredentialsHandleW(
        psz_principal,
        psz_package,
        f_credential_use,
        pv_logon_id,
        p_auth_data,
        p_get_key_fn,
        pv_get_key_argument,
        ph_credential,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn FreeCredentialsHandle(ph_credential: *mut c_void) -> i32 {
    secur32::FreeCredentialsHandle(ph_credential)
}

pub unsafe extern "win64" fn InitializeSecurityContextA(
    ph_credential: *mut c_void,
    ph_context: *mut c_void,
    psz_target_name: LPCSTR,
    f_context_req: u32,
    reserved1: u32,
    target_data_rep: u32,
    p_input: *mut c_void,
    reserved2: u32,
    ph_new_context: *mut c_void,
    p_output: *mut c_void,
    pf_context_attr: *mut u32,
    pts_expiry: *mut i64,
) -> i32 {
    secur32::InitializeSecurityContextA(
        ph_credential,
        ph_context,
        psz_target_name,
        f_context_req,
        reserved1,
        target_data_rep,
        p_input,
        reserved2,
        ph_new_context,
        p_output,
        pf_context_attr,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn InitializeSecurityContextW(
    ph_credential: *mut c_void,
    ph_context: *mut c_void,
    psz_target_name: LPCWSTR,
    f_context_req: u32,
    reserved1: u32,
    target_data_rep: u32,
    p_input: *mut c_void,
    reserved2: u32,
    ph_new_context: *mut c_void,
    p_output: *mut c_void,
    pf_context_attr: *mut u32,
    pts_expiry: *mut i64,
) -> i32 {
    secur32::InitializeSecurityContextW(
        ph_credential,
        ph_context,
        psz_target_name,
        f_context_req,
        reserved1,
        target_data_rep,
        p_input,
        reserved2,
        ph_new_context,
        p_output,
        pf_context_attr,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn AcceptSecurityContext(
    ph_credential: *mut c_void,
    ph_context: *mut c_void,
    p_input: *mut c_void,
    f_context_req: u32,
    target_data_rep: u32,
    ph_new_context: *mut c_void,
    p_output: *mut c_void,
    pf_context_attr: *mut u32,
    pts_expiry: *mut i64,
) -> i32 {
    secur32::AcceptSecurityContext(
        ph_credential,
        ph_context,
        p_input,
        f_context_req,
        target_data_rep,
        ph_new_context,
        p_output,
        pf_context_attr,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn CompleteAuthToken(
    ph_context: *mut c_void,
    p_token: *mut c_void,
) -> i32 {
    secur32::CompleteAuthToken(ph_context, p_token)
}

pub unsafe extern "win64" fn DeleteSecurityContext(ph_context: *mut c_void) -> i32 {
    secur32::DeleteSecurityContext(ph_context)
}

pub unsafe extern "win64" fn ApplyControlToken(
    ph_context: *mut c_void,
    p_input: *mut c_void,
) -> i32 {
    secur32::ApplyControlToken(ph_context, p_input)
}

pub unsafe extern "win64" fn FreeContextBuffer(pv_context_buffer: *mut c_void) -> i32 {
    secur32::FreeContextBuffer(pv_context_buffer)
}

pub unsafe extern "win64" fn QueryContextAttributesA(
    ph_context: *mut c_void,
    ul_attribute: u32,
    p_buffer: *mut c_void,
) -> i32 {
    secur32::QueryContextAttributesA(ph_context, ul_attribute, p_buffer)
}

pub unsafe extern "win64" fn QueryContextAttributesW(
    ph_context: *mut c_void,
    ul_attribute: u32,
    p_buffer: *mut c_void,
) -> i32 {
    secur32::QueryContextAttributesW(ph_context, ul_attribute, p_buffer)
}

pub unsafe extern "win64" fn QuerySecurityPackageInfoA(
    psz_package_name: LPCSTR,
    pp_package_info: *mut *mut c_void,
) -> i32 {
    secur32::QuerySecurityPackageInfoA(psz_package_name, pp_package_info)
}

pub unsafe extern "win64" fn QuerySecurityPackageInfoW(
    psz_package_name: LPCWSTR,
    pp_package_info: *mut *mut c_void,
) -> i32 {
    secur32::QuerySecurityPackageInfoW(psz_package_name, pp_package_info)
}

pub unsafe extern "win64" fn InitSecurityInterfaceA() -> *mut c_void {
    secur32::InitSecurityInterfaceA()
}

pub unsafe extern "win64" fn InitSecurityInterfaceW() -> *mut c_void {
    secur32::InitSecurityInterfaceW()
}

pub unsafe extern "win64" fn SealMessage(
    ph_context: *mut c_void,
    f_qop: u32,
    p_message: *mut c_void,
    message_seq_no: u32,
) -> i32 {
    secur32::EncryptMessage(ph_context, f_qop, p_message, message_seq_no)
}

pub unsafe extern "win64" fn UnsealMessage(
    ph_context: *mut c_void,
    p_message: *mut c_void,
    message_seq_no: u32,
    pf_qop: *mut u32,
) -> i32 {
    secur32::DecryptMessage(ph_context, p_message, message_seq_no, pf_qop)
}

// The two exports in Wine 12.0-rc2 dlls/schannel/schannel.spec forward
// to secur32, as do the corresponding QuerySecurityPackageInfo functions.
pub unsafe extern "win64" fn EnumerateSecurityPackagesA(
    pc_packages: *mut u32,
    pp_package_info: *mut *mut c_void,
) -> i32 {
    secur32::EnumerateSecurityPackagesA(pc_packages, pp_package_info)
}

pub unsafe extern "win64" fn EnumerateSecurityPackagesW(
    pc_packages: *mut u32,
    pp_package_info: *mut *mut c_void,
) -> i32 {
    secur32::EnumerateSecurityPackagesW(pc_packages, pp_package_info)
}

pub unsafe extern "win64" fn ImpersonateSecurityContext(_ph_context: *mut c_void) -> i32 {
    SEC_E_UNSUPPORTED_FUNCTION
}

pub unsafe extern "win64" fn RevertSecurityContext(_ph_context: *mut c_void) -> i32 {
    SEC_E_UNSUPPORTED_FUNCTION
}

pub unsafe extern "win64" fn MakeSignature(
    _ph_context: *mut c_void,
    _f_qop: u32,
    _p_message: *mut c_void,
    _message_seq_no: u32,
) -> i32 {
    SEC_E_UNSUPPORTED_FUNCTION
}

pub unsafe extern "win64" fn VerifySignature(
    _ph_context: *mut c_void,
    _p_message: *mut c_void,
    _message_seq_no: u32,
    _pf_qop: *mut u32,
) -> i32 {
    SEC_E_UNSUPPORTED_FUNCTION
}

// ============================================================================
// LSA / User-mode Provider Tables & Schannel SSL Helpers
// ============================================================================

pub unsafe extern "win64" fn SpLsaModeInitialize(
    _lsa_version: u32,
    package_version: *mut u32,
    pp_tables: *mut *mut c_void,
    pc_tables: *mut u32,
) -> NTSTATUS {
    if package_version.is_null() || pp_tables.is_null() || pc_tables.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    static TABLES: OnceLock<usize> = OnceLock::new();
    let tbl_ptr = *TABLES.get_or_init(|| {
        let f_unified = sp_get_info_unified as *const () as usize;
        let f_schannel = sp_get_info_schannel as *const () as usize;
        crate::register_native_va(f_unified as u64, f_unified);
        crate::register_native_va(f_schannel as u64, f_schannel);

        let mut t0 = SecPkgFunctionTable { slots: [0; 38] };
        let mut t1 = SecPkgFunctionTable { slots: [0; 38] };
        t0.slots[10] = f_unified; // GetInfo
        t1.slots[10] = f_schannel; // GetInfo
        Box::into_raw(Box::new([t0, t1])) as usize
    });
    std::ptr::write_unaligned(package_version, SECPKG_INTERFACE_VERSION_8);
    std::ptr::write_unaligned(pc_tables, 2);
    std::ptr::write_unaligned(pp_tables, tbl_ptr as *mut c_void);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SpUserModeInitialize(
    lsa_version: u32,
    package_version: *mut u32,
    pp_tables: *mut *mut c_void,
    pc_tables: *mut u32,
) -> NTSTATUS {
    if lsa_version != SECPKG_INTERFACE_VERSION
        || package_version.is_null()
        || pp_tables.is_null()
        || pc_tables.is_null()
    {
        return STATUS_INVALID_PARAMETER;
    }
    static USER_TABLES: OnceLock<usize> = OnceLock::new();
    let tbl_ptr = *USER_TABLES.get_or_init(|| {
        Box::into_raw(Box::new([
            SecPkgUserFunctionTable { slots: [0; 14] },
            SecPkgUserFunctionTable { slots: [0; 14] },
        ])) as usize
    });
    std::ptr::write_unaligned(package_version, SECPKG_INTERFACE_VERSION);
    std::ptr::write_unaligned(pc_tables, 2);
    std::ptr::write_unaligned(pp_tables, tbl_ptr as *mut c_void);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SslEmptyCacheA(_target: LPCSTR, _flags: u32) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SslEmptyCacheW(_target: LPCWSTR, _flags: u32) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SslCrackCertificate(
    pb_certificate: *const u8,
    cb_certificate: u32,
    _dw_flags: u32,
    pp_certificate: *mut *mut c_void,
) -> BOOL {
    if pb_certificate.is_null() || cb_certificate == 0 || pp_certificate.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ctx = crypt32::CertCreateCertificateContext(
        X509_ASN_ENCODING,
        pb_certificate,
        cb_certificate,
    );
    if ctx.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_DATA);
        return FALSE;
    }
    let cert = Box::new(X509Certificate {
        version: 2,
        serial_number: [0; 4],
        signature_algorithm: 0,
        valid_from: 0,
        valid_until: 0,
        psz_issuer: std::ptr::null_mut(),
        psz_subject: std::ptr::null_mut(),
        p_public_key: std::ptr::null_mut(),
        cert_context: ctx,
    });
    std::ptr::write_unaligned(pp_certificate, Box::into_raw(cert) as *mut c_void);
    TRUE
}

pub unsafe extern "win64" fn SslFreeCertificate(p_certificate: *mut c_void) {
    if p_certificate.is_null() {
        return;
    }
    let cert = Box::from_raw(p_certificate as *mut X509Certificate);
    if !cert.cert_context.is_null() {
        crypt32::CertFreeCertificateContext(cert.cert_context);
    }
}

pub unsafe extern "win64" fn SslGenerateRandomBits(
    p_random_data: *mut u8,
    c_random_data: i32,
) {
    if !p_random_data.is_null() && c_random_data > 0 {
        cryptbase::SystemFunction036(p_random_data as *mut c_void, c_random_data as u32);
    }
}

pub unsafe extern "win64" fn SslGetMaximumKeySize(_reserved: u32) -> u32 {
    256
}

pub unsafe extern "win64" fn SslGenerateKeyPair(
    _p_credentials: *mut c_void,
    _psz_dn: LPCSTR,
    _psz_password: LPCSTR,
    _bits: u32,
) -> BOOL {
    crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SslLoadCertificate(
    _pb_certificate: *const u8,
    _cb_certificate: u32,
    _add_to_store: BOOL,
) -> BOOL {
    crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn OpenSslPerformanceData(_dev_names: LPCWSTR) -> u32 {
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn CollectSslPerformanceData(
    _value_name: LPCWSTR,
    _data: *mut *mut c_void,
    _total_bytes: *mut u32,
    _num_object_types: *mut u32,
) -> u32 {
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn CloseSslPerformanceData() -> u32 {
    err::ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC_E_OK: i32 = 0;

    #[test]
    fn schannel_enumeration_matches_secur32_queries_and_buffer_ownership() {
        type Enumerate = unsafe extern "win64" fn(*mut u32, *mut *mut c_void) -> i32;
        let methods: [(bool, Enumerate); 2] = [
            (false, EnumerateSecurityPackagesA),
            (true, EnumerateSecurityPackagesW),
        ];
        unsafe {
            for (wide, enumerate) in methods {
                let mut count = 0;
                let mut packages = std::ptr::null_mut();
                assert_eq!(enumerate(&mut count, &mut packages), SEC_E_OK);
                assert_eq!(count, 2);
                for index in 0..count as usize {
                    let pkg = packages.cast::<SecPkgInfo>().add(index).read_unaligned();
                    let mut one = std::ptr::null_mut();
                    let status = if wide {
                        secur32::QuerySecurityPackageInfoW(pkg.name as *const u16, &mut one)
                    } else {
                        secur32::QuerySecurityPackageInfoA(pkg.name as *const u8, &mut one)
                    };
                    assert_eq!(status, SEC_E_OK);
                    let info = one.cast::<SecPkgInfo>().read_unaligned();
                    assert_eq!(pkg.f_capabilities, 0x0001_07b3);
                    assert_eq!(info.f_capabilities, pkg.f_capabilities);
                    assert_eq!(info.w_version, pkg.w_version);
                    assert_eq!(info.w_rpcid, pkg.w_rpcid);
                    assert_eq!(info.cb_max_token, pkg.cb_max_token);
                    let text = |p: usize| {
                        if wide {
                            crate::strings::from_wide(p as *const u16)
                        } else {
                            crate::strings::from_ansi(p as *const u8)
                        }
                    };
                    assert_eq!(text(info.name), text(pkg.name));
                    assert_eq!(text(info.comment), text(pkg.comment));
                    assert_eq!(FreeContextBuffer(one), SEC_E_OK);
                }
                assert_eq!(secur32::FreeContextBuffer(packages), SEC_E_OK);
            }
        }
    }

    #[test]
    fn lsa_and_user_mode_tables_and_enumerate_packages() {
        unsafe {
            let mut pkg_ver = 0u32;
            let mut tables: *mut c_void = std::ptr::null_mut();
            let mut count = 0u32;
            assert_eq!(SpLsaModeInitialize(SECPKG_INTERFACE_VERSION, &mut pkg_ver, &mut tables, &mut count), STATUS_SUCCESS);
            assert_eq!(pkg_ver, SECPKG_INTERFACE_VERSION_8);
            assert_eq!(count, 2);
            assert!(!tables.is_null());

            // Invoke GetInfo on both LSA tables
            let t0 = std::ptr::read_unaligned(tables as *const SecPkgFunctionTable);
            let t1 = std::ptr::read_unaligned((tables as *const SecPkgFunctionTable).add(1));
            assert_ne!(t0.slots[10], 0);
            assert_ne!(t1.slots[10], 0);
            let get0: unsafe extern "win64" fn(*mut SecPkgInfo) -> NTSTATUS = std::mem::transmute(t0.slots[10]);
            let get1: unsafe extern "win64" fn(*mut SecPkgInfo) -> NTSTATUS = std::mem::transmute(t1.slots[10]);
            let mut info0 = std::mem::zeroed::<SecPkgInfo>();
            let mut info1 = std::mem::zeroed::<SecPkgInfo>();
            assert_eq!(get0(&mut info0), STATUS_SUCCESS);
            assert_eq!(get1(&mut info1), STATUS_SUCCESS);
            assert_eq!(info0.f_capabilities, 0x0001_07b3);
            assert_eq!(info1.f_capabilities, 0x0001_07b3);
            assert_eq!(crate::strings::from_wide(info0.name as *const u16), UNISP_NAME_A);
            assert_eq!(crate::strings::from_wide(info1.name as *const u16), SCHANNEL_NAME_A);

            // SpUserModeInitialize version validation
            assert_eq!(SpUserModeInitialize(0, &mut pkg_ver, &mut tables, &mut count), STATUS_INVALID_PARAMETER);
            assert_eq!(SpUserModeInitialize(SECPKG_INTERFACE_VERSION, &mut pkg_ver, &mut tables, &mut count), STATUS_SUCCESS);
            assert_eq!(count, 2);

            // EnumerateSecurityPackagesW + FreeContextBuffer
            let mut n = 0u32;
            let mut p_info: *mut c_void = std::ptr::null_mut();
            assert_eq!(EnumerateSecurityPackagesW(&mut n, &mut p_info), SEC_E_OK);
            assert_eq!(n, 2);
            assert!(!p_info.is_null());
            let first = std::ptr::read_unaligned(p_info as *const SecPkgInfo);
            assert_eq!(crate::strings::from_wide(first.name as *const u16), UNISP_NAME_A);
            assert_eq!(FreeContextBuffer(p_info), SEC_E_OK);

            assert_eq!(SslEmptyCacheA(std::ptr::null(), 0), TRUE);
            assert_eq!(SslEmptyCacheW(std::ptr::null(), 0), TRUE);
            assert_eq!(SslGetMaximumKeySize(0), 256);

            let mut rnd = [0u8; 16];
            SslGenerateRandomBits(rnd.as_mut_ptr(), 16);
            assert!(rnd.iter().any(|&b| b != 0));
        }
    }
}
