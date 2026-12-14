//! secur32.dll: Windows SSPI Schannel client-side TLS 1.2 / 1.3 implementation
//! backed by `crate::net_tls` (`rustls` + `ring` + embedded `webpki-roots`).
//!
//! Supports the full SSPI lifecycle used by `libcurl`, WinHTTP, and native Windows
//! HTTPS clients:
//! - `InitSecurityInterfaceA/W` (full `SecurityFunctionTableA/W` dispatch table)
//! - `AcquireCredentialsHandleA/W` (`SCHANNEL_CRED` v4 & `SCH_CREDENTIALS` v5)
//! - `InitializeSecurityContextA/W` (TLS 1.2 & TLS 1.3 handshake, SNI, ALPN,
//!   fragmented `SEC_E_INCOMPLETE_MESSAGE`, `SECBUFFER_EXTRA`, `SCHANNEL_SHUTDOWN`)
//! - `EncryptMessage` / `DecryptMessage` (stream framing, TLS 1.3 `NewSessionTicket`,
//!   `SECBUFFER_EXTRA`, `SEC_I_CONTEXT_EXPIRED`)
//! - `QueryContextAttributesA/W` (`STREAM_SIZES`, `REMOTE_CERT_CONTEXT`,
//!   `CONNECTION_INFO`, `APPLICATION_PROTOCOL`, `ISSUER_LIST_EX`, `SIZES`, `CIPHER_INFO`, `NAMES`)
//! - `ApplyControlToken`, `CompleteAuthToken`, `QuerySecurityPackageInfoA/W`,
//!   `QueryCredentialsAttributesA/W`, `DeleteSecurityContext`, `FreeCredentialsHandle`,
//!   `FreeContextBuffer`
//! - `EnumerateSecurityPackagesA/W` for the two Schannel package names and
//!   `GetUserNameExA/W` for the guest's local SAM-compatible account name.
//!
//! Package discovery, local names and SSPI aliases adapted from Wine 12.0-rc2,
//! dlls/secur32/secur32.c and secur32.spec, Copyright (C) 2004 Juan Lang,
//! and include/secext.h, Copyright (C) 2004 Mike McCormack (LGPL-2.1-or-later).

