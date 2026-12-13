//! Optional SSPI entry points and sized attribute queries.
//! Dispatch modeled after Wine 12.0-rc2 dlls/secur32/{wrapper,secur32}.c,
//! Copyright 2004 Juan Lang (LGPL-2.1-or-later). Schannel is the only
//! installed package. TLS records are handled by Encrypt/DecryptMessage,
//! and never treated as detached signatures or impersonation tokens.

use super::schannel::*;
use super::{ERROR_NONE_MAPPED, SEC_E_INVALID_PARAMETER};
use crate::kernel32::memory::inaccessible;
use std::ffi::c_void;
use std::mem::size_of;

const SEC_E_CANNOT_INSTALL: i32 = 0x8009_0307u32 as i32;
const SEC_E_NO_IMPERSONATION: i32 = 0x8009_030bu32 as i32;

fn valid_format(format: u32) -> bool {
    matches!(format, 1..=3 | 6..=10 | 12..=14)
}

fn computer_object_name(format: u32, size: *mut u32) -> u8 {
    // This is the AD computer object, not the local NetBIOS name.
    let error = if !valid_format(format) || size.is_null() {
        crate::types::err::ERROR_INVALID_PARAMETER
    } else {
        1351 // ERROR_CANT_ACCESS_DOMAIN_INFO
    };
    crate::teb::set_last_error(error);
    0
}

pub unsafe extern "win64" fn GetComputerObjectNameA(
    format: u32,
    _out: *mut u8,
    size: *mut u32,
) -> u8 {
    computer_object_name(format, size)
}

pub unsafe extern "win64" fn GetComputerObjectNameW(
    format: u32,
    _out: *mut u16,
    size: *mut u32,
) -> u8 {
    computer_object_name(format, size)
}

fn translate_name<T>(account: *const T, from: u32, to: u32, size: *mut u32) -> u8 {
    // NameUnknown is a valid source hint, never a target format.
    let error = if account.is_null()
        || (from != 0 && !valid_format(from))
        || !valid_format(to)
        || size.is_null()
    {
        crate::types::err::ERROR_INVALID_PARAMETER
    } else {
        ERROR_NONE_MAPPED
    };
    crate::teb::set_last_error(error);
    0
}

pub unsafe extern "win64" fn TranslateNameA(
    account: *const u8,
    from: u32,
    to: u32,
    _out: *mut u8,
    size: *mut u32,
) -> u8 {
    translate_name(account, from, to, size)
}

pub unsafe extern "win64" fn TranslateNameW(
    account: *const u16,
    from: u32,
    to: u32,
    _out: *mut u16,
    size: *mut u32,
) -> u8 {
    translate_name(account, from, to, size)
}

unsafe fn read_name(ptr: *const u8, wide: bool) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let width = if wide { 2 } else { 1 };
    let mut end = 0;
    for i in 0..32768 {
        let p = ptr.add(i * width);
        if (p as usize).checked_add(width)? > end {
            let chunk = (4096 - (p as usize & 4095)).max(width);
            if inaccessible(p as usize, chunk, false).is_some() {
                return None;
            }
            end = p as usize + chunk;
        }
        if if wide {
            p.cast::<u16>().read_unaligned() == 0
        } else {
            p.read() == 0
        } {
            return Some(if wide {
                crate::strings::read_wide_z(ptr.cast(), i)
            } else {
                crate::strings::read_ansi_z(ptr, i)
            });
        }
    }
    None
}

unsafe fn install(name: *const u8, options: *const u8, wide: bool) -> i32 {
    if read_name(name, wide).is_none_or(|n| n.is_empty()) {
        return SEC_E_INVALID_PARAMETER;
    }
    if !options.is_null() {
        if inaccessible(options as usize, 24, false).is_some()
            || options.cast::<u32>().read_unaligned() != 24
            || options.add(4).cast::<u32>().read_unaligned() > 2
            || options.add(8).cast::<u32>().read_unaligned() & !1 != 0
            || (options.add(12).cast::<u32>().read_unaligned() != 0
                && options
                    .add(16)
                    .cast::<*const u8>()
                    .read_unaligned()
                    .is_null())
        {
            return SEC_E_INVALID_PARAMETER;
        }
    }
    // Builtin Schannel is immutable and there is no external SSP loader.
    log::warn!("AddSecurityPackage: guest package directory is read-only (SEC_E_CANNOT_INSTALL)");
    SEC_E_CANNOT_INSTALL
}

