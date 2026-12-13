//! WinLDAP option dispatch and diagnostics. Adapted from Wine 12.0-rc2
//! dlls/wldap32/{option.c,error.c,winldap_private.h} and include/winldap.h.
//! Copyright 2005 Hans Leidekker. Tests also reference dlls/wldap32/tests/parse.c,
//! Copyright 2008 Hans Leidekker for CodeWeavers and 2020 Dmitry Timoshkov.
//! LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::*;

const LDAP_OPT_API_INFO: i32 = 0x00;
const LDAP_OPT_REFERRAL_HOP_LIMIT: i32 = 0x10;
const LDAP_OPT_SERVER_CONTROLS: i32 = 0x12;
const LDAP_OPT_CLIENT_CONTROLS: i32 = 0x13;
const LDAP_OPT_API_FEATURE_INFO: i32 = 0x15;
const LDAP_OPT_HOST_NAME: i32 = 0x30;
const LDAP_OPT_ERROR_NUMBER: i32 = 0x31;
const LDAP_OPT_ERROR_STRING: i32 = 0x32;
const LDAP_OPT_SERVER_ERROR: i32 = 0x33;
const LDAP_OPT_AUTO_RECONNECT: i32 = 0x91;
const LDAP_OPT_SIGN: i32 = 0x95;
const LDAP_OPT_ENCRYPT: i32 = 0x96;
const LDAP_OPT_ROOTDSE_CACHE: i32 = 0x9a;

// Win64 LDAPAPIInfoA/W and LDAPAPIFeatureInfoA/W. Only the version and,
// for feature queries, the name are initialized on entry.
#[repr(C)]
struct ApiInfo<T> {
    info_version: i32,
    api_version: i32,
    protocol_version: i32,
    extensions: *mut *mut T,
    vendor_name: *mut T,
    vendor_version: i32,
}

#[repr(C)]
struct FeatureInfo<T> {
    info_version: i32,
    name: *const T,
    version: i32,
}

const _: () = {
    assert!(std::mem::size_of::<ApiInfo<u8>>() == 40);
    assert!(std::mem::offset_of!(ApiInfo<u16>, extensions) == 16);
    assert!(std::mem::offset_of!(ApiInfo<u8>, vendor_version) == 32);
    assert!(std::mem::size_of::<FeatureInfo<u16>>() == 24);
    assert!(std::mem::offset_of!(FeatureInfo<u8>, name) == 8);
};

unsafe fn input<V: Copy>(value: *const c_void) -> Result<V, u32> {
    let p = value.cast::<V>();
    if !guest_span(p, 1, false) {
        return Err(LDAP_PARAM_ERROR);
    }
    Ok(p.read_unaligned())
}

unsafe fn output<V>(value: *mut c_void) -> Result<*mut V, u32> {
    let p = value.cast::<V>();
    guest_span(p, 1, true).then_some(p).ok_or(LDAP_PARAM_ERROR)
}

unsafe fn api_info<T>(value: *mut c_void) -> Result<(), u32> {
    let info = output::<ApiInfo<T>>(value)?;
    if input::<i32>(value)? != 1 {
        return Err(LDAP_PARAM_ERROR);
    }
    // Windows SDK winldap.h defines the API and vendor constants separately
    // from the negotiated session protocol. No optional API extensions are
    // advertised and the vendor string belongs to the caller.
    let vendor = alloc_text::<T>("Microsoft Corporation.");
    if vendor.is_null() {
        return Err(LDAP_NO_MEMORY);
    }
    ptr::addr_of_mut!((*info).api_version).write_unaligned(2004);
    ptr::addr_of_mut!((*info).protocol_version).write_unaligned(3);
    ptr::addr_of_mut!((*info).extensions).write_unaligned(ptr::null_mut());
    ptr::addr_of_mut!((*info).vendor_name).write_unaligned(vendor);
    ptr::addr_of_mut!((*info).vendor_version).write_unaligned(510);
    Ok(())
}

unsafe fn feature_info<T: Copy>(value: *mut c_void) -> Result<(), u32> {
    let info = value.cast::<FeatureInfo<T>>();
    if !guest_span(info, 1, false) || input::<i32>(value)? != 1 {
        return Err(LDAP_PARAM_ERROR);
    }
    let name = ptr::addr_of!((*info).name).read_unaligned();
    if name.is_null() || read_text(name)?.is_empty() {
        return Err(LDAP_PARAM_ERROR);
    }
    // Consistent with the empty extension list in LDAP_OPT_API_INFO.
    Err(LDAP_NOT_SUPPORTED)
}

