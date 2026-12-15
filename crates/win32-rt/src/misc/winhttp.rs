//! WinHTTP and SENSAPI bindings. The separate `wininet.dll` export table
//! in `misc::wininet` shares this HTTP/1.1 and HTTPS client, including TLS
//! via `crate::net_tls`, URL parsing, proxy queries and connectivity checks.
//!
//! Works identically on macOS (`aarch64-apple-darwin`) and iOS
//! (`aarch64-apple-ios`) with zero platform-specific UI frameworks.

mod cache;
pub(in crate::misc) use cache::fresh_header;
mod callbacks;
mod dates;
mod http;
pub(in crate::misc) use http::dav::{check_dav_a, check_dav_w};
mod proxy;
pub use proxy::settings::{
    WinHttpFreeProxySettings, WinHttpGetProxySettingsVersion, WinHttpReadProxySettings,
    WinHttpResetAutoProxy, WinHttpWriteProxySettings, WINHTTP_PROXY_SETTINGS,
};
// @exports WinHttpFreeProxySettings WinHttpGetProxySettingsVersion WinHttpReadProxySettings
// @exports WinHttpResetAutoProxy WinHttpWriteProxySettings

mod resolver;
pub use resolver::{
    WinHttpCreateProxyResolver, WinHttpFreeProxyResult, WinHttpFreeProxyResultEx,
    WinHttpGetProxyForUrlEx, WinHttpGetProxyForUrlEx2, WinHttpGetProxyResult,
    WinHttpGetProxyResultEx, WINHTTP_PROXY_RESULT, WINHTTP_PROXY_RESULT_ENTRY, WINHTTP_PROXY_RESULT_EX,
};
// @exports WinHttpCreateProxyResolver WinHttpGetProxyForUrlEx WinHttpGetProxyForUrlEx2 WinHttpGetProxyResult WinHttpFreeProxyResult
// @exports WinHttpGetProxyResultEx WinHttpFreeProxyResultEx

pub(super) mod service;
mod socket;
pub use socket::{
    WinHttpWebSocketClose, WinHttpWebSocketCompleteUpgrade, WinHttpWebSocketQueryCloseStatus,
    WinHttpWebSocketReceive, WinHttpWebSocketSend, WinHttpWebSocketShutdown,
};
// @exports WinHttpWebSocketClose WinHttpWebSocketCompleteUpgrade WinHttpWebSocketQueryCloseStatus
// @exports WinHttpWebSocketReceive WinHttpWebSocketSend WinHttpWebSocketShutdown

mod state;
pub(super) mod upload;
mod url;
pub(super) use dates::parse_wininet_date;
pub(super) use proxy::{discover_proxy, refresh_wininet_settings, wininet_proxy_bypass};
pub(super) use url::percent_escape_bytes;

pub use state::{
    URL_COMPONENTSA, URL_COMPONENTSW, WINHTTP_AUTOPROXY_OPTIONS,
    WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO,
};

