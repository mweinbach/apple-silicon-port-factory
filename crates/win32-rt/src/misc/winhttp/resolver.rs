// WinHTTP static-proxy resolution for the asynchronous result API.
//
// ABI from Wine 12.0-rc2 include/winhttp.h (Copyright 2007 Francois
// Gouget), dlls/winhttp/winhttp.spec. Static configuration and bypass
// rules adapted from dlls/winhttp/session.c (Copyright 2008 Hans
// Leidekker for CodeWeavers). LGPL-2.1-or-later. See LICENSE-LGPL-2.1
// and THIRD_PARTY_NOTICES.md. Wine stubs these entry points. The
// callback, result ownership and cancellation implementation is native,
// following the documented WinHTTP contracts:
// https://learn.microsoft.com/windows/win32/api/winhttp/nf-winhttp-winhttpgetproxyforurlex
// https://learn.microsoft.com/windows/win32/api/winhttp/nf-winhttp-winhttpfreeproxyresult
// https://learn.microsoft.com/windows/win32/api/winhttp/ns-winhttp-winhttp_proxy_result_entry
// Microsoft's WinSDK winhttp.h in win32metadata defines the optional
// Ex2 interface-selection context and WINHTTP_AUTOPROXY_USE_INTERFACE_CONFIG.
// https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/winhttp.h

use super::callbacks::{self, Registration};
use super::state::*;
use super::{proxy, url};
use crate::kernel32::memory::{GlobalAlloc, GlobalFree};
use crate::strings;
use crate::types::*;
use std::collections::HashSet;
use std::ptr::{addr_of_mut, null_mut, read_unaligned, write_unaligned};
use std::sync::{Arc, LazyLock, Mutex};

const AUTO_DETECT: u32 = 1;
const CONFIG_URL: u32 = 2;
const ALLOW_STATIC: u32 = 0x200;
const USE_INTERFACE_CONFIG: u32 = 0x800;
const REQUEST_ERROR: u32 = 0x0020_0000;
const GETPROXYFORURL_COMPLETE: u32 = 0x0100_0000;
const API_GET_PROXY_FOR_URL: usize = 6;

#[repr(C)]
pub struct WINHTTP_PROXY_RESULT_ENTRY {
    pub proxy: BOOL,
    pub bypass: BOOL,
    pub scheme: i32,
    _padding: u32,
    pub name: LPWSTR,
    pub port: u16,
    _tail: [u8; 6],
}

#[repr(C)]
pub struct WINHTTP_PROXY_RESULT {
    pub count: u32,
    _padding: u32,
    pub entries: *mut WINHTTP_PROXY_RESULT_ENTRY,
}

#[repr(C)]
pub struct WINHTTP_PROXY_RESULT_EX {
    pub result: WINHTTP_PROXY_RESULT,
    pub detection_handle: HANDLE,
    pub interface_affinity: u32,
    _tail: u32,
}

const _: () = assert!(std::mem::size_of::<WINHTTP_PROXY_RESULT>() == 16);
const _: () = assert!(std::mem::size_of::<WINHTTP_PROXY_RESULT_ENTRY>() == 32);
const _: () = assert!(std::mem::size_of::<WINHTTP_PROXY_RESULT_EX>() == 32);

#[derive(Debug, PartialEq)]
enum Route {
    Direct {
        bypass: bool,
    },
    Proxy {
        scheme: i32,
        name: String,
        port: u16,
    },
}

enum Phase {
    Idle,
    Pending,
    Ready(Arc<Route>),
}

pub(super) struct Resolver {
    pub(super) parent: usize,
    pub(super) callback: Registration,
    pub(super) context: usize,
    phase: Phase,
}

pub unsafe extern "win64" fn WinHttpCreateProxyResolver(session: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let state = HANDLES.with(session, |obj| match obj {
        WinHttpHandle::Session(parent) if !parent.callback.wininet() => Ok(Resolver {
            parent: session,
            callback: parent.callback.inherit(),
            context: parent.context,
            phase: Phase::Idle,
        }),
        WinHttpHandle::Session(_) => Err(ERROR_INVALID_HANDLE),
        _ => Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE),
    });
    let resolver = match state.unwrap_or(Err(ERROR_INVALID_HANDLE)) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let id = callbacks::insert_child(WinHttpHandle::Resolver(resolver));
    if id == 0 {
        return ERROR_INVALID_HANDLE;
    }
    write_unaligned(out, id);
    0
}

