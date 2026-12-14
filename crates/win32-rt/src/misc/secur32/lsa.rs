//! Guest LSA connection and Negotiate metadata. The data set is the single
//! guest process-token session. No host identities or authentication services.
//! Adapted from Wine 12.0-rc2 dlls/secur32/lsa.c and tests/negotiate.c,
//! Copyright 2004 Juan Lang, 2005-2007 Kai Blin, 2012 Hans Leidekker for
//! CodeWeavers, 2017-2018 Dmitry Timoshkov (LGPL-2.1-or-later).

use crate::handles::HandleTable;
use crate::kernel32::memory::{inaccessible, VirtualAlloc, VirtualFree};
use crate::types::HANDLE;
use std::ffi::c_void;
use std::ptr::null_mut;

const INVALID_HANDLE: i32 = 0xc000_0008u32 as i32;
const INVALID_PARAMETER: i32 = 0xc000_000du32 as i32;
const NO_MEMORY: i32 = 0xc000_0017u32 as i32;
const PORT_CONNECTION_REFUSED: i32 = 0xc000_0041u32 as i32;
const NO_LOGON_SERVERS: i32 = 0xc000_005eu32 as i32;
const NO_SUCH_LOGON_SESSION: i32 = 0xc000_005fu32 as i32;
const NOT_SUPPORTED: i32 = 0xc000_00bbu32 as i32;
const NO_SUCH_PACKAGE: i32 = 0xc000_00feu32 as i32;
const NAME_TOO_LONG: i32 = 0xc000_0106u32 as i32;
const NEGOTIATE: u32 = 0;
const SESSION_SIZE: usize = 272;

static CONNECTIONS: HandleTable<()> = HandleTable::new(0x4c53_4100, 4);
static BUFFERS: HandleTable<()> = HandleTable::new(1, 1);

fn output<T>(slot: *mut T) -> bool {
    !slot.is_null() && inaccessible(slot as usize, std::mem::size_of::<T>(), true).is_none()
}

fn readable<T>(ptr: *const T, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, false).is_none()
}

unsafe fn lsa_name<'a>(name: *const u8) -> Result<&'a [u8], i32> {
    if !readable(name, 16) {
        return Err(INVALID_PARAMETER);
    }
    let len = name.cast::<u16>().read_unaligned() as usize;
    let max = name.add(2).cast::<u16>().read_unaligned() as usize;
    let bytes = name.add(8).cast::<*const u8>().read_unaligned();
    if len == 0 || len > max || !readable(bytes, len) {
        return Err(INVALID_PARAMETER);
    }
    Ok(std::slice::from_raw_parts(bytes, len))
}

unsafe fn allocate(size: usize) -> Result<*mut u8, i32> {
    let error = crate::teb::last_error();
    let ptr = VirtualAlloc(null_mut(), size, 0x3000, 4);
    crate::teb::set_last_error(error);
    if ptr.is_null() {
        return Err(NO_MEMORY);
    }
    BUFFERS.insert_at(ptr as usize, ());
    Ok(ptr.cast())
}

pub unsafe extern "win64" fn LsaFreeReturnBuffer(buffer: *mut c_void) -> i32 {
    if BUFFERS.remove(buffer as usize).is_none() {
        return INVALID_PARAMETER;
    }
    let error = crate::teb::last_error();
    let ok = VirtualFree(buffer, 0, 0x8000);
    crate::teb::set_last_error(error);
    if ok == 0 {
        INVALID_PARAMETER
    } else {
        0
    }
}

pub unsafe extern "win64" fn LsaConnectUntrusted(handle: *mut HANDLE) -> i32 {
    if !output(handle) {
        return INVALID_PARAMETER;
    }
    handle.write_unaligned(CONNECTIONS.insert(()) as HANDLE);
    0
}