mod extended;
// @exports SecpFreeMemory
pub use super::sspicli::retail::SecpFreeMemory;
mod schannel;
// @exports AddCredentialsA AddCredentialsW AddSecurityPackageA AddSecurityPackageW
// @exports ChangeAccountPasswordA ChangeAccountPasswordW DeleteSecurityPackageA DeleteSecurityPackageW
// @exports ExportSecurityContext GetComputerObjectNameA GetComputerObjectNameW ImpersonateSecurityContext
// @exports ImportSecurityContextA ImportSecurityContextW MakeSignature QueryContextAttributesExA
// @exports QueryContextAttributesExW QueryCredentialsAttributesExA QueryCredentialsAttributesExW QuerySecurityContextToken
// @exports RevertSecurityContext SaslAcceptSecurityContext SaslEnumerateProfilesA SaslEnumerateProfilesW
// @exports SaslGetContextOption SaslGetProfilePackageA SaslGetProfilePackageW SaslIdentifyPackageA
// @exports SaslIdentifyPackageW SaslInitializeSecurityContextA SaslInitializeSecurityContextW SaslSetContextOption
// @exports SetContextAttributesA SetContextAttributesW SetCredentialsAttributesA SetCredentialsAttributesW
// @exports TranslateNameA TranslateNameW VerifySignature
pub use extended::{
    AddCredentialsA, AddCredentialsW, AddSecurityPackageA, AddSecurityPackageW,
    ChangeAccountPasswordA, ChangeAccountPasswordW, DeleteSecurityPackageA, DeleteSecurityPackageW,
    ExportSecurityContext, GetComputerObjectNameA, GetComputerObjectNameW,
    ImpersonateSecurityContext, ImportSecurityContextA, ImportSecurityContextW, MakeSignature,
    QueryContextAttributesExA, QueryContextAttributesExW, QueryCredentialsAttributesExA,
    QueryCredentialsAttributesExW, QuerySecurityContextToken, RevertSecurityContext,
    SaslAcceptSecurityContext, SaslEnumerateProfilesA, SaslEnumerateProfilesW,
    SaslGetContextOption, SaslGetProfilePackageA, SaslGetProfilePackageW, SaslIdentifyPackageA,
    SaslIdentifyPackageW, SaslInitializeSecurityContextA, SaslInitializeSecurityContextW,
    SaslSetContextOption, SetContextAttributesA, SetContextAttributesW, SetCredentialsAttributesA,
    SetCredentialsAttributesW, TranslateNameA, TranslateNameW, VerifySignature,
};
mod lsa;
pub(crate) use lsa::session as guest_logon_session;
// @exports LsaConnectUntrusted LsaDeregisterLogonProcess LsaRegisterLogonProcess LsaLogonUser
// @exports LsaLookupAuthenticationPackage LsaCallAuthenticationPackage LsaFreeReturnBuffer
// @exports LsaEnumerateLogonSessions LsaGetLogonSessionData GetSecurityUserInfo
pub use lsa::{
    GetSecurityUserInfo, LsaCallAuthenticationPackage, LsaConnectUntrusted, LsaDeregisterLogonProcess,
    LsaEnumerateLogonSessions, LsaFreeReturnBuffer, LsaGetLogonSessionData, LsaLogonUser,
    LsaLookupAuthenticationPackage, LsaRegisterLogonProcess,
};
// @exports LsaRegisterPolicyChangeNotification LsaUnregisterPolicyChangeNotification
pub use crate::advapi32::{
    LsaRegisterPolicyChangeNotification, LsaUnregisterPolicyChangeNotification,
};
mod identity;
// @exports SspiEncodeStringsAsAuthIdentity SspiEncodeAuthIdentityAsStrings SspiFreeAuthIdentity
// @exports SspiMarshalAuthIdentity SspiUnmarshalAuthIdentity SspiZeroAuthIdentity SspiPrepareForCredWrite
// @exports SspiCompareAuthIdentities SspiCopyAuthIdentity SspiGetTargetHostName SspiValidateAuthIdentity
// @exports SspiExcludePackage SspiIsAuthIdentityEncrypted SspiPrepareForCredRead
pub use identity::{
    SspiCompareAuthIdentities, SspiCopyAuthIdentity, SspiEncodeAuthIdentityAsStrings,
    SspiEncodeStringsAsAuthIdentity, SspiExcludePackage, SspiFreeAuthIdentity,
    SspiGetTargetHostName, SspiIsAuthIdentityEncrypted, SspiMarshalAuthIdentity,
    SspiPrepareForCredRead, SspiPrepareForCredWrite, SspiUnmarshalAuthIdentity,
    SspiValidateAuthIdentity, SspiZeroAuthIdentity,
};
const SEC_E_INVALID_PARAMETER: i32 = 0x8009_035du32 as i32;

pub(crate) use schannel::cipher_suite_metadata;

use schannel::{
    SecBufferDesc, SecHandle, SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION, SEC_E_INVALID_HANDLE,
    SEC_E_OK, SEC_E_SECPKG_NOT_FOUND, SEC_E_UNSUPPORTED_FUNCTION,
};
use std::ffi::c_void;
use std::sync::OnceLock;

