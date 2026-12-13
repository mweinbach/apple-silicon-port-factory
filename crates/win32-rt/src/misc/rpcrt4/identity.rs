//! RPC binding identity metadata and process-local principal registration.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/rpc_binding.c (Copyright 2001
//! Ove Kåven, TransGaming Technologies, 2003 Mike Hearn, 2004 Filip Navara,
//! 2006 CodeWeavers) and rpc_server.c (Copyright 2001 Ove Kåven,
//! TransGaming Technologies, 2004 Filip Navara, 2006-2008 Robert Shearman
//! for CodeWeavers). LGPL-2.1-or-later.
//!
//! A request for protection is distinct from an established security
//! context. The local transport rejects protected calls. Never obtain
//! credentials, publish a security handle, or substitute a caller token.

use super::binding::Text;
use super::*;
use std::sync::Mutex;

const WINNT: u32 = 10;
const NO_AUTH: i32 = 1746;
const UNKNOWN_SERVICE: i32 = 1747;
const UNKNOWN_LEVEL: i32 = 1748;
const UNKNOWN_AUTHZ: i32 = 1750;
const NO_PRINCIPAL: i32 = 1822;
const INTERNAL_ERROR: i32 = 1766;
type Qos = [u32; 4];

#[derive(Clone)]
pub(super) struct Auth {
    principal: Option<String>,
    level: u32,
    authorization: u32,
    qos: Qos,
}

const CONNECT: u32 = 2;

pub(super) unsafe fn default_level(service: u32, level: *mut u32) -> i32 {
    if !writable_slot(level) {
        return INVALID_ARG;
    }
    let result = match service {
        0 => 1, // RPC_C_AUTHN_NONE, RPC_C_PROTECT_LEVEL_NONE
        WINNT | u32::MAX => CONNECT,
        _ => return UNKNOWN_SERVICE,
    };
    level.write_unaligned(result);
    OK
}

pub(super) unsafe fn wire_id(binding: usize, wire: *mut u8) -> i32 {
    if !writable_slot(wire) {
        return INVALID_ARG;
    }
    // There is no negotiated security context. In particular a client's
    // desired auth settings are not an established SPNEGO wire identity.
    match binding::auth(super::current_or_explicit(binding)) {
        // A server-side handle never carries a client policy. The current
        // local transport does not negotiate a security context on it.
        Err(WRONG_KIND) | Ok(None) => NO_AUTH,
        Err(e) => e,
        Ok(Some(_)) => CANNOT_SUPPORT,
    }
}

pub(super) unsafe fn set<T: Text>(
    id: usize,
    principal: *const T,
    level: u32,
    service: u32,
    identity: usize,
    authorization: u32,
    qos: *const u8,
) -> i32 {
    match binding::is_server(id) {
        Err(e) => return e,
        Ok(true) => return WRONG_KIND,
        Ok(false) => {}
    }
    if level > 6 {
        return UNKNOWN_LEVEL;
    }
    if service == 0 || level == 1 {
        if !qos.is_null() {
            // Do not silently discard a caller's identity tracking policy.
            return CANNOT_SUPPORT;
        }
        return binding::set_auth(id, None);
    }
    if !matches!(service, WINNT | u32::MAX) {
        return if authorization == 0 {
            UNKNOWN_SERVICE
        } else {
            UNKNOWN_AUTHZ
        };
    }
    if identity != 0 {
        // No guest credential material is read or copied.
        return CANNOT_SUPPORT;
    }
    let mut policy = [1, 0, 0, 0];
    if !qos.is_null() {
        if !readable_slot(qos.cast::<Qos>()) {
            return INVALID_ARG;
        }
        policy = qos.cast::<Qos>().read_unaligned();
        if policy[0] != 1 {
            return CANNOT_SUPPORT;
        }
        if policy[1] & !0x1f != 0 || policy[2] > 1 || policy[3] > 4 {
            return INVALID_ARG;
        }
    }
    let principal = if principal.is_null() {
        None
    } else {
        match T::read_text(principal) {
            Ok(name) => Some(name),
            Err(e) => return e,
        }
    };
    // A default level on an explicitly protected binding must never
    // downgrade the pending call to an unauthenticated local invocation.
    binding::set_auth(
        id,
        Some(Auth {
            principal,
            level: if level == 0 { CONNECT } else { level },
            authorization,
            qos: policy,
        }),
    )
}