pub unsafe extern "win64" fn LsaDeregisterLogonProcess(handle: HANDLE) -> i32 {
    if CONNECTIONS.remove(handle as usize).is_some() {
        0
    } else {
        INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn LsaRegisterLogonProcess(
    name: *const u8,
    handle: *mut HANDLE,
    mode: *mut u32,
) -> i32 {
    let Ok(name) = lsa_name(name) else {
        return INVALID_PARAMETER;
    };
    if !output(handle) || !output(mode) {
        return INVALID_PARAMETER;
    }
    if name.len() > 127 {
        return NAME_TOO_LONG;
    }
    // No guest is granted SeTcbPrivilege to open a trusted connection.
    PORT_CONNECTION_REFUSED
}

pub unsafe extern "win64" fn LsaLookupAuthenticationPackage(
    handle: HANDLE,
    name: *const u8,
    package: *mut u32,
) -> i32 {
    if !CONNECTIONS.contains(handle as usize) {
        return INVALID_HANDLE;
    }
    let Ok(name) = lsa_name(name) else {
        return INVALID_PARAMETER;
    };
    if !output(package) {
        return INVALID_PARAMETER;
    }
    if !name.eq_ignore_ascii_case(b"Negotiate") {
        return NO_SUCH_PACKAGE;
    }
    package.write_unaligned(NEGOTIATE);
    0
}

// AuthenticationId (TOKEN_STATISTICS + 8) and TokenSessionId must match
// GetTokenInformation for the same guest pseudo-handle.
pub(crate) unsafe fn session() -> Option<(u64, u32)> {
    let token = -4isize as HANDLE;
    let mut stats = [0u8; 56];
    let mut session_id = 0u32;
    let mut used = 0;
    let error = crate::teb::last_error();
    let ok = crate::advapi32::GetTokenInformation(token, 10, stats.as_mut_ptr(), 56, &mut used)
        != 0
        && used >= 16
        && crate::advapi32::GetTokenInformation(
            token,
            12,
            (&mut session_id as *mut u32).cast(),
            4,
            &mut used,
        ) != 0
        && used == 4;
    crate::teb::set_last_error(error);
    ok.then(|| {
        (
            stats.as_ptr().add(8).cast::<u64>().read_unaligned(),
            session_id,
        )
    })
}

fn guest_names() -> (String, String) {
    let user = crate::process::initial_env_vars()
        .into_iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("USERNAME"))
        .map(|(_, user)| user)
        .unwrap_or_default();
    (user, crate::config::app_config().computer_name)
}

pub unsafe extern "win64" fn LsaEnumerateLogonSessions(
    count: *mut u32,
    list: *mut *mut u64,
) -> i32 {
    if !output(count) || !output(list) {
        return INVALID_PARAMETER;
    }
    let Some((id, _)) = session() else {
        return NO_SUCH_LOGON_SESSION;
    };
    let Ok(ptr) = allocate(8) else {
        return NO_MEMORY;
    };
    ptr.cast::<u64>().write_unaligned(id);
    list.write_unaligned(ptr.cast());
    count.write_unaligned(1);
    0
}

// Both Win64 records embed three counted strings followed by a SID pointer.
// All interior pointers live in one LsaFreeReturnBuffer allocation.
unsafe fn identity_block(
    size: usize,
    names_at: usize,
    sid_field: usize,
    names: [String; 3],
) -> Result<*mut u8, i32> {
    let strings = names.map(|s| s.encode_utf16().collect::<Vec<_>>());
    if strings.iter().any(|s| s.len() > 32766 || s.contains(&0)) {
        return Err(NAME_TOO_LONG);
    }
    let sid = crate::advapi32::token_user_sid();
    let bytes = strings.iter().map(|s| (s.len() + 1) * 2).sum::<usize>();
    let sid_at = (size + bytes + 3) & !3;
    let ptr = allocate(sid_at + sid.len())?;
    let mut dst = ptr.add(size);
    for (i, text) in strings.iter().enumerate() {
        let desc = ptr.add(names_at + 16 * i);
        let len = 2 * text.len();
        desc.cast::<u16>().write_unaligned(len as u16);
        desc.add(2).cast::<u16>().write_unaligned((len + 2) as u16);
        desc.add(8).cast::<*mut u8>().write_unaligned(dst);
        std::ptr::copy_nonoverlapping(text.as_ptr().cast(), dst, len);
        dst = dst.add(len + 2);
    }
    ptr.add(sid_field)
        .cast::<*mut u8>()
        .write_unaligned(ptr.add(sid_at));
    std::ptr::copy_nonoverlapping(sid.as_ptr(), ptr.add(sid_at), sid.len());
    Ok(ptr)
}

pub unsafe extern "win64" fn LsaGetLogonSessionData(
    logon: *const u64,
    out: *mut *mut c_void,
) -> i32 {
    if !readable(logon, 8) || !output(out) {
        return INVALID_PARAMETER;
    }
    let id = logon.read_unaligned();
    let Some((_, session_id)) = session().filter(|(current, _)| *current == id) else {
        return NO_SUCH_LOGON_SESSION;
    };
    let (user, machine) = guest_names();
    let ptr = match identity_block(SESSION_SIZE, 16, 72, [user, machine, "Negotiate".into()]) {
        Ok(ptr) => ptr,
        Err(status) => return status,
    };
    ptr.cast::<u32>().write_unaligned(SESSION_SIZE as u32);
    ptr.add(4).cast::<u64>().write_unaligned(id);
    ptr.add(64).cast::<u32>().write_unaligned(2); // Interactive
    ptr.add(68).cast::<u32>().write_unaligned(session_id);
    out.write_unaligned(ptr.cast());
    0
}

// ntifs.h GetSecurityUserInfo, ntsecpkg.h SECURITY_USER_DATA and the
// Win64 signature in ReactOS dll/win32/secur32/stubs.c. A null LUID
// selects the current guest session. Flags are reserved and ignored.
pub unsafe extern "win64" fn GetSecurityUserInfo(
    logon: *const u64,
    _flags: u32,
    out: *mut *mut c_void,
) -> i32 {
    if !output(out) || (!logon.is_null() && !readable(logon, 8)) {
        return INVALID_PARAMETER;
    }
    let Some((current, _)) = session() else {
        return NO_SUCH_LOGON_SESSION;
    };
    if !logon.is_null() && logon.read_unaligned() != current {
        return NO_SUCH_LOGON_SESSION;
    }
    let (user, machine) = guest_names();
    // The local session has no remote logon server.
    let ptr = match identity_block(56, 0, 48, [user, machine, String::new()]) {
        Ok(ptr) => ptr,
        Err(status) => return status,
    };
    out.write_unaligned(ptr.cast());
    0
}

unsafe fn negotiate(input: *const u8, len: u32) -> Result<(*mut u8, usize), i32> {
    if len < 4 || !readable(input, 4) {
        return Err(INVALID_PARAMETER);
    }
    match input.cast::<u32>().read_unaligned() {
        0 => {
            // NEGOTIATE_PACKAGE_PREFIXES. Schannel is the only SSP and
            // does not register a negotiation prefix.
            let result = allocate(16)?;
            result.add(8).cast::<u32>().write_unaligned(16);
            Ok((result, 16))
        }
        1 => {
            if len < 12 || !readable(input, 12) {
                return Err(INVALID_PARAMETER);
            }
            let id = input.add(4).cast::<u64>().read_unaligned();
            if !session().is_some_and(|(actual, _)| actual == id) {
                return Err(NO_SUCH_LOGON_SESSION);
            }
            let (user, machine) = guest_names();
            if user.is_empty()
                || machine.is_empty()
                || user.contains('\0')
                || machine.contains('\0')
            {
                return Err(NO_SUCH_LOGON_SESSION);
            }
            let name = format!(r"{machine}\{user}")
                .encode_utf16()
                .collect::<Vec<_>>();
            if name.len() > 32766 {
                return Err(NAME_TOO_LONG);
            }
            let bytes = 16 + (name.len() + 1) * 2;
            let ptr = allocate(bytes)?;
            ptr.cast::<u32>().write_unaligned(1);
            ptr.add(8).cast::<*mut u8>().write_unaligned(ptr.add(16));
            std::ptr::copy_nonoverlapping(name.as_ptr().cast(), ptr.add(16), name.len() * 2);
            Ok((ptr, bytes))
        }
        _ => Err(NOT_SUPPORTED),
    }
}

pub unsafe extern "win64" fn LsaCallAuthenticationPackage(
    handle: HANDLE,
    package: u32,
    input: *const c_void,
    len: u32,
    out: *mut *mut c_void,
    used: *mut u32,
    protocol: *mut i32,
) -> i32 {
    if !CONNECTIONS.contains(handle as usize) {
        return INVALID_HANDLE;
    }
    let (a, b, c) = (output(out), output(used), output(protocol));
    if a {
        out.write_unaligned(null_mut());
    }
    if b {
        used.write_unaligned(0);
    }
    if c {
        protocol.write_unaligned(0);
    }
    if package != NEGOTIATE {
        return NO_SUCH_PACKAGE;
    }
    if !a || !b || !c || input.is_null() || len < 4 {
        return INVALID_PARAMETER;
    }
    match negotiate(input.cast(), len) {
        Ok((ptr, size)) => {
            out.write_unaligned(ptr.cast());
            used.write_unaligned(size as u32);
        }
        Err(status) => protocol.write_unaligned(status),
    }
    0
}

pub unsafe extern "win64" fn LsaLogonUser(
    handle: HANDLE,
    origin: *const u8,
    kind: u32,
    package: u32,
    auth: *const c_void,
    auth_len: u32,
    groups: *const c_void,
    source: *const c_void,
    profile: *mut *mut c_void,
    profile_len: *mut u32,
    logon: *mut u64,
    token: *mut HANDLE,
    quotas: *mut c_void,
    substatus: *mut i32,
) -> i32 {
    if !CONNECTIONS.contains(handle as usize) {
        return INVALID_HANDLE;
    }
    if package != NEGOTIATE {
        return NO_SUCH_PACKAGE;
    }
    if lsa_name(origin).is_err()
        || !(2..=13).contains(&kind)
        || source.is_null()
        || auth.is_null()
        || auth_len == 0
        || !output(profile)
        || !output(profile_len)
        || !output(logon)
        || !output(token)
        || quotas.is_null()
        || !output(substatus)
    {
        return INVALID_PARAMETER;
    }
    // An untrusted caller may not submit extra groups. Never inspect
    // authentication material or create a token without a logon service.
    if !groups.is_null() {
        return 0xc000_0061u32 as i32;
    } // STATUS_PRIVILEGE_NOT_HELD
    log::warn!("LsaLogonUser: no guest logon servers (STATUS_NO_LOGON_SERVERS)");
    NO_LOGON_SERVERS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_negotiation_status_and_buffer_lifetimes() {
        unsafe {
            let mut handle = null_mut();
            assert_eq!(LsaConnectUntrusted(&mut handle), 0);
            let mut name = [0u8; 17];
            let ptr = name.as_mut_ptr().add(1);
            ptr.cast::<u16>().write_unaligned(9);
            ptr.add(2).cast::<u16>().write_unaligned(9);
            ptr.add(8)
                .cast::<*const u8>()
                .write_unaligned(b"nEGotiate!".as_ptr());
            let mut package = u32::MAX;
            assert_eq!(LsaLookupAuthenticationPackage(handle, ptr, &mut package), 0);
            assert_eq!(package, NEGOTIATE);
            ptr.cast::<u16>().write_unaligned(10);
            assert_eq!(
                LsaLookupAuthenticationPackage(handle, ptr, &mut package),
                INVALID_PARAMETER
            );
            ptr.cast::<u16>().write_unaligned(8);
            assert_eq!(
                LsaLookupAuthenticationPackage(handle, ptr, &mut package),
                NO_SUCH_PACKAGE
            );
            let mut out = 12usize as *mut c_void;
            let mut len = 123;
            let mut status = 123;
            assert_eq!(
                LsaCallAuthenticationPackage(
                    handle,
                    0,
                    null_mut(),
                    0,
                    null_mut(),
                    &mut len,
                    &mut status
                ),
                INVALID_PARAMETER
            );
            assert_eq!((len, status), (0, 0));
            let req = [1u32, u32::MAX, u32::MAX];
            assert_eq!(
                LsaCallAuthenticationPackage(
                    handle,
                    0,
                    req.as_ptr().cast(),
                    12,
                    &mut out,
                    &mut len,
                    &mut status
                ),
                0
            );
            assert_eq!((out, len, status), (null_mut(), 0, NO_SUCH_LOGON_SESSION));
            let prefixes = 0u32;
            assert_eq!(
                LsaCallAuthenticationPackage(
                    handle,
                    0,
                    (&prefixes as *const u32).cast(),
                    4,
                    &mut out,
                    &mut len,
                    &mut status
                ),
                0
            );
            assert_eq!((len, status), (16, 0));
            assert_eq!(out.cast::<u32>().add(1).read_unaligned(), 0);
            assert_eq!(LsaFreeReturnBuffer(out), 0);
            assert_eq!(LsaFreeReturnBuffer(out), INVALID_PARAMETER);
            assert_eq!(LsaDeregisterLogonProcess(handle), 0);
            assert_eq!(LsaDeregisterLogonProcess(handle), INVALID_HANDLE);
            assert_eq!(
                LsaLookupAuthenticationPackage(handle, ptr, &mut package),
                INVALID_HANDLE
            );
        }
    }

    #[test]
    fn untrusted_connection_never_publishes_a_token_or_profile() {
        unsafe {
            let mut handle = null_mut();
            assert_eq!(LsaConnectUntrusted(&mut handle), 0);
            let origin = [0x0001_0001usize, b"x".as_ptr() as usize];
            let source = [0u8; 16];
            let mut profile = 1usize as *mut c_void;
            let mut token = 2usize as HANDLE;
            let mut len = 3;
            let mut logon = 4;
            let mut quotas = [5u64; 6];
            let mut substatus = 6;
            for (groups, expected) in [
                (source.as_ptr().cast(), 0xc000_0061u32 as i32),
                (std::ptr::null(), NO_LOGON_SERVERS),
            ] {
                assert_eq!(
                    LsaLogonUser(
                        handle,
                        origin.as_ptr().cast(),
                        2,
                        NEGOTIATE,
                        source.as_ptr().cast(),
                        1,
                        groups,
                        source.as_ptr().cast(),
                        &mut profile,
                        &mut len,
                        &mut logon,
                        &mut token,
                        quotas.as_mut_ptr().cast(),
                        &mut substatus,
                    ),
                    expected
                );
                assert_eq!((profile as usize, token as usize, len, logon), (1, 2, 3, 4));
                assert_eq!((quotas, substatus), ([5; 6], 6));
            }
            assert_eq!(LsaDeregisterLogonProcess(handle), 0);
        }
    }

    #[test]
    fn token_session_id_and_unaligned_luid_match() {
        unsafe {
            let mut count = 0;
            let mut ids = null_mut();
            assert_eq!(LsaEnumerateLogonSessions(&mut count, &mut ids), 0);
            assert_eq!(count, 1);
            let id = ids.read_unaligned();
            assert_eq!(LsaFreeReturnBuffer(ids.cast()), 0);
            let mut unaligned = [0u8; 9];
            let luid = unaligned.as_mut_ptr().add(1).cast::<u64>();
            luid.write_unaligned(id);
            let mut data = null_mut();
            assert_eq!(LsaGetLogonSessionData(luid, &mut data), 0);
            let ptr = data.cast::<u8>();
            assert_eq!(ptr.cast::<u32>().read_unaligned(), SESSION_SIZE as u32);
            assert_eq!(ptr.add(4).cast::<u64>().read_unaligned(), id);
            assert_eq!(ptr.add(48).cast::<u16>().read_unaligned(), 18);
            let package = ptr.add(56).cast::<*const u16>().read_unaligned();
            assert_eq!(crate::strings::from_wide(package), "Negotiate");
            let mut raw = [0xabu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(GetSecurityUserInfo(luid, 0, out), 0);
            let user = out.read_unaligned().cast::<u8>();
            assert_eq!((raw[0], raw[9]), (0xab, 0xab));
            assert_eq!(
                user.cast::<u16>().read_unaligned(),
                ptr.add(16).cast::<u16>().read_unaligned()
            );
            let sid = user.add(48).cast::<*const u8>().read_unaligned();
            let expected = crate::advapi32::token_user_sid();
            assert_eq!(std::slice::from_raw_parts(sid, expected.len()), expected);
            assert_eq!(LsaFreeReturnBuffer(user.cast()), 0);
            assert_eq!(LsaFreeReturnBuffer(data), 0);
            luid.write_unaligned(!id);
            let old = data;
            assert_eq!(
                GetSecurityUserInfo(luid, 0, &mut data),
                NO_SUCH_LOGON_SESSION
            );
            assert_eq!(GetSecurityUserInfo(luid, 0, null_mut()), INVALID_PARAMETER);
            assert_eq!(
                LsaGetLogonSessionData(luid, &mut data),
                NO_SUCH_LOGON_SESSION
            );
            assert_eq!(data, old);
        }
    }
}