// Wine's secur32.spec uses the same four-argument ABI for each legacy name.
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "SealMessage", ptr: crate::Ptr(EncryptMessage as *const ()) },
    crate::Export { name: "UnsealMessage", ptr: crate::Ptr(DecryptMessage as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Exported Win64 SSPI APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AcquireCredentialsHandleA(
    psz_principal: *const u8,
    psz_package: *const u8,
    f_credential_use: u32,
    _pv_logon_id: *mut c_void,
    p_auth_data: *mut c_void,
    _p_get_key_fn: *mut c_void,
    _pv_get_key_argument: *mut c_void,
    ph_credential: *mut c_void,
    pts_expiry: *mut i64,
) -> i32 {
    if psz_package.is_null() {
        return SEC_E_SECPKG_NOT_FOUND;
    }
    let principal = if psz_principal.is_null() {
        String::new()
    } else {
        crate::strings::from_ansi(psz_principal)
    };
    let pkg = crate::strings::from_ansi(psz_package);
    schannel::acquire_credentials_impl(
        principal,
        &pkg,
        f_credential_use,
        p_auth_data,
        ph_credential as *mut SecHandle,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn AcquireCredentialsHandleW(
    psz_principal: *const u16,
    psz_package: *const u16,
    f_credential_use: u32,
    _pv_logon_id: *mut c_void,
    p_auth_data: *mut c_void,
    _p_get_key_fn: *mut c_void,
    _pv_get_key_argument: *mut c_void,
    ph_credential: *mut c_void,
    pts_expiry: *mut i64,
) -> i32 {
    if psz_package.is_null() {
        return SEC_E_SECPKG_NOT_FOUND;
    }
    let principal = if psz_principal.is_null() {
        String::new()
    } else {
        crate::strings::from_wide(psz_principal)
    };
    let pkg = crate::strings::from_wide(psz_package);
    schannel::acquire_credentials_impl(
        principal,
        &pkg,
        f_credential_use,
        p_auth_data,
        ph_credential as *mut SecHandle,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn FreeCredentialsHandle(ph_credential: *mut c_void) -> i32 {
    schannel::free_credentials_handle_impl(ph_credential)
}

pub unsafe extern "win64" fn InitializeSecurityContextA(
    ph_credential: *mut c_void,
    ph_context: *mut c_void,
    psz_target_name: *const u8,
    f_context_req: u32,
    _reserved1: u32,
    _target_data_rep: u32,
    p_input: *mut c_void,
    _reserved2: u32,
    ph_new_context: *mut c_void,
    p_output: *mut c_void,
    pf_context_attr: *mut u32,
    pts_expiry: *mut i64,
) -> i32 {
    let target = if psz_target_name.is_null() {
        None
    } else {
        Some(crate::strings::from_ansi(psz_target_name))
    };
    schannel::initialize_security_context_impl(
        ph_credential as *mut SecHandle,
        ph_context as *mut SecHandle,
        target,
        f_context_req,
        p_input as *mut SecBufferDesc,
        ph_new_context as *mut SecHandle,
        p_output as *mut SecBufferDesc,
        pf_context_attr,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn InitializeSecurityContextW(
    ph_credential: *mut c_void,
    ph_context: *mut c_void,
    psz_target_name: *const u16,
    f_context_req: u32,
    _reserved1: u32,
    _target_data_rep: u32,
    p_input: *mut c_void,
    _reserved2: u32,
    ph_new_context: *mut c_void,
    p_output: *mut c_void,
    pf_context_attr: *mut u32,
    pts_expiry: *mut i64,
) -> i32 {
    let target = if psz_target_name.is_null() {
        None
    } else {
        Some(crate::strings::from_wide(psz_target_name))
    };
    schannel::initialize_security_context_impl(
        ph_credential as *mut SecHandle,
        ph_context as *mut SecHandle,
        target,
        f_context_req,
        p_input as *mut SecBufferDesc,
        ph_new_context as *mut SecHandle,
        p_output as *mut SecBufferDesc,
        pf_context_attr,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn AcceptSecurityContext(
    ph_credential: *mut c_void,
    ph_context: *mut c_void,
    p_input: *mut c_void,
    f_context_req: u32,
    _target_data_rep: u32,
    ph_new_context: *mut c_void,
    p_output: *mut c_void,
    pf_context_attr: *mut u32,
    pts_expiry: *mut i64,
) -> i32 {
    schannel::accept_security_context_impl(
        ph_credential as *mut SecHandle,
        ph_context as *mut SecHandle,
        p_input as *mut SecBufferDesc,
        f_context_req,
        ph_new_context as *mut SecHandle,
        p_output as *mut SecBufferDesc,
        pf_context_attr,
        pts_expiry,
    )
}

pub unsafe extern "win64" fn CompleteAuthToken(
    ph_context: *mut c_void,
    _p_token: *mut c_void,
) -> i32 {
    schannel::complete_auth_token_impl(ph_context)
}

pub unsafe extern "win64" fn DeleteSecurityContext(ph_context: *mut c_void) -> i32 {
    schannel::delete_security_context_impl(ph_context)
}

pub unsafe extern "win64" fn ApplyControlToken(
    ph_context: *mut c_void,
    p_input: *mut c_void,
) -> i32 {
    schannel::apply_control_token_impl(ph_context, p_input)
}

pub unsafe extern "win64" fn FreeContextBuffer(pv_context_buffer: *mut c_void) -> i32 {
    if pv_context_buffer.is_null() {
        return SEC_E_OK;
    }
    if crate::heap::is_ours(pv_context_buffer) {
        crate::heap::free(pv_context_buffer);
        SEC_E_OK
    } else {
        SEC_E_INVALID_HANDLE
    }
}

// Wine 12.0-rc2 dlls/sspicli/main.c, Copyright 2016 Hans Leidekker
// for CodeWeavers (LGPL-2.1-or-later). secur32 forwards to sspicli,
// which shares our DLL table. This API discards LocalFree's return value.
pub unsafe extern "win64" fn SspiLocalFree(buffer: *mut c_void) {
    crate::kernel32::memory::LocalFree(buffer);
}

pub unsafe extern "win64" fn EncryptMessage(
    ph_context: *mut c_void,
    _f_qop: u32,
    p_message: *mut c_void,
    _message_seq_no: u32,
) -> i32 {
    schannel::encrypt_message_impl(ph_context, p_message)
}

pub unsafe extern "win64" fn DecryptMessage(
    ph_context: *mut c_void,
    p_message: *mut c_void,
    _message_seq_no: u32,
    pf_qop: *mut u32,
) -> i32 {
    schannel::decrypt_message_impl(ph_context, p_message, pf_qop)
}

pub unsafe extern "win64" fn QueryContextAttributesA(
    ph_context: *mut c_void,
    ul_attribute: u32,
    p_buffer: *mut c_void,
) -> i32 {
    schannel::query_context_attributes_impl(ph_context, ul_attribute, p_buffer, false)
}

pub unsafe extern "win64" fn QueryContextAttributesW(
    ph_context: *mut c_void,
    ul_attribute: u32,
    p_buffer: *mut c_void,
) -> i32 {
    schannel::query_context_attributes_impl(ph_context, ul_attribute, p_buffer, true)
}

pub unsafe extern "win64" fn QueryCredentialsAttributesA(
    ph_credential: *mut c_void,
    ul_attribute: u32,
    p_buffer: *mut c_void,
) -> i32 {
    schannel::query_credentials_attributes_impl(ph_credential, ul_attribute, p_buffer, false)
}

pub unsafe extern "win64" fn QueryCredentialsAttributesW(
    ph_credential: *mut c_void,
    ul_attribute: u32,
    p_buffer: *mut c_void,
) -> i32 {
    schannel::query_credentials_attributes_impl(ph_credential, ul_attribute, p_buffer, true)
}

pub unsafe extern "win64" fn EnumerateSecurityPackagesA(
    pc_packages: *mut u32,
    pp_package_info: *mut *mut c_void,
) -> i32 {
    schannel::enumerate_security_packages_impl(pc_packages, pp_package_info, false)
}

pub unsafe extern "win64" fn EnumerateSecurityPackagesW(
    pc_packages: *mut u32,
    pp_package_info: *mut *mut c_void,
) -> i32 {
    schannel::enumerate_security_packages_impl(pc_packages, pp_package_info, true)
}

pub unsafe extern "win64" fn QuerySecurityPackageInfoA(
    psz_package_name: *const u8,
    pp_package_info: *mut *mut c_void,
) -> i32 {
    schannel::query_security_package_info_a_impl(psz_package_name, pp_package_info)
}

pub unsafe extern "win64" fn QuerySecurityPackageInfoW(
    psz_package_name: *const u16,
    pp_package_info: *mut *mut c_void,
) -> i32 {
    schannel::query_security_package_info_w_impl(psz_package_name, pp_package_info)
}

#[repr(C)]
#[allow(dead_code)]
struct SecurityFunctionTable {
    dw_version: u32,
    slots: [usize; 31],
}
const _: () = assert!(std::mem::offset_of!(SecurityFunctionTable, slots) == 8);
const _: () = assert!(std::mem::size_of::<SecurityFunctionTable>() == 256);

unsafe fn build_table(wide: bool) -> *mut c_void {
    let enumerate = if wide {
        EnumerateSecurityPackagesW as *const () as usize
    } else {
        EnumerateSecurityPackagesA as *const () as usize
    };
    let query_cred = if wide {
        QueryCredentialsAttributesW as *const () as usize
    } else {
        QueryCredentialsAttributesA as *const () as usize
    };
    let acq = if wide {
        AcquireCredentialsHandleW as *const () as usize
    } else {
        AcquireCredentialsHandleA as *const () as usize
    };
    let init_ctx = if wide {
        InitializeSecurityContextW as *const () as usize
    } else {
        InitializeSecurityContextA as *const () as usize
    };
    let query_ctx = if wide {
        QueryContextAttributesW as *const () as usize
    } else {
        QueryContextAttributesA as *const () as usize
    };
    let query_pkg = if wide {
        QuerySecurityPackageInfoW as *const () as usize
    } else {
        QuerySecurityPackageInfoA as *const () as usize
    };
    let free_cred = FreeCredentialsHandle as *const () as usize;
    let accept_ctx = AcceptSecurityContext as *const () as usize;
    let complete = CompleteAuthToken as *const () as usize;
    let del_ctx = DeleteSecurityContext as *const () as usize;
    let apply_ctl = ApplyControlToken as *const () as usize;
    let free_buf = FreeContextBuffer as *const () as usize;
    let enc = EncryptMessage as *const () as usize;
    let dec = DecryptMessage as *const () as usize;

    let mut slots = [0; 31];
    slots[0] = enumerate; // EnumerateSecurityPackages
    slots[1] = query_cred; // QueryCredentialsAttributes
    slots[2] = acq; // AcquireCredentialsHandle
    slots[3] = free_cred; // FreeCredentialsHandle
    slots[4] = 0; // Reserved2
    slots[5] = init_ctx; // InitializeSecurityContext
    slots[6] = accept_ctx; // AcceptSecurityContext
    slots[7] = complete; // CompleteAuthToken
    slots[8] = del_ctx; // DeleteSecurityContext
    slots[9] = apply_ctl; // ApplyControlToken
    slots[10] = query_ctx; // QueryContextAttributes
    slots[11] = ImpersonateSecurityContext as *const () as usize;
    slots[12] = RevertSecurityContext as *const () as usize;
    slots[13] = MakeSignature as *const () as usize;
    slots[14] = VerifySignature as *const () as usize;
    slots[15] = free_buf; // FreeContextBuffer
    slots[16] = query_pkg; // QuerySecurityPackageInfo
    slots[17] = 0; // Reserved3
    slots[18] = 0; // Reserved4
    slots[19] = ExportSecurityContext as *const () as usize;
    slots[20] = if wide {
        ImportSecurityContextW as *const ()
    } else {
        ImportSecurityContextA as *const ()
    } as usize;
    slots[21] = if wide {
        AddCredentialsW as *const ()
    } else {
        AddCredentialsA as *const ()
    } as usize;
    slots[22] = 0; // Reserved8
    slots[23] = QuerySecurityContextToken as *const () as usize;
    slots[24] = enc; // EncryptMessage
    slots[25] = dec; // DecryptMessage
    slots[26] = if wide {
        SetContextAttributesW as *const ()
    } else {
        SetContextAttributesA as *const ()
    } as usize;
    slots[27] = if wide {
        SetCredentialsAttributesW as *const ()
    } else {
        SetCredentialsAttributesA as *const ()
    } as usize;
    slots[28] = if wide {
        ChangeAccountPasswordW as *const ()
    } else {
        ChangeAccountPasswordA as *const ()
    } as usize;
    slots[29] = if wide {
        QueryContextAttributesExW as *const ()
    } else {
        QueryContextAttributesExA as *const ()
    } as usize;
    slots[30] = if wide {
        QueryCredentialsAttributesExW as *const ()
    } else {
        QueryCredentialsAttributesExA as *const ()
    } as usize;

    for f in slots.into_iter().filter(|p| *p != 0) {
        crate::register_native_va(f as u64, f);
    }

    Box::into_raw(Box::new(SecurityFunctionTable {
        dw_version: SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION,
        slots,
    })) as *mut c_void
}

pub unsafe extern "win64" fn InitSecurityInterfaceA() -> *mut c_void {
    static TBL: OnceLock<usize> = OnceLock::new();
    *TBL.get_or_init(|| build_table(false) as usize) as *mut c_void
}

pub unsafe extern "win64" fn InitSecurityInterfaceW() -> *mut c_void {
    static TBL: OnceLock<usize> = OnceLock::new();
    *TBL.get_or_init(|| build_table(true) as usize) as *mut c_void
}

// secext.h returns a one-byte BOOLEAN. The virtual machine has a local
// account and no directory service. Its startup identity must not change
// when a guest later edits its process environment.
const NAME_SAM_COMPATIBLE: u32 = 2;
const ERROR_NONE_MAPPED: u32 = 1332;

unsafe fn write_sam_name(
    computer: &str,
    user: &str,
    buffer: *mut u8,
    size: *mut u32,
    wide: bool,
) -> u8 {
    if computer.is_empty() || user.is_empty() || computer.contains('\0') || user.contains('\0') {
        crate::teb::set_last_error(ERROR_NONE_MAPPED);
        return 0;
    }
    let value = format!(r"{computer}\{user}");
    // The UTF-8 byte length bounds the UTF-16 unit count too. Both counts
    // must be representable as a ULONG including the terminating NUL.
    if value.len() >= u32::MAX as usize {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let capacity = size.read_unaligned() as usize;
    let (ok, count) = if wide {
        crate::strings::write_wide_buf(&value, buffer.cast(), capacity)
    } else {
        crate::strings::write_ansi_buf(&value, buffer, capacity)
    };
    size.write_unaligned(count as u32);
    if !ok {
        crate::teb::set_last_error(crate::types::err::ERROR_MORE_DATA);
    }
    u8::from(ok)
}

unsafe fn get_user_name_ex(format: u32, buffer: *mut u8, size: *mut u32, wide: bool) -> u8 {
    if size.is_null() {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    match format {
        NAME_SAM_COMPATIBLE => (),
        // The other formats recognized by Wine require a directory mapping.
        0 | 1 | 3 | 6..=10 | 12 => {
            crate::teb::set_last_error(ERROR_NONE_MAPPED);
            return 0;
        }
        _ => {
            crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
            return 0;
        }
    }
    let Some((_, user)) = crate::process::initial_env_vars()
        .into_iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("USERNAME"))
    else {
        crate::teb::set_last_error(ERROR_NONE_MAPPED);
        return 0;
    };
    let computer = crate::config::app_config().computer_name;
    write_sam_name(&computer, &user, buffer, size, wide)
}

pub unsafe extern "win64" fn GetUserNameExA(format: u32, buffer: *mut u8, size: *mut u32) -> u8 {
    get_user_name_ex(format, buffer, size, false)
}

pub unsafe extern "win64" fn GetUserNameExW(format: u32, buffer: *mut u16, size: *mut u32) -> u8 {
    get_user_name_ex(format, buffer.cast(), size, true)
}

#[cfg(test)]
pub(crate) mod tests;