fn should_bypass(host: &str, rules: &str) -> bool {
    rules
        .split([';', ' '])
        .filter(|rule| !rule.is_empty())
        .any(|rule| {
            if rule.eq_ignore_ascii_case("<local>") {
                !host.contains('.')
            } else if let Some(suffix) = rule.strip_prefix("*.") {
                let Some(index) = host.len().checked_sub(suffix.len()) else {
                    return false;
                };
                index > 1
                    && host.as_bytes()[index - 1] == b'.'
                    && host[index..].eq_ignore_ascii_case(suffix)
            } else {
                host.eq_ignore_ascii_case(rule)
            }
        })
}

fn endpoint(value: &str) -> Result<Route, u32> {
    let address = if value.contains("://") {
        value.to_owned()
    } else {
        format!("http://{value}")
    };
    let parsed = url::parse_url_parts(&address).map_err(|_| err::ERROR_INVALID_DATA)?;
    // A static endpoint is a host with an optional port. No credentials,
    // resource path, proxy script, fragment or unrecognized scheme.
    if parsed.port == 0
        || parsed.host_start != parsed.scheme_end + 3
        || parsed.path_start != address.len()
        || !address.is_ascii()
        || address.bytes().any(|b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'\\' | b'=' | b',' | b'@')
        })
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    let name = &address[parsed.host_start..parsed.host_end];
    if name.is_empty() || (name.contains(':') && !(name.starts_with('[') && name.ends_with(']'))) {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(Route::Proxy {
        scheme: if parsed.is_https {
            WINHTTP_SCHEME_HTTPS
        } else {
            WINHTTP_SCHEME_HTTP
        },
        name: name.to_owned(),
        port: parsed.port,
    })
}