pub(super) unsafe fn inquire<T: Text>(
    id: usize,
    principal: *mut *mut T,
    level: *mut u32,
    service: *mut u32,
    identity: *mut usize,
    authorization: *mut u32,
    version: u32,
    qos: *mut u8,
) -> i32 {
    let auth = match binding::auth(id) {
        Err(e) => return e,
        Ok(None) => return NO_AUTH,
        Ok(Some(auth)) => auth,
    };
    if !qos.is_null() && version != 1 {
        return CANNOT_SUPPORT;
    }
    if !outputs(&[
        (principal as usize, 8),
        (level as usize, 4),
        (service as usize, 4),
        (identity as usize, 8),
        (authorization as usize, 4),
        (qos as usize, size_of::<Qos>()),
    ]) {
        return INVALID_ARG;
    }
    if !principal.is_null() {
        if let Some(name) = &auth.principal {
            let status = put(principal, &T::encode(name));
            if status != OK {
                return status;
            }
        } else {
            principal.write_unaligned(ptr::null_mut());
        }
    }
    for (slot, value) in [
        (level, auth.level),
        (service, WINNT),
        (authorization, auth.authorization),
    ] {
        if !slot.is_null() {
            slot.write_unaligned(value);
        }
    }
    if !identity.is_null() {
        identity.write_unaligned(0);
    }
    if !qos.is_null() {
        qos.cast::<Qos>().write_unaligned(auth.qos);
    }
    OK
}

pub(super) fn inbound(id: usize, flags: u32) -> i32 {
    if binding::is_server(id) != Ok(true) {
        return INVALID_BINDING;
    }
    if flags & !1 != 0 {
        return INVALID_ARG;
    }
    NO_AUTH
}

pub(super) fn impersonation(id: usize) -> i32 {
    match binding::is_server(id) {
        Err(e) => e,
        Ok(false) => WRONG_KIND,
        Ok(true) => 1765, // RPC_S_NO_CONTEXT_AVAILABLE
    }
}

// The default name uses the same local guest identity as GetUserNameEx.
// Preserve last error across the required-size query.
unsafe fn sam() -> Result<String, i32> {
    use super::super::secur32::GetUserNameExW;
    let saved = crate::teb::last_error();
    let mut units = 0;
    GetUserNameExW(2, ptr::null_mut(), &mut units);
    let mut name = vec![0u16; (units as usize).min(MAX_STRING)];
    let ok = units > 0
        && units as usize <= MAX_STRING
        && GetUserNameExW(2, name.as_mut_ptr(), &mut units) != 0;
    crate::teb::set_last_error(saved);
    if !ok {
        return Err(INTERNAL_ERROR);
    }
    String::from_utf16(&name[..units as usize]).map_err(|_| INTERNAL_ERROR)
}

// Microsoft Learn RpcFreeAuthorizationContext specifies the address of a
// live Authz context. Retire the opaque object in its owning registry first,
// and invalidate the Win64 caller slot only on successful removal.
pub(super) unsafe fn release_context(slot: *mut usize) -> i32 {
    if !readable_slot(slot) || !writable_slot(slot) {
        return INVALID_ARG;
    }
    let context = slot.read_unaligned();
    if context == 0 {
        return INVALID_ARG;
    }
    let saved = crate::teb::last_error();
    let retired = super::super::authz::AuthzFreeContext(context as _);
    crate::teb::set_last_error(saved);
    if retired == 0 {
        return INVALID_ARG;
    }
    slot.write_unaligned(0);
    OK
}