fn option_error(option: i32) -> u32 {
    match option {
        // Descriptor, client controls and unsupported error options.
        0x01 | LDAP_OPT_CLIENT_CONTROLS | 0x32..=0x34
        // Ping, DNS, credentials, transport, referral and certificate callbacks.
        | 0x36..=0x38 | 0x3b | 0x3d..=0x3f | 0x41 | 0x43..=0x46
        | 0x70 | 0x80..=0x81 | 0x92..=0x94 | 0x97..=0x99 => LDAP_NOT_SUPPORTED,
        // Wine also returns LOCAL_ERROR for obsolete cache and rebind hooks.
        _ => LDAP_LOCAL_ERROR,
    }
}

unsafe fn get_option<T: Copy>(ld: usize, option: i32, value: *mut c_void) -> Result<(), u32> {
    if value.is_null() {
        return Err(LDAP_PARAM_ERROR);
    }
    let owner = session(ld).ok_or(LDAP_PARAM_ERROR)?;
    let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
    if state.closed {
        return Err(LDAP_PARAM_ERROR);
    }
    let scalar = match option {
        LDAP_OPT_PROTOCOL_VERSION => state.protocol_version,
        LDAP_OPT_SIZELIMIT => state.size_limit,
        LDAP_OPT_TIMELIMIT => state.time_limit,
        LDAP_OPT_DEREF => state.deref_aliases,
        LDAP_OPT_REFERRAL_HOP_LIMIT => state.referral_hops,
        LDAP_OPT_SEND_TIMEOUT => state.send_timeout,
        LDAP_OPT_ERROR_NUMBER => state.error,
        LDAP_OPT_SSL => u32::from(state.transport == Transport::Secure || state.tls_active()),
        LDAP_OPT_TCP_KEEPALIVE => u32::from(state.tcp_keepalive),
        LDAP_OPT_REFERRALS
        | LDAP_OPT_AUTO_RECONNECT
        | LDAP_OPT_SIGN
        | LDAP_OPT_ENCRYPT
        | LDAP_OPT_ROOTDSE_CACHE => 0,
        LDAP_OPT_API_INFO => return api_info::<T>(value),
        LDAP_OPT_API_FEATURE_INFO => return feature_info::<T>(value),
        LDAP_OPT_HOST_NAME => {
            let out = output::<*mut T>(value)?;
            out.write_unaligned(state.host_option::<T>()?);
            return Ok(());
        }
        LDAP_OPT_ERROR_STRING => {
            // Microsoft ldap_get_option returns a static error-table entry
            // here. The server's separate diagnostic can contain useful
            // information even when the local error number changes.
            let out = output::<*const T>(value)?;
            let text = match std::mem::size_of::<T>() {
                1 => ldap_err2stringA(state.error).cast(),
                2 => ldap_err2stringW(state.error).cast(),
                _ => return Err(LDAP_PARAM_ERROR),
            };
            out.write_unaligned(text);
            return Ok(());
        }
        LDAP_OPT_SERVER_ERROR => {
            let out = output::<*mut T>(value)?;
            let copy = if state.diagnostic.is_empty() {
                ptr::null_mut()
            } else {
                let p = alloc_text::<T>(&state.diagnostic);
                if p.is_null() {
                    return Err(LDAP_NO_MEMORY);
                }
                p
            };
            out.write_unaligned(copy);
            return Ok(());
        }
        LDAP_OPT_SERVER_CONTROLS => {
            // The option returns a new, independently releasable LDAPControl**.
            let out = output::<*mut *mut LdapControl<T>>(value)?;
            let controls = alloc_controls::<T>(&state.server_controls);
            if !state.server_controls.is_empty() && controls.is_null() {
                return Err(LDAP_NO_MEMORY);
            }
            out.write_unaligned(controls);
            return Ok(());
        }
        LDAP_OPT_NETWORK_TIMEOUT => {
            // Existing OpenLDAP extension. Its getter takes a timeval** while
            // the setter consumes a timeval* with two Windows LONG fields.
            let out = output::<*mut LdapTimeval>(value)?;
            let tv_sec = i32::try_from(state.io_timeout.as_secs()).map_err(|_| LDAP_LOCAL_ERROR)?;
            let tv =
                crate::heap::alloc(std::mem::size_of::<LdapTimeval>(), false).cast::<LdapTimeval>();
            if tv.is_null() {
                return Err(LDAP_NO_MEMORY);
            }
            tv.write_unaligned(LdapTimeval {
                tv_sec,
                tv_usec: state.io_timeout.subsec_micros() as i32,
            });
            out.write_unaligned(tv);
            return Ok(());
        }
        _ => return Err(option_error(option)),
    };
    output::<u32>(value)?.write_unaligned(scalar);
    Ok(())
}