fn route(host: &str, secure: bool, server: Option<&str>, bypass: &str) -> Result<Route, u32> {
    let Some(server) = server else {
        return Ok(Route::Direct { bypass: false });
    };
    let protocol = if secure { "https" } else { "http" };
    let mut selected = None;
    let mut common = None;
    for item in server.split([';', ' ']).filter(|part| !part.is_empty()) {
        if let Some((prefix, value)) = item.split_once('=') {
            if prefix.eq_ignore_ascii_case(protocol) && selected.replace(value).is_some() {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
        } else if common.replace(item).is_some() {
            // Multiple ordered failover proxies need a service-resolved list.
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }
    let selected = selected.or(common).ok_or(err::ERROR_NOT_SUPPORTED)?;
    let proxy = endpoint(selected)?;
    if should_bypass(host, bypass) {
        return Ok(Route::Direct { bypass: true });
    }
    Ok(proxy)
}

fn resolve(host: &str, secure: bool) -> Result<Route, u32> {
    let (server, bypass) = proxy::static_configuration()?;
    route(host, secure, server.as_deref(), &bypass)
}

fn complete(handle: usize, context: usize, route: Result<Route, u32>) {
    let error = route.as_ref().err().copied();
    // Removing a pending handle cancels the job. Retain the registration
    // through dispatch so HANDLE_CLOSING is always the final notification.
    let Some(Some(callback)) = HANDLES.with_mut(handle, |obj| {
        let WinHttpHandle::Resolver(resolver) = obj else {
            return None;
        };
        if !matches!(resolver.phase, Phase::Pending) {
            return None;
        }
        resolver.phase = match route {
            Ok(route) => Phase::Ready(Arc::new(route)),
            Err(_) => Phase::Idle,
        };
        Some(resolver.callback.clone())
    }) else {
        return;
    };
    let status = if error.is_some() {
        REQUEST_ERROR
    } else {
        GETPROXYFORURL_COMPLETE
    };
    let Some(target) = callback.http_target(status) else {
        return;
    };
    // Win64 WINHTTP_ASYNC_RESULT is ULONG_PTR followed by DWORD and
    // four padding bytes. Its lifetime is limited to this callback.
    let mut info = [API_GET_PROXY_FOR_URL, error.unwrap_or(0) as usize];
    let (data, size) = if error.is_some() {
        (
            info.as_mut_ptr() as u64,
            std::mem::size_of_val(&info) as u64,
        )
    } else {
        (0, 0)
    };
    unsafe {
        crate::call_guest8(
            target,
            handle as u64,
            context as u64,
            status as u64,
            data,
            size,
            0,
            0,
            0,
        );
    }
}

pub unsafe extern "win64" fn WinHttpGetProxyForUrlEx(
    handle: usize,
    target: LPCWSTR,
    options: *const WINHTTP_AUTOPROXY_OPTIONS,
    context: usize,
) -> u32 {
    WinHttpGetProxyForUrlEx2(handle, target, options, 0, null_mut(), context)
}

// No guest pointer from the optional interface context survives this call.
// Static proxy configurations have no per-interface selection capability.
pub unsafe extern "win64" fn WinHttpGetProxyForUrlEx2(
    handle: usize,
    target: LPCWSTR,
    options: *const WINHTTP_AUTOPROXY_OPTIONS,
    selection_len: u32,
    selection: *mut u8,
    context: usize,
) -> u32 {
    match HANDLES.with(handle, |obj| matches!(obj, WinHttpHandle::Resolver(_))) {
        None => return ERROR_INVALID_HANDLE,
        Some(false) => return ERROR_WINHTTP_INCORRECT_HANDLE_TYPE,
        Some(true) => {}
    }
    if target.is_null() || options.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let opts = read_unaligned(options);
    let flags = opts.dw_flags;
    let autodetect = flags & AUTO_DETECT != 0;
    let script = flags & CONFIG_URL != 0;
    if (selection_len != 0 && selection.is_null())
        || !opts.lpv_reserved.is_null()
        || opts.dw_reserved != 0
        || (autodetect != (opts.dw_auto_detect_flags != 0))
        || opts.dw_auto_detect_flags & !3 != 0
        || (script == opts.lpsz_auto_config_url.is_null())
        || flags & (AUTO_DETECT | CONFIG_URL | ALLOW_STATIC) == 0
    {
        return ERROR_INVALID_PARAMETER;
    }
    // No network discovery, script parsing or automatic credential use.
    // Static fallback must have been explicitly requested by the caller.
    if selection_len != 0 || flags & USE_INTERFACE_CONFIG != 0 {
        log::warn!("WinHttpGetProxyForUrlEx2 cannot select an interface for static proxy settings");
        return err::ERROR_NOT_SUPPORTED;
    }
    if let Err(error) = proxy::check_execution_mode(flags) {
        return error;
    }
    if flags & ALLOW_STATIC == 0 {
        log::warn!("WinHttpGetProxyForUrlEx requires an unavailable discovery service for flags {flags:#x}");
        return proxy::ERROR_WINHTTP_AUTO_PROXY_SERVICE_ERROR;
    }
    let url = strings::read_wide_z(target, strings::DEFAULT_MAX_STR_LEN);
    let parsed = match url::parse_url_parts(&url) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let host = url[parsed.host_start..parsed.host_end].to_owned();
    if host.is_empty() || host.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return ERROR_WINHTTP_INVALID_URL;
    }
    let pending = HANDLES.with_mut(handle, |obj| {
        let WinHttpHandle::Resolver(resolver) = obj else {
            return Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE);
        };
        if matches!(resolver.phase, Phase::Pending)
            || resolver
                .callback
                .http_target(REQUEST_ERROR | GETPROXYFORURL_COMPLETE)
                .is_none()
        {
            return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
        }
        Ok(std::mem::replace(&mut resolver.phase, Phase::Pending))
    });
    let previous = match pending.unwrap_or(Err(ERROR_INVALID_HANDLE)) {
        Ok(value) => value,
        Err(code) => return code,
    };
    // No borrowed guest argument escapes the call. The runtime thread
    // establishes a guest TEB/TLS before the completion callback runs.
    let work = Box::new(move || {
        complete(handle, context, resolve(&host, parsed.is_https));
        0
    });
    if crate::thread::spawn(work, 0, false, false).is_err() {
        HANDLES.with_mut(handle, |obj| {
            if let WinHttpHandle::Resolver(resolver) = obj {
                resolver.phase = previous;
            }
        });
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    err::ERROR_IO_PENDING
}

// A single allocation contains the entry and its trailing host string.
// Keep ownership independent of guest-mutable entry contents and counts.
static RESULTS: LazyLock<Mutex<HashSet<usize>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

pub unsafe extern "win64" fn WinHttpGetProxyResult(
    handle: usize,
    out: *mut WINHTTP_PROXY_RESULT,
) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let result = HANDLES.with(handle, |obj| match obj {
        WinHttpHandle::Resolver(resolver) => match &resolver.phase {
            Phase::Ready(route) => Ok(route.clone()),
            _ => Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE),
        },
        _ => Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE),
    });
    let route = match result.unwrap_or(Err(ERROR_INVALID_HANDLE)) {
        Ok(route) => route,
        Err(code) => return code,
    };
    let (bypass, scheme, units, port) = match route.as_ref() {
        Route::Proxy { scheme, name, port } => (false, *scheme, strings::to_wide_z(name), *port),
        Route::Direct { bypass } => (*bypass, 0, Vec::new(), 0),
    };
    let bytes = std::mem::size_of::<WINHTTP_PROXY_RESULT_ENTRY>() + units.len() * 2;
    let entries = GlobalAlloc(0, bytes).cast::<WINHTTP_PROXY_RESULT_ENTRY>();
    if entries.is_null() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    let name = if units.is_empty() {
        null_mut()
    } else {
        let ptr = entries.add(1).cast::<u16>();
        std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), ptr.cast(), units.len() * 2);
        ptr
    };
    write_unaligned(
        entries,
        WINHTTP_PROXY_RESULT_ENTRY {
            proxy: (!name.is_null()) as BOOL,
            bypass: bypass as BOOL,
            scheme,
            _padding: 0,
            name,
            port,
            _tail: [0; 6],
        },
    );
    RESULTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(entries as usize);
    write_unaligned(
        out,
        WINHTTP_PROXY_RESULT {
            count: 1,
            _padding: 0,
            entries,
        },
    );
    0
}