pub unsafe extern "win64" fn AddSecurityPackageA(name: *const u8, options: *const u8) -> i32 {
    install(name, options, false)
}

pub unsafe extern "win64" fn AddSecurityPackageW(name: *const u16, options: *const u8) -> i32 {
    install(name.cast(), options, true)
}

unsafe fn delete_package(name: *const u8, wide: bool) -> i32 {
    match read_name(name, wide) {
        Some(name) if is_schannel_package(&name) => SEC_E_UNSUPPORTED_FUNCTION,
        Some(name) if !name.is_empty() => SEC_E_SECPKG_NOT_FOUND,
        _ => SEC_E_INVALID_PARAMETER,
    }
}

pub unsafe extern "win64" fn DeleteSecurityPackageA(name: *const u8) -> i32 {
    delete_package(name, false)
}

pub unsafe extern "win64" fn DeleteSecurityPackageW(name: *const u16) -> i32 {
    delete_package(name.cast(), true)
}

unsafe fn add_cred(handle: *const c_void, package: *const u8, usage: u32, wide: bool) -> i32 {
    if !valid_handle(handle, true) {
        return SEC_E_INVALID_HANDLE;
    }
    if !read_name(package, wide).is_some_and(|s| is_schannel_package(&s)) {
        return SEC_E_SECPKG_NOT_FOUND;
    }
    if !(SECPKG_CRED_INBOUND..=SECPKG_CRED_BOTH).contains(&usage) {
        return SEC_E_INVALID_PARAMETER;
    }
    // Only multi-mechanism providers can extend an existing credential.
    SEC_E_UNSUPPORTED_FUNCTION
}

pub unsafe extern "win64" fn AddCredentialsA(
    handle: *const c_void,
    _principal: *const u8,
    package: *const u8,
    usage: u32,
    _auth: *const c_void,
    _callback: *const c_void,
    _arg: *const c_void,
    _expiry: *mut i64,
) -> i32 {
    add_cred(handle, package, usage, false)
}

pub unsafe extern "win64" fn AddCredentialsW(
    handle: *const c_void,
    _principal: *const u16,
    package: *const u16,
    usage: u32,
    _auth: *const c_void,
    _callback: *const c_void,
    _arg: *const c_void,
    _expiry: *mut i64,
) -> i32 {
    add_cred(handle, package.cast(), usage, true)
}

unsafe fn detached_signature(context: *const c_void, message: *const c_void) -> i32 {
    if !valid_handle(context, false) {
        return SEC_E_INVALID_HANDLE;
    }
    if message.is_null() {
        return SEC_E_INVALID_TOKEN;
    }
    // The Schannel size query advertises cbMaxSignature == 0.
    SEC_E_UNSUPPORTED_FUNCTION
}

pub unsafe extern "win64" fn MakeSignature(
    context: *const c_void,
    _qop: u32,
    message: *mut c_void,
    _sequence: u32,
) -> i32 {
    detached_signature(context, message)
}

pub unsafe extern "win64" fn VerifySignature(
    context: *const c_void,
    message: *const c_void,
    _sequence: u32,
    _qop: *mut u32,
) -> i32 {
    detached_signature(context, message)
}