// Apply the same policy to a new connection and to a live option change.
pub(super) fn apply_keepalive(stream: &TcpStream, enabled: bool) -> Result<(), u32> {
    use std::os::fd::AsRawFd;

    let flag = libc::c_int::from(enabled);
    let result = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_KEEPALIVE,
            ptr::from_ref(&flag).cast(),
            std::mem::size_of_val(&flag) as libc::socklen_t,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(LDAP_LOCAL_ERROR)
    }
}

unsafe fn set_flag(state: &mut LdapSession, option: i32, value: *const c_void) -> Result<(), u32> {
    // LDAP_OPT_ON and LDAP_OPT_OFF are pointer-sized constants. WinLDAP also
    // accepts a pointer to a ULONG and referral masks in either representation.
    let flag = match value as usize {
        0 | 1 | 0x20 | 0x40 | 0x60 => value as usize as u32,
        _ => input::<u32>(value)?,
    };
    match flag {
        1 if option == LDAP_OPT_TCP_KEEPALIVE && state.transport == Transport::Connectionless => {
            Err(LDAP_NOT_SUPPORTED)
        }
        0 | 1 if option == LDAP_OPT_TCP_KEEPALIVE => {
            if let Some(stream) = state.stream.as_ref() {
                apply_keepalive(stream.tcp(), flag != 0)?;
            }
            state.tcp_keepalive = flag != 0;
            Ok(())
        }
        0 if option == LDAP_OPT_SSL
            && (state.transport == Transport::Secure || state.tls_required) =>
        {
            Err(LDAP_NOT_SUPPORTED)
        }
        0 => Ok(()),
        // The client does not currently perform these operations. In particular,
        // never agree to enable security and then use a plaintext connection.
        1 => Err(LDAP_NOT_SUPPORTED),
        0x20 | 0x40 | 0x60 if option == LDAP_OPT_REFERRALS => Err(LDAP_NOT_SUPPORTED),
        _ => Err(LDAP_PARAM_ERROR),
    }
}

fn set_host(state: &mut LdapSession, raw: String) -> Result<(), u32> {
    if state.stream.is_some() {
        return Err(LDAP_UNWILLING_TO_PERFORM);
    }
    let (host, port) = state.transport.endpoint(&raw, state.port)?;
    state.replace_host(Some(raw))?;
    state.host = host;
    state.port = port;
    Ok(())
}

unsafe fn set_option<T: Copy>(ld: usize, option: i32, value: *const c_void) -> Result<(), u32> {
    let owner = session(ld).ok_or(LDAP_PARAM_ERROR)?;
    let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
    if state.closed {
        return Err(LDAP_PARAM_ERROR);
    }
    match option {
        LDAP_OPT_PROTOCOL_VERSION => {
            let version = input::<u32>(value)?;
            if !matches!(version, 2 | 3) {
                return Err(LDAP_PARAM_ERROR);
            }
            state.protocol_version = version;
        }
        LDAP_OPT_SIZELIMIT | LDAP_OPT_TIMELIMIT => {
            // RFC 4511 SearchRequest limits are INTEGER (0 .. maxInt).
            let limit = u32::try_from(input::<i32>(value)?).map_err(|_| LDAP_PARAM_ERROR)?;
            if option == LDAP_OPT_SIZELIMIT {
                state.size_limit = limit;
            } else {
                state.time_limit = limit;
            }
        }
        LDAP_OPT_DEREF => {
            let mode = input::<u32>(value)?;
            if mode > 3 {
                return Err(LDAP_PARAM_ERROR);
            }
            state.deref_aliases = mode;
        }
        LDAP_OPT_REFERRAL_HOP_LIMIT => state.referral_hops = input(value)?,
        LDAP_OPT_SEND_TIMEOUT => state.send_timeout = input(value)?,
        LDAP_OPT_NETWORK_TIMEOUT => {
            let timeout = read_timeout(value.cast())?
                .filter(|t| !t.is_zero())
                .ok_or(LDAP_PARAM_ERROR)?;
            state.io_timeout = timeout;
        }
        LDAP_OPT_ERROR_NUMBER => state.error = input(value)?,
        LDAP_OPT_HOST_NAME => {
            let p = input::<*const T>(value)?;
            if p.is_null() {
                return Err(LDAP_PARAM_ERROR);
            }
            set_host(&mut state, read_text(p)?)?;
        }
        LDAP_OPT_SERVER_CONTROLS => state.server_controls = read_controls::<T>(value.cast())?,
        LDAP_OPT_SSL
        | LDAP_OPT_REFERRALS
        | LDAP_OPT_AUTO_RECONNECT
        | LDAP_OPT_TCP_KEEPALIVE
        | LDAP_OPT_SIGN
        | LDAP_OPT_ENCRYPT
        | LDAP_OPT_ROOTDSE_CACHE => {
            set_flag(&mut state, option, value)?;
        }
        LDAP_OPT_API_INFO | LDAP_OPT_API_FEATURE_INFO => return Err(LDAP_UNWILLING_TO_PERFORM),
        _ => return Err(option_error(option)),
    }
    state.publish();
    Ok(())
}