use crate::strings::{self, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use state::{
    WinHttpHandle, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER,
    ERROR_WINHTTP_AUTODETECTION_FAILED, ERROR_WINHTTP_INCORRECT_HANDLE_TYPE, HANDLES,
    INTERNET_CONNECTION_LAN, NETWORK_ALIVE_LAN, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_QUERY_CUSTOM,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Exported WinHTTP / SENSAPI functions
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 winhttp and wininet time conversion ABIs. The unsuffixed
// Internet entry points are ANSI aliases. See dates.rs for attribution.
pub unsafe extern "win64" fn WinHttpTimeFromSystemTime(time: *const SYSTEMTIME, dst: LPWSTR) -> BOOL {
    dates::format(time, 0, dst.cast(), 62, true, true)
}

pub unsafe extern "win64" fn WinHttpTimeToSystemTime(src: LPCWSTR, time: *mut SYSTEMTIME) -> BOOL {
    dates::parse(src.cast(), time, true, true)
}

pub unsafe extern "win64" fn InternetTimeFromSystemTimeA(
    time: *const SYSTEMTIME, format: u32, dst: LPSTR, bytes: u32,
) -> BOOL {
    dates::format(time, format, dst, bytes, false, false)
}

pub unsafe extern "win64" fn InternetTimeFromSystemTimeW(
    time: *const SYSTEMTIME, format: u32, dst: LPWSTR, bytes: u32,
) -> BOOL {
    dates::format(time, format, dst.cast(), bytes, true, false)
}

pub unsafe extern "win64" fn InternetTimeToSystemTimeA(src: LPCSTR, time: *mut SYSTEMTIME, _reserved: u32) -> BOOL {
    dates::parse(src, time, false, false)
}

pub unsafe extern "win64" fn InternetTimeToSystemTimeW(src: LPCWSTR, time: *mut SYSTEMTIME, _reserved: u32) -> BOOL {
    dates::parse(src.cast(), time, true, false)
}

pub use self::{
    InternetTimeFromSystemTimeA as InternetTimeFromSystemTime,
    InternetTimeToSystemTimeA as InternetTimeToSystemTime,
};
// @exports InternetTimeFromSystemTime InternetTimeToSystemTime

pub unsafe extern "win64" fn WinHttpCheckPlatform() -> BOOL {
    TRUE
}

// Wine 12.0-rc2 dlls/winhttp/session.c (Copyright 2008 Hans Leidekker
// for CodeWeavers), adapted to the guest registry. LGPL-2.1-or-later.
pub unsafe extern "win64" fn WinHttpGetDefaultProxyConfiguration(
    info: *mut WINHTTP_PROXY_INFO,
) -> BOOL {
    proxy::finish(proxy::get_default(info))
}

pub unsafe extern "win64" fn WinHttpSetDefaultProxyConfiguration(
    info: *mut WINHTTP_PROXY_INFO,
) -> BOOL {
    proxy::finish(proxy::set_default(info))
}

pub unsafe extern "win64" fn WinHttpGetIEProxyConfigForCurrentUser(
    cfg: *mut WINHTTP_CURRENT_USER_IE_PROXY_CONFIG,
) -> BOOL {
    proxy::finish(proxy::get_current_user(cfg))
}

pub unsafe extern "win64" fn WinHttpGetProxyForUrl(
    session: usize,
    url: LPCWSTR,
    auto_proxy_options: *const WINHTTP_AUTOPROXY_OPTIONS,
    proxy_info: *mut WINHTTP_PROXY_INFO,
) -> BOOL {
    match HANDLES.with(session, |h| matches!(h, WinHttpHandle::Session(_))) {
        Some(true) => {}
        Some(false) => {
            crate::teb::set_last_error(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE);
            return FALSE;
        }
        None => {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        }
    }
    const AUTO_DETECT: u32 = 0x01;
    const CONFIG_URL: u32 = 0x02;
    const ALLOW_STATIC: u32 = 0x200;
    const ERROR_WINHTTP_UNABLE_TO_DOWNLOAD_SCRIPT: u32 = 12167;
    if url.is_null() || auto_proxy_options.is_null() || proxy_info.is_null() {
        return proxy::finish(Err(ERROR_INVALID_PARAMETER));
    }
    let opts = strings::rd(auto_proxy_options);
    if opts.dw_flags & (AUTO_DETECT | CONFIG_URL) == 0
        || (opts.dw_flags & AUTO_DETECT != 0 && opts.dw_auto_detect_flags == 0)
        || (opts.dw_flags & CONFIG_URL != 0 && opts.lpsz_auto_config_url.is_null())
    {
        return proxy::finish(Err(ERROR_INVALID_PARAMETER));
    }
    if let Err(error) = proxy::check_execution_mode(opts.dw_flags) {
        return proxy::finish(Err(error));
    }
    // Wine falls back to WinHttpGetDefaultProxyConfiguration. The
    // NO_DIRECTACCESS bit disables Microsoft's DirectAccess discovery,
    // which we never perform. It does not disable a static direct entry.
    if opts.dw_flags & ALLOW_STATIC != 0 {
        return proxy::finish(proxy::get_default(proxy_info));
    }
    proxy::finish(Err(if opts.dw_flags & CONFIG_URL != 0 {
        ERROR_WINHTTP_UNABLE_TO_DOWNLOAD_SCRIPT
    } else {
        ERROR_WINHTTP_AUTODETECTION_FAILED
    }))
}

pub unsafe extern "win64" fn WinHttpDetectAutoProxyConfigUrl(
    auto_detect_flags: u32,
    auto_config_url: *mut LPWSTR,
) -> BOOL {
    proxy::finish(proxy::discover_wide(auto_detect_flags, auto_config_url))
}

pub unsafe extern "win64" fn IsNetworkAlive(flags: *mut u32) -> BOOL {
    if state::is_offline_mode() {
        if !flags.is_null() {
            strings::wr(flags, 0);
        }
        return FALSE;
    }
    if state::has_active_network_interface() {
        if !flags.is_null() {
            strings::wr(flags, NETWORK_ALIVE_LAN);
        }
        TRUE
    } else {
        if !flags.is_null() {
            strings::wr(flags, 0);
        }
        FALSE
    }
}

mod sensapi;
// @exports IsDestinationReachableA IsDestinationReachableW
pub use sensapi::{IsDestinationReachableA, IsDestinationReachableW};

pub unsafe extern "win64" fn WinHttpOpen(
    user_agent: LPCWSTR,
    access_type: u32,
    proxy_name: LPCWSTR,
    proxy_bypass: LPCWSTR,
    flags: u32,
) -> usize {
    // The runtime only has a direct transport. Never downgrade a request
    // for a specific proxy or automatic proxy discovery to a direct socket.
    if access_type == 4 {
        crate::teb::set_last_error(ERROR_WINHTTP_AUTODETECTION_FAILED);
        return 0;
    }
    if access_type == 3 || !proxy_name.is_null() || !proxy_bypass.is_null() {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    if !matches!(access_type, 0 | WINHTTP_ACCESS_TYPE_NO_PROXY) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if access_type == 0 {
        if let Err(error) = proxy::require_direct_default() {
            crate::teb::set_last_error(error);
            return 0;
        }
    }
    let handle = state::open_session_impl(
        strings::read_wide_z_opt(user_agent, DEFAULT_MAX_STR_LEN), false, flags, access_type,
    );
    if handle != 0 {
        crate::teb::set_last_error(0);
    }
    handle
}

pub unsafe extern "win64" fn WinHttpConnect(
    session: usize,
    server_name: LPCWSTR,
    server_port: u16,
    reserved: u32,
) -> usize {
    if reserved != 0 || server_name.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(host) = strings::read_wide_z_opt(server_name, DEFAULT_MAX_STR_LEN) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let handle = state::connect_impl(session, host, server_port, None);
    if handle != 0 {
        crate::teb::set_last_error(0);
    }
    handle
}

pub unsafe extern "win64" fn WinHttpOpenRequest(
    connect: usize,
    verb: LPCWSTR,
    object_name: LPCWSTR,
    version: LPCWSTR,
    referrer: LPCWSTR,
    accept_types: *const LPCWSTR,
    flags: u32,
) -> usize {
    let handle = state::open_request_impl(
        connect,
        strings::read_wide_z_opt(verb, DEFAULT_MAX_STR_LEN),
        strings::read_wide_z_opt(object_name, DEFAULT_MAX_STR_LEN),
        strings::read_wide_z_opt(version, DEFAULT_MAX_STR_LEN),
        strings::read_wide_z_opt(referrer, DEFAULT_MAX_STR_LEN),
        state::read_wide_z_list(accept_types),
        flags,
        0,
        0,
        None,
    );
    if handle != 0 {
        crate::teb::set_last_error(0);
    }
    handle
}

pub unsafe extern "win64" fn WinHttpAddRequestHeaders(
    request: usize,
    headers: LPCWSTR,
    headers_len: u32,
    modifiers: u32,
) -> BOOL {
    let Some(raw) = strings::read_wide_opt_len(headers, headers_len as i32) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    state::add_request_headers_impl(request, &raw, modifiers)
}

pub unsafe extern "win64" fn WinHttpSetTimeouts(
    h_internet: usize,
    resolve_timeout: i32,
    connect_timeout: i32,
    send_timeout: i32,
    receive_timeout: i32,
) -> BOOL {
    state::set_timeouts_impl(
        h_internet,
        resolve_timeout,
        connect_timeout,
        send_timeout,
        receive_timeout,
    )
}

pub unsafe extern "win64" fn WinHttpSetOption(
    h_internet: usize,
    option: u32,
    buffer: *const u8,
    buffer_len: u32,
) -> BOOL {
    let ret = state::set_option_impl(h_internet, option, buffer, buffer_len, false);
    if ret != FALSE {
        crate::teb::set_last_error(0);
    }
    ret
}

pub unsafe extern "win64" fn WinHttpQueryOption(
    h_internet: usize,
    option: u32,
    buffer: *mut u8,
    buffer_len: *mut u32,
) -> BOOL {
    let ret = state::query_option_impl(h_internet, option, buffer, buffer_len, false);
    if ret != FALSE {
        crate::teb::set_last_error(0);
    }
    ret
}

pub unsafe extern "win64" fn WinHttpSetStatusCallback(
    h_internet: usize,
    callback: usize,
    notification_flags: u32,
    _reserved: usize,
) -> usize {
    callbacks::set_http(h_internet, callback, notification_flags)
}

pub(super) fn set_wininet_callback(handle: usize, callback: usize, unicode: bool) -> usize {
    callbacks::set_internet(handle, callback, unicode)
}

pub unsafe extern "win64" fn WinHttpSetCredentials(
    request: usize,
    auth_targets: u32,
    auth_scheme: u32,
    user_name: LPCWSTR,
    password: LPCWSTR,
    _auth_params: *mut u8,
) -> BOOL {
    state::set_credentials_impl(request, auth_targets, auth_scheme, user_name, password)
}

pub unsafe extern "win64" fn WinHttpQueryAuthSchemes(
    request: usize,
    supported_schemes: *mut u32,
    first_scheme: *mut u32,
    auth_target: *mut u32,
) -> BOOL {
    state::query_auth_schemes_impl(request, supported_schemes, first_scheme, auth_target)
}

pub unsafe extern "win64" fn WinHttpSendRequest(
    request: usize,
    headers: LPCWSTR,
    headers_len: u32,
    optional: *const u8,
    optional_len: u32,
    total_len: u32,
    context: usize,
) -> BOOL {
    let extra_headers = strings::read_wide_opt_len(headers, headers_len as i32);
    state::send_request_impl(
        request,
        extra_headers,
        optional,
        optional_len,
        total_len,
        context,
    )
}

pub unsafe extern "win64" fn WinHttpWriteData(
    request: usize,
    buffer: *const u8,
    bytes_to_write: u32,
    bytes_written: *mut u32,
) -> BOOL {
    state::write_data_impl(request, buffer, bytes_to_write, bytes_written)
}

pub unsafe extern "win64" fn WinHttpReceiveResponse(request: usize, _reserved: *mut u8) -> BOOL {
    state::receive_response_impl(request)
}

pub unsafe extern "win64" fn WinHttpQueryHeaders(
    request: usize,
    info_level: u32,
    name: LPCWSTR,
    buffer: *mut u8,
    buffer_len: *mut u32,
    index: *mut u32,
) -> BOOL {
    let custom_name = strings::read_wide_z_opt(name, DEFAULT_MAX_STR_LEN);
    state::query_headers_impl(request, info_level, custom_name, buffer, buffer_len, index, false)
}

pub unsafe extern "win64" fn WinHttpQueryDataAvailable(
    request: usize,
    bytes_available: *mut u32,
) -> BOOL {
    state::query_data_available_impl(request, bytes_available)
}

pub unsafe extern "win64" fn WinHttpReadData(
    request: usize,
    buffer: *mut u8,
    bytes_to_read: u32,
    bytes_read: *mut u32,
) -> BOOL {
    state::read_data_impl(request, buffer, bytes_to_read, bytes_read)
}

pub unsafe extern "win64" fn WinHttpCrackUrl(
    url: LPCWSTR,
    url_len: u32,
    flags: u32,
    components: *mut URL_COMPONENTSW,
) -> BOOL {
    url::crack_url_w_impl(url, url_len, flags, components, false)
}

pub unsafe extern "win64" fn WinHttpCreateUrl(
    components: *const URL_COMPONENTSW,
    flags: u32,
    url: LPWSTR,
    url_len: *mut u32,
) -> BOOL {
    url::create_url_w_impl(components, flags, url, url_len)
}

pub unsafe extern "win64" fn WinHttpCloseHandle(h_internet: usize) -> BOOL {
    callbacks::close(h_internet)
}

// ---------------------------------------------------------------------------
// Shared WinINet functions, re-exported by the dedicated WININET table.
// Their legacy WinHTTP names remain available for existing callers.
// ---------------------------------------------------------------------------

pub(super) fn wininet_offline() -> bool {
    state::is_offline_mode()
}

pub(super) fn wininet_origin(url: &str) -> Result<(bool, &str, u16), u32> {
    let parsed = url::parse_url_parts(url)?;
    Ok((parsed.is_https, &url[parsed.host_start..parsed.host_end], parsed.port))
}

pub(super) fn wininet_peer_certificates(url: &str) -> Option<std::sync::Arc<[Vec<u8>]>> {
    let (true, host, port) = wininet_origin(url).ok()? else { return None };
    let mut keys = HANDLES.keys();
    keys.sort_unstable();
    keys.into_iter().rev().find_map(|id| HANDLES.with(id, |obj| {
        let WinHttpHandle::Request(req) = obj else { return None };
        if !req.callback.wininet() { return None; }
        let peer = req.response.as_ref()?.peer_certificates.as_ref()?;
        let (true, target, destination) = wininet_origin(&req.effective_url).ok()? else { return None };
        (destination == port && target.eq_ignore_ascii_case(host)).then(|| peer.clone())
    }).flatten())
}

// Some(0) means a valid HTTP request without a response status yet.
pub(super) fn wininet_request_status(handle: usize) -> Result<Option<u16>, u32> {
    HANDLES.with(handle, |obj| {
        if !obj.callback().wininet() {
            return Err(ERROR_INVALID_HANDLE);
        }
        Ok(match obj {
            WinHttpHandle::Request(req) => Some(req.response.as_ref().map_or(0, |r| r.status_code)),
            _ => None,
        })
    }).unwrap_or(Err(ERROR_INVALID_HANDLE))
}

pub unsafe extern "win64" fn InternetGetConnectedState(flags: *mut u32, reserved: u32) -> BOOL {
    if reserved != 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if state::is_offline_mode() {
        if !flags.is_null() {
            strings::wr(flags, 0);
        }
        return FALSE;
    }
    if state::has_active_network_interface() {
        if !flags.is_null() {
            strings::wr(flags, INTERNET_CONNECTION_LAN);
        }
        TRUE
    } else {
        if !flags.is_null() {
            strings::wr(flags, 0);
        }
        FALSE
    }
}

fn validate_internet_session(access: u32, proxy: bool, flags: u32) -> bool {
    // Wine 12.0-rc2 dlls/wininet/internet.c clears both error slots
    // before validating an InternetOpen call.
    super::wininet::set_response_error(0);
    // No persistent WinINet response cache, explicit proxy transport, or
    // asynchronous WinINet session queue exists in this runtime.
    let error = if flags & 0x0100_0000 != 0 {
        12163 // ERROR_INTERNET_DISCONNECTED (INTERNET_FLAG_OFFLINE)
    } else if access == 3 || proxy || flags & 0x1000_0000 != 0 {
        err::ERROR_NOT_SUPPORTED
    } else if !matches!(access, 0 | 1 | 4) {
        ERROR_INVALID_PARAMETER
    } else {
        return true;
    };
    crate::teb::set_last_error(error);
    false
}

pub unsafe extern "win64" fn InternetOpenW(
    agent: LPCWSTR,
    access_type: u32,
    proxy: LPCWSTR,
    bypass: LPCWSTR,
    flags: u32,
) -> usize {
    if !validate_internet_session(access_type, !proxy.is_null() || !bypass.is_null(), flags) {
        return 0;
    }
    state::open_session_impl(strings::read_wide_z_opt(agent, DEFAULT_MAX_STR_LEN), true, flags, access_type)
}

pub unsafe extern "win64" fn InternetOpenA(
    agent: LPCSTR,
    access_type: u32,
    proxy: LPCSTR,
    bypass: LPCSTR,
    flags: u32,
) -> usize {
    if !validate_internet_session(access_type, !proxy.is_null() || !bypass.is_null(), flags) {
        return 0;
    }
    state::open_session_impl(strings::read_ansi_z_opt(agent, DEFAULT_MAX_STR_LEN), true, flags, access_type)
}

pub unsafe extern "win64" fn InternetConnectW(
    session: usize,
    server_name: LPCWSTR,
    server_port: u16,
    _user_name: LPCWSTR,
    _password: LPCWSTR,
    service: u32,
    _flags: u32,
    context: usize,
) -> usize {
    if service != 3 { // INTERNET_SERVICE_HTTP
        return service::connect(
            session, server_name.cast(), server_port, !_user_name.is_null() || !_password.is_null(),
            service, _flags, context, true,
        );
    }
    let Some(host) = strings::read_wide_z_opt(server_name, DEFAULT_MAX_STR_LEN) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    state::connect_impl(session, host, server_port, Some(context))
}

pub unsafe extern "win64" fn InternetConnectA(
    session: usize,
    server_name: LPCSTR,
    server_port: u16,
    _user_name: LPCSTR,
    _password: LPCSTR,
    service: u32,
    _flags: u32,
    context: usize,
) -> usize {
    if service != 3 { // INTERNET_SERVICE_HTTP
        return service::connect(
            session, server_name.cast(), server_port, !_user_name.is_null() || !_password.is_null(),
            service, _flags, context, false,
        );
    }
    let Some(host) = strings::read_ansi_z_opt(server_name, DEFAULT_MAX_STR_LEN) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    state::connect_impl(session, host, server_port, Some(context))
}

pub unsafe extern "win64" fn HttpOpenRequestW(
    connect: usize,
    verb: LPCWSTR,
    object_name: LPCWSTR,
    version: LPCWSTR,
    referrer: LPCWSTR,
    accept_types: *const LPCWSTR,
    flags: u32,
    context: usize,
) -> usize {
    let (disable, sec) = state::translate_wininet_request_flags(flags);
    state::open_request_impl(
        connect,
        strings::read_wide_z_opt(verb, DEFAULT_MAX_STR_LEN),
        strings::read_wide_z_opt(object_name, DEFAULT_MAX_STR_LEN),
        strings::read_wide_z_opt(version, DEFAULT_MAX_STR_LEN),
        strings::read_wide_z_opt(referrer, DEFAULT_MAX_STR_LEN),
        state::read_wide_z_list(accept_types),
        flags,
        disable,
        sec,
        Some(context),
    )
}

pub unsafe extern "win64" fn HttpOpenRequestA(
    connect: usize,
    verb: LPCSTR,
    object_name: LPCSTR,
    version: LPCSTR,
    referrer: LPCSTR,
    accept_types: *const LPCSTR,
    flags: u32,
    context: usize,
) -> usize {
    let (disable, sec) = state::translate_wininet_request_flags(flags);
    state::open_request_impl(
        connect,
        strings::read_ansi_z_opt(verb, DEFAULT_MAX_STR_LEN),
        strings::read_ansi_z_opt(object_name, DEFAULT_MAX_STR_LEN),
        strings::read_ansi_z_opt(version, DEFAULT_MAX_STR_LEN),
        strings::read_ansi_z_opt(referrer, DEFAULT_MAX_STR_LEN),
        state::read_ansi_z_list(accept_types),
        flags,
        disable,
        sec,
        Some(context),
    )
}

pub unsafe extern "win64" fn HttpAddRequestHeadersW(
    request: usize,
    headers: LPCWSTR,
    headers_len: u32,
    modifiers: u32,
) -> BOOL {
    WinHttpAddRequestHeaders(request, headers, headers_len, modifiers)
}

pub unsafe extern "win64" fn HttpAddRequestHeadersA(
    request: usize,
    headers: LPCSTR,
    headers_len: u32,
    modifiers: u32,
) -> BOOL {
    let Some(raw) = strings::read_ansi_opt_len(headers, headers_len as i32) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    state::add_request_headers_impl(request, &raw, modifiers)
}

pub unsafe extern "win64" fn HttpSendRequestW(
    request: usize,
    headers: LPCWSTR,
    headers_len: u32,
    optional: *const u8,
    optional_len: u32,
) -> BOOL {
    let extra = strings::read_wide_opt_len(headers, headers_len as i32);
    if state::send_request_impl(request, extra, optional, optional_len, optional_len, 0) == FALSE {
        return FALSE;
    }
    state::receive_response_impl(request)
}

pub unsafe extern "win64" fn HttpSendRequestA(
    request: usize,
    headers: LPCSTR,
    headers_len: u32,
    optional: *const u8,
    optional_len: u32,
) -> BOOL {
    let extra = strings::read_ansi_opt_len(headers, headers_len as i32);
    if state::send_request_impl(request, extra, optional, optional_len, optional_len, 0) == FALSE {
        return FALSE;
    }
    state::receive_response_impl(request)
}

pub unsafe extern "win64" fn HttpQueryInfoW(
    request: usize,
    info_level: u32,
    buffer: *mut u8,
    buffer_len: *mut u32,
    index: *mut u32,
) -> BOOL {
    let custom_name = if (info_level & 0xFFFF) == WINHTTP_QUERY_CUSTOM && !buffer.is_null() {
        let max_chars = if buffer_len.is_null() {
            DEFAULT_MAX_STR_LEN
        } else {
            ((strings::rd(buffer_len) as usize) / 2).clamp(1, DEFAULT_MAX_STR_LEN)
        };
        strings::read_wide_z_opt(buffer as LPCWSTR, max_chars)
    } else {
        None
    };
    state::query_headers_impl(request, info_level, custom_name, buffer, buffer_len, index, false)
}

pub unsafe extern "win64" fn HttpQueryInfoA(
    request: usize,
    info_level: u32,
    buffer: *mut u8,
    buffer_len: *mut u32,
    index: *mut u32,
) -> BOOL {
    let custom_name = if (info_level & 0xFFFF) == WINHTTP_QUERY_CUSTOM && !buffer.is_null() {
        let max_bytes = if buffer_len.is_null() {
            DEFAULT_MAX_STR_LEN
        } else {
            (strings::rd(buffer_len) as usize).clamp(1, DEFAULT_MAX_STR_LEN)
        };
        strings::read_ansi_z_opt(buffer as LPCSTR, max_bytes)
    } else {
        None
    };
    state::query_headers_impl(request, info_level, custom_name, buffer, buffer_len, index, true)
}

pub unsafe extern "win64" fn InternetOpenUrlW(
    session: usize,
    url: LPCWSTR,
    headers: LPCWSTR,
    headers_len: u32,
    flags: u32,
    context: usize,
) -> usize {
    let Some(url_str) = strings::read_wide_z_opt(url, DEFAULT_MAX_STR_LEN) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let hdrs = strings::read_wide_opt_len(headers, headers_len as i32);
    state::internet_open_url_impl(session, &url_str, hdrs, flags, context)
}

pub unsafe extern "win64" fn InternetOpenUrlA(
    session: usize,
    url: LPCSTR,
    headers: LPCSTR,
    headers_len: u32,
    flags: u32,
    context: usize,
) -> usize {
    let Some(url_str) = strings::read_ansi_z_opt(url, DEFAULT_MAX_STR_LEN) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let hdrs = strings::read_ansi_opt_len(headers, headers_len as i32);
    state::internet_open_url_impl(session, &url_str, hdrs, flags, context)
}

// Acquire a stable cache reference under the handle lock, then recheck
// the file and cache index without holding that lock. Never promote live
// responses to file-backed responses simply because they have a body.
pub(super) fn request_cache_file(
    handle: usize,
) -> Result<std::sync::Arc<super::wininet::RequestFile>, u32> {
    let lease = HANDLES.with(handle, |object| match object {
        WinHttpHandle::Request(req) => req.lease.clone().ok_or(err::ERROR_FILE_NOT_FOUND),
        _ => Err(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE),
    }).ok_or(ERROR_INVALID_HANDLE)??;
    lease.verify()?;
    Ok(lease)
}

// The response body is already buffered. Seeking must move the ordinary
// InternetReadFile cursor without reissuing the HTTP request or mutating
// the already received entity.
pub(super) fn seek_internet_response(
    request: usize, offset: i128, method: u32, high_part: bool,
) -> Result<u64, u32> {
    cache::verify(request)?;
    const ERROR_INTERNET_INVALID_OPERATION: u32 = 12016;
    const ERROR_NEGATIVE_SEEK: u32 = 131;
    const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;
    HANDLES.with_mut(request, |handle| {
        let WinHttpHandle::Request(req) = handle else { return Err(ERROR_INVALID_HANDLE); };
        if req.no_cache_write || !(req.verb.eq_ignore_ascii_case("GET") || req.verb.eq_ignore_ascii_case("HEAD")) {
            return Err(ERROR_INTERNET_INVALID_OPERATION);
        }
        let resp = req.response.as_mut().ok_or(ERROR_INTERNET_INVALID_OPERATION)?;
        let base = match method {
            0 => 0,
            1 => resp.read_pos as i128,
            2 => resp.body.len() as i128,
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        let position = base + offset;
        if position < 0 { return Err(ERROR_NEGATIVE_SEEK); }
        let position = usize::try_from(position).map_err(|_| ERROR_ARITHMETIC_OVERFLOW)?;
        if !high_part && position > u32::MAX as usize {
            return Err(ERROR_ARITHMETIC_OVERFLOW);
        }
        resp.read_pos = position;
        Ok(position as u64)
    }).unwrap_or(Err(ERROR_INVALID_HANDLE))
}

pub unsafe extern "win64" fn InternetReadFile(
    request: usize,
    buffer: *mut u8,
    bytes_to_read: u32,
    bytes_read: *mut u32,
) -> BOOL {
    if buffer.is_null() || bytes_read.is_null() {
        super::wininet::set_response_error(ERROR_INVALID_PARAMETER);
        if !bytes_read.is_null() {
            strings::wr(bytes_read, 0);
        }
        return FALSE;
    }
    if let Some(result) = service::read(request, buffer, bytes_to_read, bytes_read) {
        return result;
    }
    let result = WinHttpReadData(request, buffer, bytes_to_read, bytes_read);
    if result != FALSE {
        crate::teb::set_last_error(0);
    } else if crate::teb::last_error() == ERROR_INVALID_HANDLE {
        super::wininet::set_response_error(ERROR_INVALID_HANDLE);
    }
    result
}

pub unsafe extern "win64" fn InternetWriteFile(
    request: usize,
    buffer: *const u8,
    bytes_to_write: u32,
    bytes_written: *mut u32,
) -> BOOL {
    if let Some(result) = service::write(request, buffer, bytes_to_write, bytes_written) {
        return result;
    }
    WinHttpWriteData(request, buffer, bytes_to_write, bytes_written)
}

pub unsafe extern "win64" fn InternetQueryDataAvailable(
    request: usize,
    bytes_available: *mut u32,
    _flags: u32,
    _context: usize,
) -> BOOL {
    if let Some(result) = service::available(request, bytes_available, _flags, _context) {
        return result;
    }
    WinHttpQueryDataAvailable(request, bytes_available)
}

pub unsafe extern "win64" fn InternetCloseHandle(h_internet: usize) -> BOOL {
    WinHttpCloseHandle(h_internet)
}

pub unsafe extern "win64" fn InternetSetOptionW(
    h_internet: usize,
    option: u32,
    buffer: *const u8,
    buffer_len: u32,
) -> BOOL {
    internet_set_option(h_internet, option, buffer, buffer_len, false)
}

pub unsafe extern "win64" fn InternetSetOptionA(
    h_internet: usize,
    option: u32,
    buffer: *const u8,
    buffer_len: u32,
) -> BOOL {
    internet_set_option(h_internet, option, buffer, buffer_len, true)
}

unsafe fn internet_set_option(
    h_internet: usize,
    option: u32,
    buffer: *const u8,
    buffer_len: u32,
    ansi: bool,
) -> BOOL {
    const INTERNET_OPTION_END_BROWSER_SESSION: u32 = 42;
    if option == 1 { // INTERNET_OPTION_CALLBACK requires InternetSetStatusCallback.
        crate::teb::set_last_error(if h_internet == 0 {
            ERROR_WINHTTP_INCORRECT_HANDLE_TYPE
        } else if !HANDLES.contains(h_internet) {
            ERROR_INVALID_HANDLE
        } else {
            12011 // ERROR_INTERNET_OPTION_NOT_SETTABLE
        });
        return FALSE;
    }
    if option == INTERNET_OPTION_END_BROWSER_SESSION {
        // WinINet tests/http.c exercises both NULL and the InternetOpen
        // session. Do not let a stale handle or WinHTTP session clear the
        // process-wide cookie profile. No shared authorization cache exists.
        if h_internet != 0 {
            let status = HANDLES.with(h_internet, |handle| match handle {
                _ if !handle.callback().wininet() => ERROR_INVALID_HANDLE,
                WinHttpHandle::Session(_) => 0,
                _ => ERROR_WINHTTP_INCORRECT_HANDLE_TYPE,
            });
            if status != Some(0) {
                crate::teb::set_last_error(status.unwrap_or(ERROR_INVALID_HANDLE));
                return FALSE;
            }
        }
        if !buffer.is_null() || buffer_len != 0 {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        super::wininet::end_browser_session();
        return TRUE;
    }
    state::set_option_impl(
        h_internet,
        state::map_wininet_option(option),
        buffer,
        buffer_len,
        ansi,
    )
}

pub unsafe extern "win64" fn InternetQueryOptionW(
    h_internet: usize,
    option: u32,
    buffer: *mut u8,
    buffer_len: *mut u32,
) -> BOOL {
    cache::query_option(h_internet, option, buffer, buffer_len, false)
}

pub unsafe extern "win64" fn InternetQueryOptionA(
    h_internet: usize,
    option: u32,
    buffer: *mut u8,
    buffer_len: *mut u32,
) -> BOOL {
    cache::query_option(h_internet, option, buffer, buffer_len, true)
}

pub unsafe extern "win64" fn InternetCrackUrlW(
    url: LPCWSTR,
    url_len: u32,
    flags: u32,
    components: *mut URL_COMPONENTSW,
) -> BOOL {
    if let Some(result) = super::wininet::crack_other_url_w(url, url_len, flags, components) {
        return result;
    }
    url::crack_url_w_impl(url, url_len, flags, components, true)
}

pub unsafe extern "win64" fn InternetCrackUrlA(
    url: LPCSTR,
    url_len: u32,
    flags: u32,
    components: *mut URL_COMPONENTSA,
) -> BOOL {
    if let Some(result) = super::wininet::crack_other_url_a(url, url_len, flags, components) {
        return result;
    }
    url::crack_url_a_impl(url, url_len, flags, components)
}

#[cfg(test)]
mod tests;