pub unsafe extern "win64" fn WinHttpFreeProxyResult(out: *mut WINHTTP_PROXY_RESULT) {
    if out.is_null() {
        return;
    }
    let entries = read_unaligned(std::ptr::addr_of!((*out).entries));
    write_unaligned(addr_of_mut!((*out).count), 0);
    write_unaligned(addr_of_mut!((*out)._padding), 0);
    write_unaligned(addr_of_mut!((*out).entries), null_mut());
    if !entries.is_null()
        && RESULTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(entries as usize))
    {
        GlobalFree(entries.cast());
    }
}

// Static routes are independent of a detection service and its interfaces.
// Allocate the same owned prefix as the base API, and publish the remaining
// fields only once the resolver has successfully produced an entry.
pub unsafe extern "win64" fn WinHttpGetProxyResultEx(
    handle: usize,
    out: *mut WINHTTP_PROXY_RESULT_EX,
) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let status = WinHttpGetProxyResult(handle, out.cast());
    if status == 0 {
        clear_detection(out);
    }
    status
}

unsafe fn clear_detection(out: *mut WINHTTP_PROXY_RESULT_EX) {
    write_unaligned(addr_of_mut!((*out).detection_handle), null_mut());
    write_unaligned(addr_of_mut!((*out).interface_affinity), 0);
    write_unaligned(addr_of_mut!((*out)._tail), 0);
}

pub unsafe extern "win64" fn WinHttpFreeProxyResultEx(out: *mut WINHTTP_PROXY_RESULT_EX) {
    if !out.is_null() {
        WinHttpFreeProxyResult(out.cast());
        // Never close an arbitrary guest-supplied detection handle.
        clear_detection(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_proxy_honors_protocol_selection_and_domain_boundaries() {
        let server = Some("http=front.invalid:3128;https=https://secure.invalid:8443");
        assert_eq!(
            route("host", false, server, "<local>"),
            Ok(Route::Direct { bypass: true })
        );
        assert_eq!(
            route("www.lab.invalid", true, server, "*.LAB.invalid"),
            Ok(Route::Direct { bypass: true })
        );
        assert_eq!(
            route("notlab.invalid", false, server, "*.lab.invalid"),
            Ok(Route::Proxy {
                scheme: 1,
                name: "front.invalid".into(),
                port: 3128,
            })
        );
        assert_eq!(
            route("lab.invalid", true, server, "*.lab.invalid"),
            Ok(Route::Proxy {
                scheme: 2,
                name: "secure.invalid".into(),
                port: 8443,
            })
        );
        assert_eq!(
            route("www.lab.invalid", true, None, ""),
            Ok(Route::Direct { bypass: false })
        );
        assert!(route("host", false, Some("invalid:65536"), "<local>").is_err());
        assert!(route("host", false, Some("proxy.invalid/path"), "").is_err());
        assert!(route("host", true, Some("http=only.invalid"), "").is_err());
        assert!(route("host", false, Some("one.invalid two.invalid"), "").is_err());
        assert!(route("host", false, Some("user@proxy.invalid"), "").is_err());
    }
}