pub unsafe extern "win64" fn ImpersonateSecurityContext(context: *const c_void) -> i32 {
    if valid_handle(context, false) {
        SEC_E_NO_IMPERSONATION
    } else {
        SEC_E_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn RevertSecurityContext(context: *const c_void) -> i32 {
    if valid_handle(context, false) {
        SEC_E_NO_IMPERSONATION
    } else {
        SEC_E_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn QuerySecurityContextToken(
    context: *const c_void,
    token: *mut *mut c_void,
) -> i32 {
    if !valid_handle(context, false) {
        return SEC_E_INVALID_HANDLE;
    }
    if token.is_null() {
        return SEC_E_INVALID_PARAMETER;
    }
    SEC_E_NO_IMPERSONATION
}

pub unsafe extern "win64" fn ExportSecurityContext(
    context: *const c_void,
    flags: u32,
    packed: *mut c_void,
    _token: *mut *mut c_void,
) -> i32 {
    if !valid_handle(context, false) {
        return SEC_E_INVALID_HANDLE;
    }
    if packed.is_null() || flags & !7 != 0 {
        return SEC_E_INVALID_PARAMETER;
    }
    // A rustls connection has no portable packed representation. In
    // particular, never honor DELETE_OLD when no export was produced.
    SEC_E_UNSUPPORTED_FUNCTION
}

unsafe fn import_context(
    package: *const u8,
    packed: *const c_void,
    out: *mut c_void,
    wide: bool,
) -> i32 {
    if !read_name(package, wide).is_some_and(|name| is_schannel_package(&name)) {
        return SEC_E_SECPKG_NOT_FOUND;
    }
    if packed.is_null() || out.is_null() {
        return SEC_E_INVALID_PARAMETER;
    }
    SEC_E_UNSUPPORTED_FUNCTION
}

pub unsafe extern "win64" fn ImportSecurityContextA(
    package: *const u8,
    packed: *const c_void,
    _token: *const c_void,
    out: *mut c_void,
) -> i32 {
    import_context(package, packed, out, false)
}

pub unsafe extern "win64" fn ImportSecurityContextW(
    package: *const u16,
    packed: *const c_void,
    _token: *const c_void,
    out: *mut c_void,
) -> i32 {
    import_context(package.cast(), packed, out, true)
}

unsafe fn set_context(handle: *const c_void, attr: u32, buffer: *const u8, size: u32) -> i32 {
    if !valid_handle(handle, false) {
        return SEC_E_INVALID_HANDLE;
    }
    if attr != SECPKG_ATTR_APP_DATA {
        return SEC_E_UNSUPPORTED_FUNCTION;
    }
    if size < 16 {
        return SEC_E_BUFFER_TOO_SMALL;
    }
    if buffer.is_null()
        || inaccessible(buffer as usize, 16, false).is_some()
        || buffer.cast::<u32>().read_unaligned() != 0
    {
        return SEC_E_INVALID_PARAMETER;
    }
    let len = buffer.add(4).cast::<u32>().read_unaligned() as usize;
    let ptr = buffer.add(8).cast::<*const u8>().read_unaligned();
    if len == 0 {
        return set_app_data(handle, Vec::new());
    }
    if ptr.is_null() || len > 16 * 1024 * 1024 || inaccessible(ptr as usize, len, false).is_some() {
        return SEC_E_INVALID_PARAMETER;
    }
    let mut data = Vec::new();
    if data.try_reserve_exact(len).is_err() {
        return SEC_E_INSUFFICIENT_MEMORY;
    }
    data.extend_from_slice(std::slice::from_raw_parts(ptr, len));
    set_app_data(handle, data)
}

pub unsafe extern "win64" fn SetContextAttributesA(
    handle: *const c_void,
    attr: u32,
    buffer: *const u8,
    size: u32,
) -> i32 {
    set_context(handle, attr, buffer, size)
}

pub unsafe extern "win64" fn SetContextAttributesW(
    handle: *const c_void,
    attr: u32,
    buffer: *const u8,
    size: u32,
) -> i32 {
    set_context(handle, attr, buffer, size)
}

unsafe fn set_cred(
    handle: *const c_void,
    attr: u32,
    buffer: *const u8,
    size: u32,
    wide: bool,
) -> i32 {
    if !valid_handle(handle, true) {
        return SEC_E_INVALID_HANDLE;
    }
    if attr != SECPKG_CRED_ATTR_NAMES {
        return SEC_E_UNSUPPORTED_FUNCTION;
    }
    if size < 8 {
        return SEC_E_BUFFER_TOO_SMALL;
    }
    if buffer.is_null() || inaccessible(buffer as usize, 8, false).is_some() {
        return SEC_E_INVALID_PARAMETER;
    }
    let Some(name) = read_name(buffer.cast::<*const u8>().read_unaligned(), wide) else {
        return SEC_E_INVALID_PARAMETER;
    };
    set_principal(handle, name)
}

pub unsafe extern "win64" fn SetCredentialsAttributesA(
    handle: *const c_void,
    attr: u32,
    buffer: *const u8,
    size: u32,
) -> i32 {
    set_cred(handle, attr, buffer, size, false)
}

pub unsafe extern "win64" fn SetCredentialsAttributesW(
    handle: *const c_void,
    attr: u32,
    buffer: *const u8,
    size: u32,
) -> i32 {
    set_cred(handle, attr, buffer, size, true)
}

// ANSI/Wide result structs differ only in what their pointers address.
fn result_size(attr: u32, credential: bool) -> Option<usize> {
    Some(match attr {
        SECPKG_ATTR_NAMES => size_of::<SecPkgContextNamesW>(),
        SECPKG_ATTR_SUPPORTED_ALGS => size_of::<SecPkgCredSupportedAlgs>(),
        SECPKG_ATTR_CIPHER_STRENGTHS => size_of::<SecPkgCredCipherStrengths>(),
        SECPKG_ATTR_SUPPORTED_PROTOCOLS => size_of::<SecPkgCredSupportedProtocols>(),
        _ if credential => return None,
        SECPKG_ATTR_SIZES => size_of::<SecPkgContextSizes>(),
        SECPKG_ATTR_LIFESPAN => size_of::<SecPkgContextLifespan>(),
        SECPKG_ATTR_STREAM_SIZES => size_of::<SecPkgContextStreamSizes>(),
        SECPKG_ATTR_KEY_INFO => size_of::<SecPkgContextKeyInfoW>(),
        SECPKG_ATTR_AUTHORITY | SECPKG_ATTR_CLIENT_SPECIFIED_TARGET => {
            size_of::<SecPkgContextNamesW>()
        }
        SECPKG_ATTR_PROTO_INFO => size_of::<SecPkgContextProtoInfoW>(),
        SECPKG_ATTR_PACKAGE_INFO
        | SECPKG_ATTR_REMOTE_CERT_CONTEXT
        | SECPKG_ATTR_REMOTE_CERT_CHAIN
        | SECPKG_ATTR_ROOT_STORE
        | SECPKG_ATTR_LOCAL_CERT_CONTEXT => size_of::<*mut c_void>(),
        SECPKG_ATTR_NEGOTIATION_INFO => size_of::<SecPkgContextNegotiationInfo>(),
        SECPKG_ATTR_FLAGS => size_of::<SecPkgContextFlags>(),
        SECPKG_ATTR_UNIQUE_BINDINGS | SECPKG_ATTR_ENDPOINT_BINDINGS => {
            size_of::<SecPkgContextBindings>()
        }
        SECPKG_ATTR_APPLICATION_PROTOCOL => size_of::<SecPkgContextApplicationProtocol>(),
        SECPKG_ATTR_ISSUER_LIST_EX => size_of::<SecPkgContextIssuerListInfoEx>(),
        SECPKG_ATTR_CONNECTION_INFO => size_of::<SecPkgContextConnectionInfo>(),
        SECPKG_ATTR_EAP_KEY_BLOCK => size_of::<SecPkgContextEapKeyBlock>(),
        SECPKG_ATTR_SESSION_INFO => size_of::<SecPkgContextSessionInfo>(),
        SECPKG_ATTR_APP_DATA => 16,
        SECPKG_ATTR_REMOTE_CERTIFICATES => size_of::<SecPkgContextCertificates>(),
        SECPKG_ATTR_CIPHER_INFO => size_of::<SecPkgContextCipherInfo>(),
        _ => return None,
    })
}

unsafe fn query_ex(
    handle: *mut c_void,
    attr: u32,
    buffer: *mut c_void,
    size: u32,
    wide: bool,
    credential: bool,
) -> i32 {
    if !valid_handle(handle, credential) {
        return SEC_E_INVALID_HANDLE;
    }
    let Some(need) = result_size(attr, credential) else {
        return SEC_E_UNSUPPORTED_FUNCTION;
    };
    if (size as usize) < need {
        return SEC_E_BUFFER_TOO_SMALL;
    }
    if buffer.is_null() || inaccessible(buffer as usize, need, true).is_some() {
        return SEC_E_INVALID_PARAMETER;
    }
    if credential {
        query_credentials_attributes_impl(handle, attr, buffer, wide)
    } else {
        query_context_attributes_impl(handle, attr, buffer, wide)
    }
}

pub unsafe extern "win64" fn QueryContextAttributesExA(
    handle: *mut c_void,
    attr: u32,
    buffer: *mut c_void,
    size: u32,
) -> i32 {
    query_ex(handle, attr, buffer, size, false, false)
}

pub unsafe extern "win64" fn QueryContextAttributesExW(
    handle: *mut c_void,
    attr: u32,
    buffer: *mut c_void,
    size: u32,
) -> i32 {
    query_ex(handle, attr, buffer, size, true, false)
}

pub unsafe extern "win64" fn QueryCredentialsAttributesExA(
    handle: *mut c_void,
    attr: u32,
    buffer: *mut c_void,
    size: u32,
) -> i32 {
    query_ex(handle, attr, buffer, size, false, true)
}

pub unsafe extern "win64" fn QueryCredentialsAttributesExW(
    handle: *mut c_void,
    attr: u32,
    buffer: *mut c_void,
    size: u32,
) -> i32 {
    query_ex(handle, attr, buffer, size, true, true)
}

// No account-password SSP is installed. Select the provider before touching
// any other arguments, in particular the caller's password buffers.
unsafe fn account_provider(package: *const u8, wide: bool, reserved: u32) -> i32 {
    if reserved != 0 || package.is_null() {
        return SEC_E_INVALID_PARAMETER;
    }
    if read_name(package, wide).is_some_and(|s| is_schannel_package(&s)) {
        SEC_E_UNSUPPORTED_FUNCTION
    } else {
        SEC_E_SECPKG_NOT_FOUND
    }
}

pub unsafe extern "win64" fn ChangeAccountPasswordA(
    package: *const u8,
    _domain: *const u8,
    _account: *const u8,
    _old: *const u8,
    _new: *const u8,
    _impersonating: u8,
    reserved: u32,
    _out: *mut c_void,
) -> i32 {
    account_provider(package, false, reserved)
}

pub unsafe extern "win64" fn ChangeAccountPasswordW(
    package: *const u16,
    _domain: *const u16,
    _account: *const u16,
    _old: *const u16,
    _new: *const u16,
    _impersonating: u8,
    reserved: u32,
    _out: *mut c_void,
) -> i32 {
    account_provider(package.cast(), true, reserved)
}

// Only Schannel is registered. It does not have a SASL wrapper. Return an
// owned empty multi-string so clients can enumerate and release it normally.
unsafe fn profiles<T>(list: *mut *mut T, count: *mut u32) -> i32 {
    if list.is_null()
        || count.is_null()
        || inaccessible(list as usize, 8, true).is_some()
        || inaccessible(count as usize, 4, true).is_some()
    {
        return SEC_E_INVALID_PARAMETER;
    }
    let data = crate::heap::alloc(2 * size_of::<T>(), true);
    if data.is_null() {
        return SEC_E_INSUFFICIENT_MEMORY;
    }
    list.write_unaligned(data.cast());
    count.write_unaligned(0);
    SEC_E_OK
}

pub unsafe extern "win64" fn SaslEnumerateProfilesA(list: *mut *mut u8, count: *mut u32) -> i32 {
    profiles(list, count)
}

pub unsafe extern "win64" fn SaslEnumerateProfilesW(list: *mut *mut u16, count: *mut u32) -> i32 {
    profiles(list, count)
}

unsafe fn profile_package(name: *const u8, wide: bool, out: *mut *mut c_void) -> i32 {
    if out.is_null() || read_name(name, wide).is_none_or(|s| s.is_empty()) {
        return SEC_E_INVALID_PARAMETER;
    }
    SEC_E_SECPKG_NOT_FOUND
}

pub unsafe extern "win64" fn SaslGetProfilePackageA(name: *const u8, out: *mut *mut c_void) -> i32 {
    profile_package(name, false, out)
}

pub unsafe extern "win64" fn SaslGetProfilePackageW(
    name: *const u16,
    out: *mut *mut c_void,
) -> i32 {
    profile_package(name.cast(), true, out)
}

unsafe fn identify(input: *const c_void, out: *mut *mut c_void) -> i32 {
    if out.is_null() || input.is_null() || inaccessible(input as usize, 16, false).is_some() {
        return SEC_E_INVALID_PARAMETER;
    }
    let desc = input.cast::<SecBufferDesc>().read_unaligned();
    if desc.ul_version != 0
        || desc.c_buffers > 64
        || desc.c_buffers == 0
        || desc.p_buffers.is_null()
        || inaccessible(desc.p_buffers as usize, 16 * desc.c_buffers as usize, false).is_some()
    {
        return SEC_E_INVALID_TOKEN;
    }
    for i in 0..desc.c_buffers as usize {
        let buffer = desc.p_buffers.add(i).read_unaligned();
        if buffer.buffer_type & 0x0fff_ffff == SECBUFFER_TOKEN
            && buffer.cb_buffer != 0
            && !buffer.pv_buffer.is_null()
        {
            return SEC_E_SECPKG_NOT_FOUND;
        }
    }
    SEC_E_INVALID_TOKEN
}

pub unsafe extern "win64" fn SaslIdentifyPackageA(
    input: *const c_void,
    out: *mut *mut c_void,
) -> i32 {
    identify(input, out)
}

pub unsafe extern "win64" fn SaslIdentifyPackageW(
    input: *const c_void,
    out: *mut *mut c_void,
) -> i32 {
    identify(input, out)
}

unsafe fn sasl_provider(cred: *const c_void, context: *const c_void) -> i32 {
    if context.is_null() && cred.is_null()
        || (!context.is_null() && !valid_handle(context, false))
        || (!cred.is_null() && !valid_handle(cred, true))
    {
        return SEC_E_INVALID_HANDLE;
    }
    // Do not send a TLS ClientHello as a SASL authentication token.
    SEC_E_UNSUPPORTED_FUNCTION
}

pub unsafe extern "win64" fn SaslAcceptSecurityContext(
    cred: *const c_void,
    context: *const c_void,
    _input: *const c_void,
    _flags: u32,
    _repr: u32,
    _new: *mut c_void,
    _out: *mut c_void,
    _attrs: *mut u32,
    _expiry: *mut i64,
) -> i32 {
    sasl_provider(cred, context)
}

pub unsafe extern "win64" fn SaslInitializeSecurityContextA(
    cred: *const c_void,
    context: *const c_void,
    _name: *const u8,
    _flags: u32,
    reserved: u32,
    _repr: u32,
    _in: *const c_void,
    reserved2: u32,
    _new: *mut c_void,
    _out: *mut c_void,
    _attrs: *mut u32,
    _expiry: *mut i64,
) -> i32 {
    if reserved != 0 || reserved2 != 0 {
        return SEC_E_INVALID_PARAMETER;
    }
    sasl_provider(cred, context)
}

pub unsafe extern "win64" fn SaslInitializeSecurityContextW(
    cred: *const c_void,
    context: *const c_void,
    _name: *const u16,
    _flags: u32,
    reserved: u32,
    _repr: u32,
    _in: *const c_void,
    reserved2: u32,
    _new: *mut c_void,
    _out: *mut c_void,
    _attrs: *mut u32,
    _expiry: *mut i64,
) -> i32 {
    if reserved != 0 || reserved2 != 0 {
        return SEC_E_INVALID_PARAMETER;
    }
    sasl_provider(cred, context)
}

pub unsafe extern "win64" fn SaslGetContextOption(
    context: *const c_void,
    _option: u32,
    _value: *mut c_void,
    _size: u32,
    _needed: *mut u32,
) -> i32 {
    sasl_provider(std::ptr::null(), context)
}

pub unsafe extern "win64" fn SaslSetContextOption(
    context: *const c_void,
    _option: u32,
    _value: *const c_void,
    _size: u32,
) -> i32 {
    sasl_provider(std::ptr::null(), context)
}

#[cfg(test)]
mod tests {
    use super::super::{
        AcquireCredentialsHandleA, FreeContextBuffer, FreeCredentialsHandle,
        InitSecurityInterfaceA, InitSecurityInterfaceW, SecurityFunctionTable,
    };
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn installation_requires_valid_input_even_with_an_immutable_directory() {
        unsafe {
            let wide = crate::strings::to_wide_z("Example");
            assert_eq!(AddSecurityPackageA(null(), null()), SEC_E_INVALID_PARAMETER);
            assert_eq!(
                AddSecurityPackageW(wide.as_ptr(), [0u8; 24].as_ptr()),
                SEC_E_INVALID_PARAMETER
            );
            assert_eq!(
                AddSecurityPackageA(b"Example\0".as_ptr(), null()),
                SEC_E_CANNOT_INSTALL
            );
            assert_eq!(
                AddSecurityPackageW(wide.as_ptr(), null()),
                SEC_E_CANNOT_INSTALL
            );
        }
    }

    #[test]
    fn table_routes_optional_methods_and_directory_failures() {
        unsafe {
            let a = InitSecurityInterfaceA()
                .cast::<SecurityFunctionTable>()
                .read_unaligned();
            let w = InitSecurityInterfaceW()
                .cast::<SecurityFunctionTable>()
                .read_unaligned();
            assert_eq!(a.slots[13], MakeSignature as *const () as usize);
            assert_eq!(w.slots[20], ImportSecurityContextW as *const () as usize);
            assert_eq!(a.slots[21], AddCredentialsA as *const () as usize);
            assert_eq!(w.slots[26], SetContextAttributesW as *const () as usize);
            assert_eq!(
                a.slots[30],
                QueryCredentialsAttributesExA as *const () as usize
            );
            let mut qop = 0x12345678;
            assert_eq!(
                VerifySignature(null(), null(), 0, &mut qop),
                SEC_E_INVALID_HANDLE
            );
            assert_eq!(qop, 0x12345678);
            let mut capacity = 5;
            let mut wide = [0x55u16; 5];
            assert_eq!(
                GetComputerObjectNameW(2, wide.as_mut_ptr(), &mut capacity),
                0
            );
            assert_eq!(crate::teb::last_error(), 1351);
            assert_eq!(GetComputerObjectNameA(0, null_mut(), &mut capacity), 0);
            assert_eq!(crate::teb::last_error(), 87);
            assert_eq!(
                TranslateNameA(b"local\0".as_ptr(), 2, 8, null_mut(), &mut capacity),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_NONE_MAPPED);
            assert_eq!(capacity, 5);
            assert_eq!(wide, [0x55; 5]);
            let mut list = null_mut();
            assert_eq!(SaslEnumerateProfilesW(&mut list, &mut capacity), SEC_E_OK);
            assert_eq!(capacity, 0);
            assert_eq!(list.read_unaligned(), 0);
            assert_eq!(FreeContextBuffer(list.cast()), SEC_E_OK);
        }
    }

    #[test]
    fn schannel_credential_name_uses_an_owned_snapshot() {
        unsafe {
            let mut cred = SecHandle::default();
            let handle = (&mut cred as *mut SecHandle).cast();
            let package = b"Schannel\0";
            assert_eq!(
                AcquireCredentialsHandleA(
                    null(),
                    package.as_ptr(),
                    SECPKG_CRED_OUTBOUND,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    handle,
                    null_mut()
                ),
                SEC_E_OK
            );
            let mut name = *b"local display\0";
            let descriptor = name.as_ptr();
            assert_eq!(
                SetCredentialsAttributesA(handle, 1, (&descriptor as *const *const u8).cast(), 8),
                SEC_E_OK
            );
            name.fill(0);
            let mut buffer = [0x5au8; 10];
            let slot = buffer.as_mut_ptr().add(1).cast::<*mut u16>();
            assert_eq!(
                QueryCredentialsAttributesExW(handle, 1, slot.cast(), 7),
                SEC_E_BUFFER_TOO_SMALL
            );
            assert_eq!(buffer, [0x5a; 10]);
            assert_eq!(
                QueryCredentialsAttributesExW(handle, 1, slot.cast(), 8),
                SEC_E_OK
            );
            let ptr = slot.read_unaligned();
            assert_eq!(crate::strings::from_wide(ptr), "local display");
            assert_eq!(FreeContextBuffer(ptr.cast()), SEC_E_OK);
            assert_eq!((buffer[0], buffer[9]), (0x5a, 0x5a));
            assert_eq!(FreeCredentialsHandle(handle), SEC_E_OK);
            assert_eq!(
                QueryCredentialsAttributesExW(handle, 1, slot.cast(), 8),
                SEC_E_INVALID_HANDLE
            );
        }
    }
}