// Accessing an option must not erase the session result an application is
// trying to inspect through LDAP_OPT_ERROR_NUMBER or ldap_perror.
pub unsafe extern "win64" fn ldap_get_optionA(ld: usize, option: i32, value: *mut c_void) -> u32 {
    get_option::<u8>(ld, option, value)
        .err()
        .unwrap_or(LDAP_SUCCESS)
}

pub unsafe extern "win64" fn ldap_get_optionW(ld: usize, option: i32, value: *mut c_void) -> u32 {
    get_option::<u16>(ld, option, value)
        .err()
        .unwrap_or(LDAP_SUCCESS)
}

pub unsafe extern "win64" fn ldap_set_optionA(ld: usize, option: i32, value: *const c_void) -> u32 {
    set_option::<u8>(ld, option, value)
        .err()
        .unwrap_or(LDAP_SUCCESS)
}

pub unsafe extern "win64" fn ldap_set_optionW(ld: usize, option: i32, value: *const c_void) -> u32 {
    set_option::<u16>(ld, option, value)
        .err()
        .unwrap_or(LDAP_SUCCESS)
}

// Wine's public wrapper only traces. Use the LDAP diagnostic convention
// (see libs/ldap/libldap/error.c) with WinLDAP error strings and guest stderr.
unsafe fn diagnostic(ld: usize, msg: LPCSTR) -> Option<Vec<u8>> {
    let owner = session(ld)?;
    let state = owner.lock().unwrap_or_else(|e| e.into_inner());
    if state.closed {
        return None;
    }
    let code = state.error;
    let mut line = if msg.is_null() {
        b"ldap_perror".to_vec()
    } else {
        guest_cstr(msg)?.to_vec()
    };
    line.extend_from_slice(b": ");
    line.extend_from_slice(ldap_error_text(code).to_bytes());
    line.extend_from_slice(format!(" ({code})\n").as_bytes());
    if !state.matched.is_empty() {
        line.extend_from_slice(b"\tmatched DN: ");
        line.extend_from_slice(state.matched.as_bytes());
        line.push(b'\n');
    }
    if !state.diagnostic.is_empty() {
        line.extend_from_slice(b"\tadditional info: ");
        line.extend_from_slice(state.diagnostic.as_bytes());
        line.push(b'\n');
    }
    Some(line)
}