// Formatting only. The caller supplies the public CERT_CONTEXT. Do not
// open a certificate store, build a chain, or claim an authenticated peer.
// Microsoft Learn, RpcCertGeneratePrincipalName and RPC Principal Names.
unsafe fn subject_name(context: usize) -> Result<String, i32> {
    use super::super::wintrust::{extract_dn_attr, CertContext, CertInfo, CryptDataBlob};
    use std::mem::offset_of;
    const EMAIL: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 1];
    const CN: &[u8] = &[0x55, 4, 3];
    if !accessible(context, size_of::<CertContext>(), false)
        || ndr::read::<u32>(context, 0).unwrap_or(0) & 1 == 0
    {
        return Err(INVALID_ARG);
    }
    let info = ndr::read::<usize>(context, offset_of!(CertContext, p_cert_info))
        .map_err(|_| INVALID_ARG)?;
    if !accessible(info, size_of::<CertInfo>(), false) {
        return Err(INVALID_ARG);
    }
    let count = ndr::read::<u32>(info, offset_of!(CertInfo, c_extension))
        .map_err(|_| INVALID_ARG)? as usize;
    if count != 0 {
        let extensions = ndr::read::<usize>(info, offset_of!(CertInfo, rg_extension))
            .map_err(|_| INVALID_ARG)?;
        if count > 1024 || !accessible(extensions, count * 32, false) {
            return Err(INVALID_ARG);
        }
        for i in 0..count {
            let oid = ndr::read::<usize>(extensions, i * 32).map_err(|_| INVALID_ARG)?;
            if oid == 0 {
                return Err(INVALID_ARG);
            }
            let value = binding::bounded::<u8>(oid as _, 256)?;
            if matches!(value.as_slice(), b"2.5.29.17" | b"2.5.29.7") {
                return Err(CANNOT_SUPPORT); // alternate identities require independent selection
            }
        }
    }
    let field = offset_of!(CertInfo, subject);
    let size = ndr::read::<u32>(info, field).map_err(|_| INVALID_ARG)? as usize;
    let address = ndr::read::<usize>(info, field + offset_of!(CryptDataBlob, pb_data))
        .map_err(|_| INVALID_ARG)?;
    if size == 0 {
        return Err(NO_PRINCIPAL);
    }
    if size > MAX_STRING || !accessible(address, size, false) {
        return Err(INVALID_ARG);
    }
    let blob = std::slice::from_raw_parts(address as *const u8, size);
    let value = extract_dn_attr(blob, EMAIL)
        .filter(|v| v.contains('@'))
        .or_else(|| extract_dn_attr(blob, CN))
        .filter(|v| !v.is_empty() && !v.contains('\0'))
        .ok_or(NO_PRINCIPAL)?;
    let name = format!("msstd:{}", value.replace('\\', "\\\\"));
    if name.len() >= MAX_STRING {
        return Err(STRING_TOO_LONG);
    }
    Ok(name)
}

pub(super) unsafe fn certificate_name<T: Text>(
    context: usize,
    flags: u32,
    out: *mut *mut T,
) -> i32 {
    if !writable_slot(out) || flags & !1 != 0 || context == 0 {
        return INVALID_ARG;
    }
    if flags == 1 {
        return CANNOT_SUPPORT; // RPC_C_FULL_CERT_CHAIN (fullsic)
    }
    match subject_name(context) {
        Ok(name) => put(out, &T::encode(&name)),
        Err(e) => e,
    }
}

pub(super) unsafe fn default_name<T: Text>(service: u32, out: *mut *mut T) -> i32 {
    if service != WINNT {
        return UNKNOWN_SERVICE;
    }
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    match sam() {
        Ok(name) => put(out, &T::encode(&name)),
        Err(e) => e,
    }
}

static PRINCIPAL: Mutex<Option<String>> = Mutex::new(None);