pub unsafe extern "win64" fn ldap_perror(ld: usize, msg: LPCSTR) {
    let Some(line) = diagnostic(ld, msg) else {
        return;
    };
    let saved = crate::teb::last_error();
    let stream = crate::ucrt::stdio::__acrt_iob_func(2);
    crate::ucrt::stdio::write_stream_bytes(stream.cast(), &line);
    crate::ucrt::stdio::fflush(stream);
    crate::teb::set_last_error(saved);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(8))]
    struct Buffer([u8; 64]);

    impl Buffer {
        fn slot(&mut self) -> *mut c_void {
            self.0.as_mut_ptr().wrapping_add(1).cast()
        }
    }

    #[test]
    fn option_names_and_slots_resolve_to_typed_handlers() {
        type Getter = unsafe extern "win64" fn(usize, i32, *mut c_void) -> u32;
        type Setter = unsafe extern "win64" fn(usize, i32, *const c_void) -> u32;
        type Perror = unsafe extern "win64" fn(usize, LPCSTR);
        for (ordinal, name, address) in [
            (
                12,
                "ldap_get_optionW",
                ldap_get_optionW as Getter as *const (),
            ),
            (
                14,
                "ldap_set_optionW",
                ldap_set_optionW as Setter as *const (),
            ),
            (82, "ldap_perror", ldap_perror as Perror as *const ()),
            (
                136,
                "ldap_get_option",
                ldap_get_optionA as Getter as *const (),
            ),
            (
                137,
                "ldap_get_optionA",
                ldap_get_optionA as Getter as *const (),
            ),
            (
                211,
                "ldap_set_option",
                ldap_set_optionA as Setter as *const (),
            ),
            (
                212,
                "ldap_set_optionA",
                ldap_set_optionA as Setter as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("wldap32.dll", name), Some(address), "{name}");
            assert_eq!(crate::lookup_ordinal("wldap32.dll", ordinal), Some(address));
        }
    }

    #[test]
    fn shared_scalars_are_independent_and_invalid_writes_are_atomic() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut buf = Buffer([0xcd; 64]);
            let p = buf.slot();
            assert_eq!(
                ldap_get_optionW(ld, LDAP_OPT_PROTOCOL_VERSION, p),
                LDAP_SUCCESS
            );
            assert_eq!(p.cast::<u32>().read_unaligned(), 3);
            assert_eq!(
                ldap_get_optionA(ld, LDAP_OPT_REFERRAL_HOP_LIMIT, p),
                LDAP_SUCCESS
            );
            assert_eq!(p.cast::<u32>().read_unaligned(), 32);
            let fields = [
                (LDAP_OPT_PROTOCOL_VERSION, 2u32),
                (LDAP_OPT_REFERRAL_HOP_LIMIT, 0),
                (LDAP_OPT_DEREF, 3),
                (LDAP_OPT_SIZELIMIT, 127),
                (LDAP_OPT_TIMELIMIT, 7),
                (LDAP_OPT_SEND_TIMEOUT, 23),
                (LDAP_OPT_ERROR_NUMBER, LDAP_FILTER_ERROR),
            ];
            for (key, n) in fields {
                p.cast::<u32>().write_unaligned(n);
                assert_eq!(ldap_set_optionA(ld, key, p), LDAP_SUCCESS);
                assert_eq!(ldap_set_optionW(ld, key, ptr::null()), LDAP_PARAM_ERROR);
            }
            for key in [
                LDAP_OPT_PROTOCOL_VERSION,
                LDAP_OPT_DEREF,
                LDAP_OPT_SIZELIMIT,
                LDAP_OPT_TIMELIMIT,
            ] {
                p.cast::<u32>().write_unaligned(u32::MAX);
                assert_eq!(ldap_set_optionW(ld, key, p), LDAP_PARAM_ERROR);
            }
            for (key, n) in fields {
                assert_eq!(ldap_get_optionW(ld, key, p), LDAP_SUCCESS);
                assert_eq!(p.cast::<u32>().read_unaligned(), n);
            }
            assert_eq!(
                diagnostic(ld, c"query".as_ptr().cast()).unwrap(),
                b"query: Filter Error (87)\n"
            );
            assert_eq!(buf.0[0], 0xcd);
            assert!(buf.0[5..].iter().all(|&v| v == 0xcd));
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            assert_eq!(ldap_get_optionA(ld, LDAP_OPT_DEREF, p), LDAP_PARAM_ERROR);
            assert_eq!(ldap_set_optionA(ld, LDAP_OPT_DEREF, p), LDAP_PARAM_ERROR);
            assert!(diagnostic(ld, ptr::null()).is_none());
        }
    }

    #[test]
    fn invalid_inputs_and_unsupported_features_do_not_claim_success() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut buf = Buffer([0xcd; 64]);
            let p = buf.slot();
            let one = 1usize as *const c_void;
            assert_eq!(ldap_get_optionA(0, LDAP_OPT_DEREF, p), LDAP_PARAM_ERROR);
            assert_eq!(
                ldap_get_optionA(ld, LDAP_OPT_DEREF, ptr::null_mut()),
                LDAP_PARAM_ERROR
            );
            assert_eq!(ldap_set_optionA(ld, LDAP_OPT_DEREF, one), LDAP_PARAM_ERROR);
            assert_eq!(
                ldap_get_optionW(ld, LDAP_OPT_HOST_NAME, one.cast_mut()),
                LDAP_PARAM_ERROR
            );
            for (key, expected) in [
                (-1, LDAP_LOCAL_ERROR),
                (0x09, LDAP_LOCAL_ERROR),
                (LDAP_OPT_CLIENT_CONTROLS, LDAP_NOT_SUPPORTED),
                (0x81, LDAP_NOT_SUPPORTED),
            ] {
                assert_eq!(ldap_get_optionA(ld, key, p), expected);
                assert_eq!(ldap_set_optionW(ld, key, p), expected);
            }
            assert_eq!(buf.0, [0xcd; 64]);
            let short = crate::heap::alloc(3, true);
            assert!(!short.is_null());
            assert_eq!(
                ldap_get_optionA(ld, LDAP_OPT_PROTOCOL_VERSION, short),
                LDAP_PARAM_ERROR
            );
            assert_eq!(
                ldap_set_optionW(ld, LDAP_OPT_DEREF, short),
                LDAP_PARAM_ERROR
            );
            assert_eq!(short.cast::<[u8; 3]>().read_unaligned(), [0; 3]);
            crate::heap::free(short);
            for key in [
                LDAP_OPT_SSL,
                LDAP_OPT_AUTO_RECONNECT,
                LDAP_OPT_REFERRALS,
                LDAP_OPT_ENCRYPT,
                LDAP_OPT_SIGN,
                LDAP_OPT_ROOTDSE_CACHE,
            ] {
                assert_eq!(ldap_set_optionA(ld, key, ptr::null()), LDAP_SUCCESS);
                assert_eq!(ldap_set_optionW(ld, key, one), LDAP_NOT_SUPPORTED);
                p.cast::<u32>().write_unaligned(2);
                assert_eq!(ldap_set_optionW(ld, key, p), LDAP_PARAM_ERROR);
                assert_eq!(ldap_get_optionA(ld, key, p), LDAP_SUCCESS);
                assert_eq!(p.cast::<u32>().read_unaligned(), 0);
                assert_eq!(ldap_set_optionW(ld, key, p), LDAP_SUCCESS);
            }
            for mask in [0x20u32, 0x40, 0x60] {
                p.cast::<u32>().write_unaligned(mask);
                assert_eq!(
                    ldap_set_optionA(ld, LDAP_OPT_REFERRALS, p),
                    LDAP_NOT_SUPPORTED
                );
                assert_eq!(
                    ldap_set_optionW(ld, LDAP_OPT_REFERRALS, mask as *const c_void),
                    LDAP_NOT_SUPPORTED
                );
            }
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn secure_context_cannot_be_downgraded_by_an_option() {
        unsafe {
            let ld = ldap_sslinitA(ptr::null(), 636, 1);
            let mut buf = Buffer([0; 64]);
            let p = buf.slot();
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_SSL, ptr::null()),
                LDAP_NOT_SUPPORTED
            );
            p.cast::<LPCSTR>()
                .write_unaligned(c"ldap://example.invalid".as_ptr().cast());
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_HOST_NAME, p),
                LDAP_NOT_SUPPORTED
            );
            assert_eq!(ldap_get_optionW(ld, LDAP_OPT_SSL, p), LDAP_SUCCESS);
            assert_eq!(p.cast::<u32>().read_unaligned(), 1);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn keepalive_changes_the_socket_and_rejects_invalid_flags() {
        use std::os::fd::FromRawFd;

        unsafe {
            // No bind, connect or send. The unconnected descriptor is enough
            // to check that Darwin actually observed both socket option values.
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
            assert!(fd >= 0);
            let stream = TcpStream::from_raw_fd(fd);
            let ld = ldap_initA(ptr::null(), 0);
            let key = LDAP_OPT_TCP_KEEPALIVE;
            assert_eq!(
                ldap_set_optionA(ld, key, 1usize as *const c_void),
                LDAP_SUCCESS
            );
            let owner = session(ld).unwrap();
            {
                let mut state = owner.lock().unwrap();
                apply_keepalive(&stream, state.tcp_keepalive).unwrap();
                state.stream = Some(LdapStream::plain(stream));
            }
            let mut buf = Buffer([0; 64]);
            let p = buf.slot();
            for expected in [1, 0] {
                if expected == 0 {
                    p.cast::<u32>().write_unaligned(0);
                    assert_eq!(ldap_set_optionW(ld, key, p), LDAP_SUCCESS);
                }
                p.cast::<u32>().write_unaligned(2);
                assert_eq!(ldap_set_optionA(ld, key, p), LDAP_PARAM_ERROR);
                assert_eq!(ldap_get_optionW(ld, key, p), LDAP_SUCCESS);
                assert_eq!(p.cast::<u32>().read_unaligned(), expected);
                let mut flag = 0i32;
                let mut size = std::mem::size_of_val(&flag) as libc::socklen_t;
                assert_eq!(
                    libc::getsockopt(
                        fd,
                        libc::SOL_SOCKET,
                        libc::SO_KEEPALIVE,
                        ptr::from_mut(&mut flag).cast(),
                        &mut size
                    ),
                    0
                );
                assert_eq!(u32::from(flag != 0), expected);
            }
            drop(owner.lock().unwrap().stream.take());
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn host_name_uses_pointer_slots_and_borrowed_views_in_both_encodings() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 389);
            let mut slot = Buffer([0xcd; 64]);
            let p = slot.slot();
            assert_eq!(ldap_get_optionA(ld, LDAP_OPT_HOST_NAME, p), LDAP_SUCCESS);
            assert!(p.cast::<LPSTR>().read_unaligned().is_null());

            let mut text = Buffer([0; 64]);
            let w = text.slot().cast::<u16>();
            let name = "tést.invalid:1389";
            assert!(crate::strings::write_wide_buf(name, w, 31).0);
            p.cast::<LPCWSTR>().write_unaligned(w);
            assert_eq!(ldap_set_optionW(ld, LDAP_OPT_HOST_NAME, p), LDAP_SUCCESS);
            w.write_unaligned(0);
            assert_eq!(ldap_get_optionA(ld, LDAP_OPT_HOST_NAME, p), LDAP_SUCCESS);
            let first = p.cast::<LPSTR>().read_unaligned();
            assert_eq!(crate::strings::from_ansi(first), name);
            assert!(is_internal(first as usize));
            // A Wine-style attempt to release a borrowed Windows string
            // must not invalidate the session's own header.
            ldap_memfreeA(first);
            assert_eq!(ldap_get_optionA(ld, LDAP_OPT_HOST_NAME, p), LDAP_SUCCESS);
            assert_eq!(p.cast::<LPSTR>().read_unaligned(), first);
            assert_eq!(crate::strings::from_ansi(first), name);

            p.cast::<LPCSTR>()
                .write_unaligned(c"ldaps://example.invalid".as_ptr().cast());
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_HOST_NAME, p),
                LDAP_NOT_SUPPORTED
            );
            p.cast::<LPCSTR>()
                .write_unaligned(c"second.invalid".as_ptr().cast());
            assert_eq!(ldap_set_optionA(ld, LDAP_OPT_HOST_NAME, p), LDAP_SUCCESS);
            assert_eq!(ldap_get_optionW(ld, LDAP_OPT_HOST_NAME, p), LDAP_SUCCESS);
            let second = p.cast::<LPWSTR>().read_unaligned();
            assert_eq!(crate::strings::from_wide(second), "second.invalid");
            assert_eq!(ldap_get_optionW(ld, LDAP_OPT_HOST_NAME, p), LDAP_SUCCESS);
            assert_eq!(p.cast::<LPWSTR>().read_unaligned(), second);
            assert!(is_internal(second as usize));
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            assert!(!is_internal(second as usize));
            assert_eq!(slot.0[0], 0xcd);
            assert!(slot.0[9..].iter().all(|&v| v == 0xcd));
        }
    }

    #[test]
    fn malformed_endpoints_cannot_retarget_the_session() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 389);
            let owner = session(ld).unwrap();
            let mut buf = Buffer([0; 64]);
            let p = buf.slot();
            p.cast::<LPCSTR>()
                .write_unaligned(c"[::1]:1389".as_ptr().cast());
            assert_eq!(ldap_set_optionA(ld, LDAP_OPT_HOST_NAME, p), LDAP_SUCCESS);
            for bad in [
                c"[::1]:65536",
                c"[::1]bad",
                c"hostname:0",
                c"ldap://example.invalid/path",
                c"",
            ] {
                p.cast::<LPCSTR>().write_unaligned(bad.as_ptr().cast());
                assert_eq!(
                    ldap_set_optionA(ld, LDAP_OPT_HOST_NAME, p),
                    LDAP_PARAM_ERROR
                );
            }
            let state = owner.lock().unwrap();
            assert_eq!(state.host, "::1");
            assert_eq!(state.port, 1389);
            assert_eq!(state.raw_host.as_deref(), Some("[::1]:1389"));
            drop(state);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn api_info_validates_version_and_returns_a_caller_owned_vendor_string() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut buf = Buffer([0xcd; 64]);
            let p = buf.slot();
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_API_INFO, p),
                LDAP_UNWILLING_TO_PERFORM
            );
            assert_eq!(ldap_get_optionW(ld, LDAP_OPT_API_INFO, p), LDAP_PARAM_ERROR);
            assert_eq!(buf.0, [0xcd; 64]);
            p.cast::<i32>().write_unaligned(1);
            assert_eq!(ldap_get_optionW(ld, LDAP_OPT_API_INFO, p), LDAP_SUCCESS);
            let info = p.cast::<ApiInfo<u16>>().read_unaligned();
            assert_eq!(
                (info.info_version, info.api_version, info.protocol_version),
                (1, 2004, 3)
            );
            assert_eq!(info.vendor_version, 510);
            assert!(info.extensions.is_null());
            assert_eq!(
                crate::strings::from_wide(info.vendor_name),
                "Microsoft Corporation."
            );
            ldap_memfreeW(info.vendor_name);
            assert_eq!(buf.0[0], 0xcd);
            assert!(buf.0[41..].iter().all(|&v| v == 0xcd));
            let feature = p.cast::<FeatureInfo<u8>>();
            ptr::addr_of_mut!((*feature).name).write_unaligned(ptr::null());
            assert_eq!(
                ldap_get_optionA(ld, LDAP_OPT_API_FEATURE_INFO, p),
                LDAP_PARAM_ERROR
            );
            ptr::addr_of_mut!((*feature).name).write_unaligned(c"unknown".as_ptr().cast());
            assert_eq!(
                ldap_get_optionA(ld, LDAP_OPT_API_FEATURE_INFO, p),
                LDAP_NOT_SUPPORTED
            );
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn last_server_diagnostic_is_distinct_from_the_local_error_description() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut buf = Buffer([0xcd; 64]);
            let p = buf.slot();
            assert_eq!(ldap_get_optionA(ld, LDAP_OPT_ERROR_STRING, p), LDAP_SUCCESS);
            assert_eq!(
                p.cast::<LPCSTR>().read_unaligned(),
                ldap_err2stringA(LDAP_SUCCESS)
            );
            assert_eq!(ldap_get_optionA(ld, LDAP_OPT_SERVER_ERROR, p), LDAP_SUCCESS);
            assert!(p.cast::<LPSTR>().read_unaligned().is_null());
            {
                let owner = session(ld).unwrap();
                let mut state = owner.lock().unwrap();
                state.error = LDAP_NO_SUCH_OBJECT;
                state.matched = "dc=example".into();
                state.diagnostic = "entrée absente".into();
            }
            assert_eq!(ldap_get_optionW(ld, LDAP_OPT_ERROR_STRING, p), LDAP_SUCCESS);
            let status = p.cast::<LPCWSTR>().read_unaligned();
            assert_eq!(status, ldap_err2stringW(LDAP_NO_SUCH_OBJECT));
            assert_eq!(ldap_get_optionW(ld, LDAP_OPT_SERVER_ERROR, p), LDAP_SUCCESS);
            let text = p.cast::<LPWSTR>().read_unaligned();
            assert_eq!(
                diagnostic(ld, ptr::null()).unwrap(),
                "ldap_perror: No Such Object (32)\n\tmatched DN: dc=example\n\tadditional info: entrée absente\n".as_bytes()
            );
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            assert_eq!(crate::strings::from_wide(status), "No Such Object");
            assert_eq!(crate::strings::from_wide(text), "entrée absente");
            ldap_memfreeW(text);
        }
    }

    #[test]
    fn timeval_is_owned_and_failed_set_preserves_microseconds() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut buf = Buffer([0; 64]);
            let p = buf.slot();
            p.cast::<[i32; 2]>().write_unaligned([2, 4567]);
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_NETWORK_TIMEOUT, p),
                LDAP_SUCCESS
            );
            for invalid in [[-1, 0], [1, 1_000_000], [0, 0]] {
                p.cast::<[i32; 2]>().write_unaligned(invalid);
                assert_eq!(
                    ldap_set_optionW(ld, LDAP_OPT_NETWORK_TIMEOUT, p),
                    LDAP_PARAM_ERROR
                );
            }
            assert_eq!(
                ldap_get_optionW(ld, LDAP_OPT_NETWORK_TIMEOUT, p),
                LDAP_SUCCESS
            );
            let copy = p.cast::<*mut LdapTimeval>().read_unaligned();
            assert!(!copy.is_null());
            assert_eq!(copy.cast::<[i32; 2]>().read_unaligned(), [2, 4567]);
            ldap_memfreeA(copy.cast());
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn server_controls_are_deep_copied_across_encodings() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let expected = [Control {
                oid: "1.2.3.4".into(),
                critical: true,
                value: Some(vec![0, 255, 1]),
            }];
            let input = alloc_controls::<u8>(&expected);
            assert!(!input.is_null());
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_SERVER_CONTROLS, input.cast()),
                LDAP_SUCCESS
            );
            ldap_controls_freeA(input);
            let bad = [1usize as *mut LdapControl<u8>, ptr::null_mut()];
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_SERVER_CONTROLS, bad.as_ptr().cast()),
                LDAP_PARAM_ERROR
            );
            let mut buf = Buffer([0; 64]);
            let p = buf.slot();
            assert_eq!(
                ldap_get_optionW(ld, LDAP_OPT_SERVER_CONTROLS, p),
                LDAP_SUCCESS
            );
            let copy = p.cast::<*mut *mut LdapControl<u16>>().read_unaligned();
            assert_eq!(
                ldap_set_optionW(ld, LDAP_OPT_SERVER_CONTROLS, ptr::null()),
                LDAP_SUCCESS
            );
            assert_eq!(
                ldap_get_optionW(ld, LDAP_OPT_SERVER_CONTROLS, p),
                LDAP_SUCCESS
            );
            assert!(p
                .cast::<*mut *mut LdapControl<u16>>()
                .read_unaligned()
                .is_null());
            assert_eq!(read_controls(copy).unwrap(), expected);
            ldap_controls_freeW(copy);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }
}