pub(super) unsafe fn register<T: Text>(
    name: *const T,
    service: u32,
    get_key: usize,
    arg: usize,
) -> i32 {
    if service != WINNT {
        return UNKNOWN_SERVICE;
    }
    if get_key != 0 || arg != 0 {
        return CANNOT_SUPPORT;
    }
    let name = match if name.is_null() {
        sam()
    } else {
        T::read_text(name)
    } {
        Ok(name) if !name.is_empty() => name,
        Ok(_) => return INVALID_ARG,
        Err(e) => return e,
    };
    *crate::thread::defer_lock(&PRINCIPAL) = Some(name);
    OK
}

pub(super) unsafe fn registered_name<T: Text>(
    binding: usize,
    service: u32,
    out: *mut *mut T,
) -> i32 {
    if service != WINNT {
        return UNKNOWN_SERVICE;
    }
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    if let Err(e) = server::authorize(binding, 1) {
        return e;
    }
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    let name = crate::thread::defer_lock(&PRINCIPAL).clone();
    match name {
        Some(name) => put(out, &T::encode(&name)),
        None => NO_PRINCIPAL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_subject_metadata_uses_mail_then_common_name_and_escapes_backslashes() {
        use crate::misc::wintrust::{CertContext, CertInfo};
        use std::mem::offset_of;
        unsafe {
            let mut context = [0u8; size_of::<CertContext>() + 1];
            let context = context.as_mut_ptr().add(1) as usize;
            let mut info = [0u8; size_of::<CertInfo>() + 1];
            let info = info.as_mut_ptr().add(1) as usize;
            ndr::stub::set(context, 0, 1u32);
            ndr::stub::set(context, offset_of!(CertContext, p_cert_info), info);
            let mut name = [
                0x30u8, 35, 0x31, 10, 0x30, 8, 6, 3, 0x55, 4, 3, 0x0c, 1, b'x', 0x31, 21, 0x30, 19, 6,
                9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 1, 0x16, 6, b'a', b'\\', b'b', b'@', b'x',
                b'y',
            ];
            let subject = offset_of!(CertInfo, subject);
            ndr::stub::set(info, subject, name.len() as u32);
            ndr::stub::set(info, subject + 8, name.as_mut_ptr() as usize);
            assert_eq!(subject_name(context).unwrap(), "msstd:a\\\\b@xy");
            name[34] = b'-';
            assert_eq!(subject_name(context).unwrap(), "msstd:x");
            assert_eq!(name[34], b'-');
            ndr::stub::set(info, subject, 0u32);
            assert_eq!(subject_name(context), Err(NO_PRINCIPAL));
            let mut output = ptr::dangling_mut::<u8>();
            assert_eq!(
                RpcCertGeneratePrincipalNameA(context, 1, &mut output),
                CANNOT_SUPPORT
            );
            assert_eq!(
                RpcCertGeneratePrincipalNameA(context, 4, &mut output),
                INVALID_ARG
            );
            assert_eq!(output, ptr::dangling_mut());
        }
    }

    #[test]
    fn only_live_authz_handles_are_retired_and_cleared() {
        use crate::misc::authz;
        unsafe {
            let mut manager = ptr::null_mut();
            let mut context = ptr::null_mut();
            let sid = [1u8, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
            assert_eq!(
                authz::AuthzInitializeResourceManager(
                    1,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    &mut manager
                ),
                1
            );
            assert_eq!(
                authz::AuthzInitializeContextFromSid(
                    2,
                    sid.as_ptr(),
                    manager,
                    ptr::null(),
                    0,
                    ptr::null_mut(),
                    &mut context
                ),
                1
            );
            let mut buf = [0x93u8; 10];
            let slot = buf.as_mut_ptr().add(1).cast::<usize>();
            slot.write_unaligned(context as usize);
            assert_eq!(RpcFreeAuthorizationContext(slot), OK);
            assert_eq!(slot.read_unaligned(), 0);
            slot.write_unaligned(context as usize);
            let previous = crate::teb::last_error();
            assert_eq!(RpcFreeAuthorizationContext(slot), INVALID_ARG);
            assert_eq!(crate::teb::last_error(), previous);
            assert_eq!(slot.read_unaligned(), context as usize);
            assert_eq!((buf[0], buf[9]), (0x93, 0x93));
            assert_eq!(authz::AuthzFreeResourceManager(manager), 1);
        }
    }

    #[test]
    fn object_and_entry_follow_the_owned_descriptor_and_reject_stale_handles() {
        unsafe {
            let mut a = 0;
            let mut b = 0;
            assert_eq!(
                RpcBindingFromStringBindingA(b"ncalrpc:.[obj]\0".as_ptr(), &mut a),
                OK
            );
            let mut bytes = [0xa5u8; 18];
            let id = bytes.as_mut_ptr().add(1);
            assert_eq!(RpcBindingInqObject(a, id), OK);
            assert_eq!(bytes[1..17], [0u8; 16]);
            let object = [0xcdu8; 16];
            assert_eq!(RpcBindingSetObject(a, object.as_ptr()), OK);
            assert_eq!(RpcBindingSetObject(a, usize::MAX as *const u8), INVALID_ARG);
            assert_eq!(
                binding::render(a).unwrap(),
                "cdcdcdcd-cdcd-cdcd-cdcd-cdcdcdcdcdcd@ncalrpc:.[obj]"
            );
            let entry = crate::strings::to_wide_z("/.:/local/∆");
            assert_eq!(I_RpcNsBindingSetEntryNameW(a, 3, entry.as_ptr()), OK);
            assert_eq!(I_RpcBindingCopy(a, &mut b), OK);
            assert_eq!(RpcBindingSetObject(a, ptr::null()), OK);
            assert_eq!(binding::render(a).unwrap(), "ncalrpc:.[obj]");
            assert_eq!(RpcBindingInqObject(b, id), OK);
            assert_eq!(&bytes[1..17], &object);
            let mut name = ptr::dangling_mut();
            assert_eq!(RpcNsBindingInqEntryNameA(b, 1, &mut name), 1737);
            assert_eq!(name, ptr::dangling_mut());
            assert_eq!(RpcNsBindingInqEntryNameA(b, 0, &mut name), OK);
            assert_eq!(binding::component(name).unwrap(), "/.:/local/∆".as_bytes());
            assert_eq!(RpcStringFreeA(&mut name), OK);
            assert_eq!(RpcBindingInqObject(b, ptr::null_mut()), INVALID_ARG);
            assert_eq!(I_RpcBindingSetAsync(b, 1), INVALID_ARG);
            assert_eq!(I_RpcBindingSetAsync(b, 0), OK);
            let old = b;
            assert_eq!(RpcBindingFree(&mut b), OK);
            assert_eq!(RpcBindingInqObject(old, id), INVALID_BINDING);
            assert_eq!(RpcBindingSetObject(old, ptr::null()), INVALID_BINDING);
            assert_eq!(&bytes[1..17], &object);
            assert_eq!((bytes[0], bytes[17]), (0xa5, 0xa5));
            assert_eq!(RpcBindingFree(&mut a), OK);
        }
    }

    #[test]
    fn protection_metadata_round_trips_without_creating_a_security_context() {
        unsafe {
            let mut a = 0;
            assert_eq!(
                RpcBindingFromStringBindingA(b"ncalrpc:\0".as_ptr(), &mut a),
                OK
            );
            let mut principal = ptr::dangling_mut();
            let null = ptr::null_mut();
            assert_eq!(
                RpcBindingInqAuthInfoW(a, &mut principal, null, null, null.cast(), null),
                NO_AUTH
            );
            assert_eq!(principal, ptr::dangling_mut());
            let mut storage = [0x5a; 18];
            let qos = storage.as_mut_ptr().add(1);
            let policy = [1u32, 0x10, 1, 2];
            qos.cast::<Qos>().write_unaligned(policy);
            assert_eq!(
                RpcBindingSetAuthInfoExA(a, b"principal\0".as_ptr(), 6, WINNT, 0, 1, qos),
                OK
            );
            assert_eq!(
                RpcBindingSetAuthInfoW(a, ptr::null(), 7, WINNT, 0, 0),
                UNKNOWN_LEVEL
            );
            assert_eq!(
                RpcBindingSetAuthInfoA(a, ptr::null(), 2, 600, 0, 0),
                UNKNOWN_SERVICE
            );
            assert_eq!(
                RpcBindingSetAuthInfoW(a, ptr::null(), 2, WINNT, 1, 0),
                CANNOT_SUPPORT
            );
            storage.fill(0x5a);
            let mut level = 0;
            let mut svc = 0;
            let mut authz = 0;
            let mut identity = usize::MAX;
            assert_eq!(
                RpcBindingInqAuthInfoExW(
                    a,
                    &mut principal,
                    &mut level,
                    &mut svc,
                    &mut identity,
                    &mut authz,
                    2,
                    qos
                ),
                CANNOT_SUPPORT
            );
            assert_eq!(
                (principal, level, svc, identity, authz),
                (ptr::dangling_mut(), 0, 0, usize::MAX, 0)
            );
            assert_eq!(storage, [0x5a; 18]);
            assert_eq!(
                RpcBindingInqAuthInfoExW(
                    a,
                    &mut principal,
                    &mut level,
                    &mut svc,
                    &mut identity,
                    &mut authz,
                    1,
                    qos
                ),
                OK
            );
            assert_eq!((level, svc, identity, authz), (6, WINNT, 0, 1));
            assert_eq!(qos.cast::<Qos>().read_unaligned(), policy);
            assert_eq!((storage[0], storage[17]), (0x5a, 0x5a));
            assert_eq!(
                binding::component(principal).unwrap(),
                "principal".encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(RpcStringFreeW(&mut principal), OK);
            assert_eq!(I_RpcBindingInqSecurityContext(a, &mut identity), 1765);
            assert_eq!(RpcImpersonateClient(a), WRONG_KIND);
            assert_eq!(RpcRevertToSelfEx(a), WRONG_KIND);
            assert_eq!(RpcRevertToSelf(), INVALID_BINDING);
            assert_eq!(RpcBindingSetAuthInfoA(a, ptr::null(), 1, WINNT, 0, 1), OK);
            assert_eq!(
                RpcBindingInqAuthInfoW(a, &mut principal, null, null, null.cast(), null),
                NO_AUTH
            );
            assert_eq!(RpcBindingFree(&mut a), OK);
        }
    }

    #[test]
    fn principal_service_validation_precedes_any_output() {
        unsafe {
            let mut name = ptr::dangling_mut();
            assert_eq!(
                RpcServerInqDefaultPrincNameA(0, ptr::null_mut()),
                UNKNOWN_SERVICE
            );
            assert_eq!(
                RpcServerInqDefaultPrincNameW(u32::MAX, &mut name),
                UNKNOWN_SERVICE
            );
            assert_eq!(name, ptr::dangling_mut());
            assert_eq!(
                RpcServerRegisterAuthInfoA(ptr::null(), 600, 0, 0),
                UNKNOWN_SERVICE
            );
            // A filtered native run may have no initialized guest process.
            // Verify both the mapped and the missing-identity contract without
            // replacing another test's global process environment.
            let expected = crate::process::initial_env_vars()
                .into_iter()
                .find(|(key, _)| key.eq_ignore_ascii_case("USERNAME"))
                .map(|(_, user)| user)
                .filter(|user| !user.is_empty());
            let saved = crate::teb::last_error();
            let result = RpcServerInqDefaultPrincNameW(WINNT, &mut name);
            assert_eq!(crate::teb::last_error(), saved);
            if let Some(user) = expected {
                assert_eq!(result, OK);
                let computer = crate::config::app_config().computer_name;
                let principal = format!(r"{computer}\{user}");
                assert_eq!(
                    binding::component(name).unwrap(),
                    principal.encode_utf16().collect::<Vec<_>>()
                );
                assert_eq!(RpcStringFreeW(&mut name), OK);
            } else {
                assert_eq!(result, INTERNAL_ERROR);
                assert_eq!(name, ptr::dangling_mut());
            }
        }
    }
}
