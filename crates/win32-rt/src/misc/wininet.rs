//! WinINet HTTP handles and URL utilities. The HTTP implementation is shared
//! with winhttp for compatibility, but WinINet has its own DLL export table.
//!
//! Based on Wine 12.0-rc2 dlls/wininet/{wininet.spec,internet.c} and include/wininet.h.
//! Copyright 1999 Corel Corporation, 2002 CodeWeavers Inc., 2002 Jaco Greeff,
//! 2002 TransGaming Technologies Inc., 2004 Mike McCormack for CodeWeavers.
//! LGPL-2.1-or-later.

use super::winhttp::{percent_escape_bytes, URL_COMPONENTSA, URL_COMPONENTSW};
use crate::strings;
use crate::types::{err, BOOL, FALSE, LPSTR, LPWSTR, TRUE};
use std::mem::size_of;

// Wine 12.0-rc2 dlls/wininet/wininet.spec marks these slots -noname.
// These keys remain internal to the ordinal table and PE address array.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#120", ptr: crate::Ptr(inet132::map_resource_to_policy as *const ()) },
    crate::Export { name: "#121", ptr: crate::Ptr(inet132::get_p3p_policy as *const ()) },
    crate::Export { name: "#122", ptr: crate::Ptr(inet132::free_p3p_object as *const ()) },
    crate::Export { name: "#123", ptr: crate::Ptr(inet132::get_p3p_request_status as *const ()) },
    crate::Export {
        name: "#101",
        ptr: crate::Ptr(connect::do_connectoids_exist as *const ()),
    },
    crate::Export {
        name: "#102",
        ptr: crate::Ptr(cache_files::get_disk_info_a as *const ()),
    },
    crate::Export {
        name: "#103",
        ptr: crate::Ptr(cache::perform_cache_operation as *const ()),
    },
    crate::Export {
        name: "#104",
        ptr: crate::Ptr(super::winhttp::check_dav_a as *const ()),
    },
    crate::Export {
        name: "#105",
        ptr: crate::Ptr(super::winhttp::check_dav_w as *const ()),
    },
    crate::Export {
        name: "#108",
        ptr: crate::Ptr(cookies::import_cookie_file_a as *const ()),
    },
    crate::Export {
        name: "#109",
        ptr: crate::Ptr(cookies::export_cookie_file_a as *const ()),
    },
    crate::Export {
        name: "#110",
        ptr: crate::Ptr(cookies::import_cookie_file_w as *const ()),
    },
    crate::Export {
        name: "#111",
        ptr: crate::Ptr(cookies::export_cookie_file_w as *const ()),
    },
    crate::Export {
        name: "HttpCheckDavCompliance",
        ptr: crate::Ptr(super::winhttp::check_dav_a as *const ()),
    },
    crate::Export {
        name: "#112",
        ptr: crate::Ptr(connect::profiles_enabled as *const ()),
    },
    crate::Export {
        name: "#116",
        ptr: crate::Ptr(cookies::is_domain_legal_cookie_domain_a as *const ()),
    },
    crate::Export {
        name: "#117",
        ptr: crate::Ptr(cookies::is_domain_legal_cookie_domain_w as *const ()),
    },
    crate::Export {
        name: "#118",
        ptr: crate::Ptr(cookies::find_p3p_policy_symbol as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (101, "#101"), (102, "#102"), (103, "#103"), (104, "#104"),
    (105, "#105"), (108, "#108"), (109, "#109"), (110, "#110"),
    (111, "#111"), (112, "#112"), (116, "#116"), (117, "#117"),
    (118, "#118"),
    (120, "#120"), (121, "#121"), (122, "#122"), (123, "#123"),
];

mod autodial638;
// @exports InternetAutodialCallback
pub use autodial638::InternetAutodialCallback;
mod cache;
mod inet132;
mod cache_files;
pub(super) use cache_files::TempFile;
pub(super) use connect::loopback as loopback_address;
pub(super) use gopher::parse as gopher_kind;

pub use super::winhttp::service::{
    FtpCommandA, FtpCommandW, FtpCreateDirectoryA, FtpCreateDirectoryW,
    FtpDeleteFileA, FtpDeleteFileW, FtpFindFirstFileA, FtpFindFirstFileW,
    FtpGetCurrentDirectoryA, FtpGetCurrentDirectoryW, FtpGetFileA, FtpGetFileEx, FtpGetFileSize, FtpGetFileW,
    FtpOpenFileA, FtpOpenFileW, FtpPutFileA, FtpPutFileEx, FtpPutFileW, FtpRemoveDirectoryA, FtpRemoveDirectoryW,
    FtpRenameFileA, FtpRenameFileW, FtpSetCurrentDirectoryA, FtpSetCurrentDirectoryW,
    GopherFindFirstFileA, GopherFindFirstFileW, GopherGetAttributeA, GopherGetAttributeW,
    GopherOpenFileA, GopherOpenFileW, InternetFindNextFileA, InternetFindNextFileW,
};
// @exports FtpCommandA FtpCommandW FtpCreateDirectoryA FtpCreateDirectoryW
// @exports FtpDeleteFileA FtpDeleteFileW FtpFindFirstFileA FtpFindFirstFileW
// @exports FtpGetCurrentDirectoryA FtpGetCurrentDirectoryW FtpGetFileA FtpGetFileEx FtpGetFileSize FtpGetFileW
// @exports FtpOpenFileA FtpOpenFileW FtpPutFileA FtpPutFileEx FtpPutFileW FtpRemoveDirectoryA FtpRemoveDirectoryW
// @exports FtpRenameFileA FtpRenameFileW FtpSetCurrentDirectoryA FtpSetCurrentDirectoryW
// @exports GopherFindFirstFileA GopherFindFirstFileW GopherGetAttributeA GopherGetAttributeW
// @exports GopherOpenFileA GopherOpenFileW InternetFindNextFileA InternetFindNextFileW

pub use cache::containers::{
    CreateUrlCacheContainerA, CreateUrlCacheContainerW, DeleteIE3Cache, DeleteUrlCacheContainerA,
    DeleteUrlCacheContainerW, DeleteWpadCacheForNetworks, FindFirstUrlCacheContainerA,
    FindFirstUrlCacheContainerW, FindNextUrlCacheContainerA, FindNextUrlCacheContainerW,
    GetUrlCacheHeaderData, IncrementUrlCacheHeaderData, LoadUrlCacheContent,
    RegisterUrlCacheNotification, RunOnceUrlCache, SetUrlCacheHeaderData, UpdateUrlCacheContentPath,
};
// @exports CreateUrlCacheContainerA CreateUrlCacheContainerW DeleteIE3Cache DeleteUrlCacheContainerA
// @exports DeleteUrlCacheContainerW DeleteWpadCacheForNetworks FindFirstUrlCacheContainerA
// @exports FindFirstUrlCacheContainerW FindNextUrlCacheContainerA FindNextUrlCacheContainerW
// @exports GetUrlCacheHeaderData IncrementUrlCacheHeaderData LoadUrlCacheContent
// @exports RegisterUrlCacheNotification RunOnceUrlCache SetUrlCacheHeaderData UpdateUrlCacheContentPath

mod nexus597;
// @exports ForceNexusLookup ForceNexusLookupExW
pub use nexus597::{ForceNexusLookup, ForceNexusLookupExW};

pub(super) use cache::{
    begin_cache_write, cache_snapshot, cached_response, cancel_cache_reservation, CachedResponse, RequestFile,
};
pub use cache::{
    CommitUrlCacheEntryA, CommitUrlCacheEntryW, CreateUrlCacheEntryA, CreateUrlCacheEntryW,
    CreateUrlCacheGroup, DeleteUrlCacheEntryA, DeleteUrlCacheEntryA as DeleteUrlCacheEntry,
    DeleteUrlCacheEntryW, DeleteUrlCacheGroup, FindCloseUrlCache, FindFirstUrlCacheEntryA,
    FindFirstUrlCacheEntryExA, FindFirstUrlCacheEntryExW, FindFirstUrlCacheEntryW,
    FindFirstUrlCacheGroup, FindNextUrlCacheEntryA, FindNextUrlCacheEntryExA,
    FindNextUrlCacheEntryExW, FindNextUrlCacheEntryW, FindNextUrlCacheGroup, FreeUrlCacheSpaceA,
    FreeUrlCacheSpaceW, GetUrlCacheConfigInfoA, GetUrlCacheConfigInfoW, GetUrlCacheEntryInfoA,
    GetUrlCacheEntryInfoExA, GetUrlCacheEntryInfoExW, GetUrlCacheEntryInfoW,
    GetUrlCacheGroupAttributeA, GetUrlCacheGroupAttributeW, InternetLockRequestFile,
    InternetUnlockRequestFile, IsUrlCacheEntryExpiredA, IsUrlCacheEntryExpiredW,
    ReadUrlCacheEntryStream, RetrieveUrlCacheEntryFileA, RetrieveUrlCacheEntryFileW,
    RetrieveUrlCacheEntryStreamA, RetrieveUrlCacheEntryStreamW, SetUrlCacheConfigInfoA,
    SetUrlCacheConfigInfoW, SetUrlCacheEntryGroupA, SetUrlCacheEntryGroupA as SetUrlCacheEntryGroup,
    SetUrlCacheEntryGroupW, SetUrlCacheEntryInfoA, SetUrlCacheEntryInfoW,
    SetUrlCacheGroupAttributeA, SetUrlCacheGroupAttributeW, UnlockUrlCacheEntryFileA,
    UnlockUrlCacheEntryFileA as UnlockUrlCacheEntryFile, UnlockUrlCacheEntryFileW,
    UnlockUrlCacheEntryStream,
};
// @exports CommitUrlCacheEntryA CommitUrlCacheEntryW CreateUrlCacheEntryA CreateUrlCacheEntryW
// @exports CreateUrlCacheGroup DeleteUrlCacheEntry DeleteUrlCacheEntryA DeleteUrlCacheEntryW
// @exports DeleteUrlCacheGroup FindCloseUrlCache FindFirstUrlCacheEntryA FindFirstUrlCacheEntryExA
// @exports FindFirstUrlCacheEntryExW FindFirstUrlCacheEntryW FindFirstUrlCacheGroup
// @exports FindNextUrlCacheEntryA FindNextUrlCacheEntryExA FindNextUrlCacheEntryExW
// @exports FindNextUrlCacheEntryW FindNextUrlCacheGroup FreeUrlCacheSpaceA FreeUrlCacheSpaceW
// @exports GetUrlCacheConfigInfoA GetUrlCacheConfigInfoW GetUrlCacheEntryInfoA
// @exports GetUrlCacheEntryInfoExA GetUrlCacheEntryInfoExW GetUrlCacheEntryInfoW
// @exports GetUrlCacheGroupAttributeA GetUrlCacheGroupAttributeW InternetLockRequestFile
// @exports InternetUnlockRequestFile IsUrlCacheEntryExpiredA IsUrlCacheEntryExpiredW
// @exports ReadUrlCacheEntryStream RetrieveUrlCacheEntryFileA RetrieveUrlCacheEntryFileW
// @exports RetrieveUrlCacheEntryStreamA RetrieveUrlCacheEntryStreamW SetUrlCacheConfigInfoA
// @exports SetUrlCacheConfigInfoW SetUrlCacheEntryGroup SetUrlCacheEntryGroupA
// @exports SetUrlCacheEntryGroupW SetUrlCacheEntryInfoA SetUrlCacheEntryInfoW
// @exports SetUrlCacheGroupAttributeA SetUrlCacheGroupAttributeW UnlockUrlCacheEntryFile
// @exports UnlockUrlCacheEntryFileA UnlockUrlCacheEntryFileW UnlockUrlCacheEntryStream

mod callbacks;
pub use callbacks::{
    InternetSetStatusCallbackA, InternetSetStatusCallbackA as InternetSetStatusCallback,
    InternetSetStatusCallbackW,
};
// @exports InternetSetStatusCallback InternetSetStatusCallbackA InternetSetStatusCallbackW

mod connect;
pub use connect::{
    DetectAutoProxyUrl, InternetAttemptConnect, InternetAutodial, InternetAutodialHangup,
    InternetCheckConnectionA, InternetCheckConnectionW, InternetDebugGetLocalTime,
    InternetDialA, InternetDialA as InternetDial, InternetDialW, InternetGoOnlineA,
    InternetGoOnlineA as InternetGoOnline, InternetGoOnlineW, InternetHangUp,
    InternetInitializeAutoProxyDll, InternetSetDialStateA, InternetSetDialStateA as InternetSetDialState,
    InternetSetDialStateW, ResumeSuspendedDownload,
};
// @exports DetectAutoProxyUrl InternetAttemptConnect InternetAutodial InternetAutodialHangup
// @exports InternetCheckConnectionA InternetCheckConnectionW InternetDebugGetLocalTime
// @exports InternetDial InternetDialA InternetDialW InternetGoOnline InternetGoOnlineA InternetGoOnlineW
// @exports InternetHangUp InternetInitializeAutoProxyDll InternetSetDialState InternetSetDialStateA
// @exports InternetSetDialStateW ResumeSuspendedDownload

mod cookies;
pub(super) use cookies::end_browser_session;
pub use cookies::{
    InternetClearAllPerSiteCookieDecisions, InternetEnumPerSiteCookieDecisionA,
    InternetEnumPerSiteCookieDecisionW, InternetGetCookieA, InternetGetCookieExA,
    InternetGetCookieExW, InternetGetCookieW, InternetGetPerSiteCookieDecisionA,
    InternetGetPerSiteCookieDecisionW, InternetSetCookieA, InternetSetCookieExA,
    InternetSetCookieExW, InternetSetCookieW, InternetSetPerSiteCookieDecisionA,
    InternetSetPerSiteCookieDecisionW, PrivacyGetZonePreferenceW, PrivacySetZonePreferenceW,
};
// @exports InternetClearAllPerSiteCookieDecisions InternetEnumPerSiteCookieDecisionA
// @exports InternetEnumPerSiteCookieDecisionW InternetGetCookieA InternetGetCookieExA
// @exports InternetGetCookieExW InternetGetCookieW InternetGetPerSiteCookieDecisionA
// @exports InternetGetPerSiteCookieDecisionW InternetSetCookieA InternetSetCookieExA
// @exports InternetSetCookieExW InternetSetCookieW InternetSetPerSiteCookieDecisionA
// @exports InternetSetPerSiteCookieDecisionW PrivacyGetZonePreferenceW PrivacySetZonePreferenceW

mod crack;
pub(super) use crack::{crack_other_url_a, crack_other_url_w};

mod gopher;
pub use gopher::{
    GopherCreateLocatorA, GopherCreateLocatorW, GopherGetLocatorTypeA, GopherGetLocatorTypeW,
};
// @exports GopherCreateLocatorA GopherCreateLocatorW GopherGetLocatorTypeA GopherGetLocatorTypeW

mod proxy;
pub use proxy::IsHostInProxyBypassList;
// @exports IsHostInProxyBypassList

mod response;
pub(super) use response::{set_response_error, set_server_response};
pub use response::{InternetGetLastResponseInfoA, InternetGetLastResponseInfoW};
// @exports InternetGetLastResponseInfoA InternetGetLastResponseInfoW

mod security;
pub use security::{
    CreateMD5SSOHash, InternetAlgIdToStringA, InternetAlgIdToStringW, InternetErrorDlg,
    InternetFortezzaCommand, InternetGetCertByURLA,
    InternetGetCertByURLA as InternetGetCertByURL, InternetGetSecurityInfoByURLA,
    InternetGetSecurityInfoByURLA as InternetGetSecurityInfoByURL, InternetGetSecurityInfoByURLW,
    InternetQueryFortezzaStatus, InternetSecurityProtocolToStringA, InternetSecurityProtocolToStringW,
    InternetShowSecurityInfoByURLA, InternetShowSecurityInfoByURLA as InternetShowSecurityInfoByURL,
    InternetShowSecurityInfoByURLW, ParseX509EncodedCertificateForListBoxEntry, ShowClientAuthCerts,
    ShowSecurityInfo, ShowX509EncodedCertificate,
};
// @exports CreateMD5SSOHash InternetAlgIdToStringA InternetAlgIdToStringW InternetErrorDlg
// @exports InternetFortezzaCommand InternetGetCertByURL InternetGetCertByURLA
// @exports InternetGetSecurityInfoByURL InternetGetSecurityInfoByURLA
// @exports InternetGetSecurityInfoByURLW InternetQueryFortezzaStatus InternetSecurityProtocolToStringA
// @exports InternetSecurityProtocolToStringW InternetShowSecurityInfoByURL InternetShowSecurityInfoByURLA
// @exports InternetShowSecurityInfoByURLW ParseX509EncodedCertificateForListBoxEntry ShowClientAuthCerts
// @exports ShowSecurityInfo ShowX509EncodedCertificate

mod zones;
pub use zones::{
    InternetConfirmZoneCrossingA, InternetConfirmZoneCrossingA as InternetConfirmZoneCrossing,
    InternetConfirmZoneCrossingW, UrlZonesDetach,
};
// @exports UrlZonesDetach
// @exports InternetConfirmZoneCrossing InternetConfirmZoneCrossingA InternetConfirmZoneCrossingW

pub use super::winhttp::upload::{
    HttpEndRequestA, HttpEndRequestW, HttpSendRequestExA, HttpSendRequestExW,
    InternetWriteFileExA, InternetWriteFileExW,
};
// @exports HttpEndRequestA HttpEndRequestW HttpSendRequestExA HttpSendRequestExW
// @exports InternetWriteFileExA InternetWriteFileExW

pub use super::winhttp::{
    HttpAddRequestHeadersA, HttpAddRequestHeadersW, HttpOpenRequestA, HttpOpenRequestW,
    HttpQueryInfoA, HttpQueryInfoW, HttpSendRequestA, HttpSendRequestW, InternetCloseHandle,
    InternetConnectA, InternetConnectW, InternetCrackUrlA, InternetCrackUrlW,
    InternetGetConnectedState, InternetOpenA, InternetOpenUrlA, InternetOpenUrlW, InternetOpenW,
    InternetQueryDataAvailable, InternetQueryOptionA, InternetQueryOptionW, InternetReadFile,
    InternetSetOptionA, InternetSetOptionW, InternetTimeFromSystemTime,
    InternetTimeFromSystemTimeA, InternetTimeFromSystemTimeW, InternetTimeToSystemTime,
    InternetTimeToSystemTimeA, InternetTimeToSystemTimeW, InternetWriteFile,
};
// @exports HttpAddRequestHeadersA HttpAddRequestHeadersW HttpOpenRequestA HttpOpenRequestW
// @exports HttpQueryInfoA HttpQueryInfoW HttpSendRequestA HttpSendRequestW InternetCloseHandle
// @exports InternetConnectA InternetConnectW InternetCrackUrlA InternetCrackUrlW
// @exports InternetGetConnectedState InternetOpenA InternetOpenUrlA InternetOpenUrlW InternetOpenW
// @exports InternetQueryDataAvailable InternetQueryOptionA InternetQueryOptionW InternetReadFile
// @exports InternetSetOptionA InternetSetOptionW InternetTimeFromSystemTime
// @exports InternetTimeFromSystemTimeA InternetTimeFromSystemTimeW InternetTimeToSystemTime
// @exports InternetTimeToSystemTimeA InternetTimeToSystemTimeW InternetWriteFile

use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, LPCSTR, LPCWSTR, S_OK};

const ICU_NO_ENCODE: u32 = 0x2000_0000;
const ICU_DECODE: u32 = 0x1000_0000;
const ICU_NO_META: u32 = 0x0800_0000;
const ICU_ENCODE_SPACES_ONLY: u32 = 0x0400_0000;
const ICU_BROWSER_MODE: u32 = 0x0200_0000;
const ICU_ENCODE_PERCENT: u32 = 0x1000;

fn canonical_flags(flags: u32) -> u32 {
    // SHLWAPI uses the inverse sense for ICU_NO_ENCODE. Only the
    // documented ICU flags share their meaning with shell URL flags.
    const URL_WININET_COMPATIBILITY: u32 = 0x8000_0000;
    let translated = flags
        & (ICU_BROWSER_MODE
            | ICU_DECODE
            | ICU_ENCODE_PERCENT
            | ICU_ENCODE_SPACES_ONLY
            | ICU_NO_ENCODE
            | ICU_NO_META);
    URL_WININET_COMPATIBILITY | (translated ^ ICU_NO_ENCODE)
}

fn url_result(result: HRESULT) -> BOOL {
    match result {
        S_OK => TRUE,
        E_POINTER => fail(err::ERROR_INSUFFICIENT_BUFFER),
        E_INVALIDARG => fail(err::ERROR_INVALID_PARAMETER),
        _ => fail(12005), // ERROR_INTERNET_INVALID_URL
    }
}

pub unsafe extern "win64" fn InternetCanonicalizeUrlA(
    url: LPCSTR,
    out: LPSTR,
    len: *mut u32,
    flags: u32,
) -> BOOL {
    url_result(super::shlwapi::UrlCanonicalizeA(
        url,
        out,
        len,
        canonical_flags(flags),
    ))
}

pub unsafe extern "win64" fn InternetCanonicalizeUrlW(
    url: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
    flags: u32,
) -> BOOL {
    url_result(super::shlwapi::UrlCanonicalizeW(
        url,
        out,
        len,
        canonical_flags(flags),
    ))
}

pub unsafe extern "win64" fn InternetCombineUrlA(
    base: LPCSTR,
    relative: LPCSTR,
    out: LPSTR,
    len: *mut u32,
    flags: u32,
) -> BOOL {
    url_result(super::shlwapi::UrlCombineA(
        base,
        relative,
        out,
        len,
        flags ^ ICU_NO_ENCODE,
    ))
}

pub unsafe extern "win64" fn InternetCombineUrlW(
    base: LPCWSTR,
    relative: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
    flags: u32,
) -> BOOL {
    url_result(super::shlwapi::UrlCombineW(
        base,
        relative,
        out,
        len,
        flags ^ ICU_NO_ENCODE,
    ))
}

const ICU_ESCAPE: u32 = 0x8000_0000;

fn fail(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn response_failure(code: u32) -> BOOL {
    set_response_error(code);
    FALSE
}

pub(super) unsafe fn guest_text(ptr: *const u8, wide: bool) -> Result<String, u32> {
    if ptr.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // Never truncate an unterminated attribute list or turn malformed host
    // names into the same lossy replacement string.
    if wide {
        let units = strings::read_wide_units_z(ptr.cast(), strings::DEFAULT_MAX_STR_LEN);
        if units.len() == strings::DEFAULT_MAX_STR_LEN {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_PARAMETER)
    } else {
        let bytes = strings::read_ansi_bytes_z(ptr, strings::DEFAULT_MAX_STR_LEN);
        if bytes.len() == strings::DEFAULT_MAX_STR_LEN {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        String::from_utf8(bytes).map_err(|_| err::ERROR_INVALID_PARAMETER)
    }
}

fn scheme_name(scheme: i32) -> Option<&'static str> {
    // WinINet and WinHTTP use different INTERNET_SCHEME values.
    Some(match scheme {
        0 | 3 => "http",
        1 => "ftp",
        2 => "gopher",
        4 => "https",
        5 => "file",
        6 => "news",
        7 => "mailto",
        8 => "socks",
        9 => "javascript",
        10 => "vbscript",
        11 => "res",
        _ => return None,
    })
}

// URL_COMPONENTSA and URL_COMPONENTSW have identical Win64 offsets. The
// pointed-to strings and counted lengths are interpreted at their ABI width.
const _: () = assert!(size_of::<URL_COMPONENTSA>() == size_of::<URL_COMPONENTSW>());

unsafe fn create_url(
    components: *const URL_COMPONENTSW,
    flags: u32,
    dst: *mut u8,
    length: *mut u32,
    wide: bool,
) -> BOOL {
    if components.is_null()
        || length.is_null()
        || components.cast::<u32>().read_unaligned() as usize != size_of::<URL_COMPONENTSW>()
    {
        // The ANSI wrapper validates its top-level arguments itself. Wine
        // records failures after conversion in the W implementation.
        return if wide {
            response_failure(err::ERROR_INVALID_PARAMETER)
        } else {
            fail(err::ERROR_INVALID_PARAMETER)
        };
    }
    let c = components.read_unaligned();
    if c.lpsz_user_name.is_null() && !c.lpsz_password.is_null() {
        return response_failure(err::ERROR_INVALID_PARAMETER);
    }
    // Assemble bytes first. The A export can recompose counted slices
    // returned by InternetCrackUrlA even when they are not UTF-8. Wide
    // components use the runtime's UTF-8 conversion before escaping.
    let mut omitted = 0;
    let mut read = |ptr: *const u16, n: u32| -> Result<Option<Vec<u8>>, u32> {
        if ptr.is_null() {
            return Ok(None);
        }
        let bound = if n == 0 {
            strings::DEFAULT_MAX_STR_LEN
        } else {
            n as usize
        };
        if bound > strings::DEFAULT_MAX_STR_LEN {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let value = if wide {
            let units = strings::read_wide_units_z(ptr, bound);
            if n == 0 && units.len() == bound {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            String::from_utf16(&units)
                .map_err(|_| err::ERROR_INVALID_PARAMETER)?
                .into_bytes()
        } else {
            let mut bytes = strings::read_ansi_bytes_z(ptr.cast(), bound);
            if n == 0 && bytes.len() == bound {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            if n != 0 && bytes.len() < bound {
                // InternetCreateUrlA sizes the counted fields before its
                // final NUL-terminated conversion. Keep one marker and count
                // any remaining space without reading beyond the string.
                bytes.push(0);
                omitted += bound - bytes.len();
            }
            bytes
        };
        Ok(Some(value))
    };
    let mut build = || -> Result<Vec<u8>, u32> {
        let mut url = match read(c.lpsz_scheme, c.dw_scheme_length)? {
            Some(s) => s,
            None => scheme_name(c.n_scheme)
                .ok_or(err::ERROR_INVALID_PARAMETER)?
                .as_bytes()
                .to_vec(),
        };
        let scheme = url.strip_suffix(&[0]).unwrap_or(&url);
        let default_port = match scheme.to_ascii_lowercase().as_slice() {
            b"ftp" => 21,
            b"gopher" => 70,
            b"http" => 80,
            b"https" => 443,
            _ => 0,
        };
        let host = read(c.lpsz_host_name, c.dw_host_name_length)?;
        if default_port != 0 || scheme.eq_ignore_ascii_case(b"file") || host.is_some() {
            url.extend_from_slice(b"://");
        } else {
            url.push(b':');
        }
        if let Some(user) = read(c.lpsz_user_name, c.dw_user_name_length)? {
            url.extend_from_slice(&user);
            if let Some(password) = read(c.lpsz_password, c.dw_password_length)? {
                url.push(b':');
                url.extend_from_slice(&password);
            }
            url.push(b'@');
        }
        let path = read(c.lpsz_url_path, c.dw_url_path_length)?;
        if let Some(host) = host {
            url.extend_from_slice(&host);
            if c.n_port != 0 && c.n_port != default_port {
                url.push(b':');
                url.extend_from_slice(c.n_port.to_string().as_bytes());
            }
            if path.as_ref().is_some_and(|s| !s.starts_with(b"/")) {
                url.push(b'/');
            }
        }
        for part in [path, read(c.lpsz_extra_info, c.dw_extra_info_length)?]
            .into_iter()
            .flatten()
        {
            if flags & ICU_ESCAPE != 0 {
                let text = part.strip_suffix(&[0]).unwrap_or(&part);
                url.extend_from_slice(percent_escape_bytes(text).as_bytes());
                url.extend_from_slice(&part[text.len()..]);
            } else {
                url.extend_from_slice(&part);
            }
        }
        Ok(url)
    };
    let url = match build() {
        Ok(s) => s,
        Err(code) => return response_failure(code),
    };
    let text = if wide {
        match std::str::from_utf8(&url) {
            Ok(text) => Some(text),
            Err(_) => return response_failure(err::ERROR_INVALID_PARAMETER),
        }
    } else {
        None
    };
    let chars = text.map_or_else(|| url.len() + omitted, |s| s.encode_utf16().count());
    // A successful size is in TCHARs without NUL. WinINet reports *bytes*
    // including the terminator on a short buffer, even for the W export.
    if dst.is_null() || length.read_unaligned() as usize <= chars {
        let bytes = (chars + 1) * if wide { 2 } else { 1 };
        length.write_unaligned(bytes as u32);
        return response_failure(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if let Some(text) = text {
        strings::write_wide_z(dst.cast(), chars + 1, text);
    } else {
        let visible = url.iter().position(|&b| b == 0).unwrap_or(url.len());
        std::ptr::copy_nonoverlapping(url.as_ptr(), dst, visible);
        dst.add(visible).write_unaligned(0);
    }
    length.write_unaligned(chars as u32);
    TRUE
}

pub unsafe extern "win64" fn InternetCreateUrlA(
    components: *const URL_COMPONENTSA,
    flags: u32,
    url: LPSTR,
    length: *mut u32,
) -> BOOL {
    create_url(components.cast(), flags, url, length, false)
}

pub unsafe extern "win64" fn InternetCreateUrlW(
    components: *const URL_COMPONENTSW,
    flags: u32,
    url: LPWSTR,
    length: *mut u32,
) -> BOOL {
    create_url(components, flags, url.cast(), length, true)
}

unsafe fn connection_name(
    status: *mut u32,
    name: *mut u8,
    len: u32,
    reserved: u32,
    wide: bool,
) -> BOOL {
    if reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let connected = InternetGetConnectedState(status, reserved);
    if !name.is_null() && len != 0 {
        let text = if connected == TRUE {
            "LAN Connection"
        } else {
            ""
        };
        if wide {
            strings::write_wide_z(name.cast(), len as usize, text);
        } else {
            strings::write_ansi_z(name, len as usize, text);
        }
    }
    connected
}

pub unsafe extern "win64" fn InternetGetConnectedStateExA(
    status: *mut u32,
    name: LPSTR,
    len: u32,
    reserved: u32,
) -> BOOL {
    connection_name(status, name, len, reserved, false)
}

pub unsafe extern "win64" fn InternetGetConnectedStateExW(
    status: *mut u32,
    name: LPWSTR,
    len: u32,
    reserved: u32,
) -> BOOL {
    connection_name(status, name.cast(), len, reserved, true)
}

pub use InternetGetConnectedStateExA as InternetGetConnectedStateEx;
// @exports InternetGetConnectedStateEx

unsafe fn set_option_ex(
    handle: usize,
    option: u32,
    buf: *const u8,
    len: u32,
    flags: u32,
    wide: bool,
) -> BOOL {
    // ISO_GLOBAL and ISO_REGISTRY would change settings outside this handle.
    // Do not silently downgrade those requests to a per-handle update.
    if flags & !3 != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if flags != 0 {
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    if wide {
        InternetSetOptionW(handle, option, buf, len)
    } else {
        InternetSetOptionA(handle, option, buf, len)
    }
}

pub unsafe extern "win64" fn InternetSetOptionExA(
    handle: usize,
    option: u32,
    buf: *const u8,
    len: u32,
    flags: u32,
) -> BOOL {
    set_option_ex(handle, option, buf, len, flags, false)
}

pub unsafe extern "win64" fn InternetSetOptionExW(
    handle: usize,
    option: u32,
    buf: *const u8,
    len: u32,
    flags: u32,
) -> BOOL {
    set_option_ex(handle, option, buf, len, flags, true)
}

// Win64 INTERNET_BUFFERSA and INTERNET_BUFFERSW are both 56 bytes.
// As in Wine's dlls/wininet/internet.c, a read updates dwBufferLength in
// place and leaves reserved fields, the header and Next untouched.
unsafe fn read_file_ex(request: usize, buffers: *mut u8, flags: u32) -> BOOL {
    const IRF_ASYNC: u32 = 1;
    const IRF_SYNC: u32 = 4;
    const IRF_NO_WAIT: u32 = 8;
    if buffers.is_null() || buffers.cast::<u32>().read_unaligned() != 56
        || flags & !(IRF_ASYNC | IRF_SYNC | IRF_NO_WAIT) != 0
        || flags & (IRF_ASYNC | IRF_SYNC) == (IRF_ASYNC | IRF_SYNC)
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let buffer = buffers.add(32).cast::<*mut u8>().read_unaligned();
    let length = buffers.add(40).cast::<u32>();
    // Responses are fully buffered before the read handle becomes ready.
    // IRF_USE_CONTEXT and IRF_NO_WAIT have the same value in wininet.h.
    // Immediate completion requires no callback and leaves the handle's
    // context unchanged even when IRF_ASYNC is requested.
    InternetReadFile(request, buffer, length.read_unaligned(), length)
}

pub unsafe extern "win64" fn InternetReadFileExA(
    request: usize, buffers: *mut u8, flags: u32, _context: usize,
) -> BOOL {
    read_file_ex(request, buffers, flags)
}

pub unsafe extern "win64" fn InternetReadFileExW(
    request: usize, buffers: *mut u8, flags: u32, _context: usize,
) -> BOOL {
    read_file_ex(request, buffers, flags)
}

pub unsafe extern "win64" fn InternetSetFilePointer(
    request: usize, distance: i32, high: *mut i32, method: u32, context: usize,
) -> u32 {
    if context != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return u32::MAX;
    }
    let offset = if high.is_null() {
        if method == 0 { distance as u32 as i128 } else { distance as i128 }
    } else {
        let bits = ((high.read_unaligned() as u32 as u64) << 32) | distance as u32 as u64;
        if method == 0 { bits as i128 } else { bits as i64 as i128 }
    };
    match super::winhttp::seek_internet_response(request, offset, method, !high.is_null()) {
        Ok(position) => {
            if !high.is_null() { high.write_unaligned((position >> 32) as i32); }
            // 0xffffffff is also a legal low DWORD on success.
            crate::teb::set_last_error(0);
            position as u32
        }
        Err(error) => {
            crate::teb::set_last_error(error);
            u32::MAX
        }
    }
}

#[cfg(test)]
pub(in crate::misc) mod tests {
    use super::*;

    pub(in crate::misc) fn mount_content_cache() -> crate::path::tests::TempMount {
        crate::path::tests::temp_mount(&cache_files::directory(0x20).unwrap())
    }

    #[test]
    fn canonicalization_maps_wininet_flags_and_combines_relative_paths() {
        unsafe {
            let input = c"http://example.org/%27/ /./>/#>  ".as_ptr().cast();
            let mut dst = [0xa5u8; 128];
            for (flags, expected) in [
                (0, "http://example.org/%27/%20/%3E/#>"),
                (ICU_DECODE, "http://example.org/'/%20/%3E/#>"),
                (ICU_ENCODE_PERCENT, "http://example.org/%2527/%20/%3E/#>"),
                (ICU_ENCODE_SPACES_ONLY, "http://example.org/%27/%20/>/#>"),
                (ICU_NO_ENCODE, "http://example.org/%27/ />/#>"),
                (ICU_NO_META, "http://example.org/%27/%20/./%3E/#>"),
            ] {
                let mut cap = 1;
                assert_eq!(
                    InternetCanonicalizeUrlA(input, dst.as_mut_ptr(), &mut cap, flags),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(cap as usize, expected.len() + 1);
                assert_eq!(
                    InternetCanonicalizeUrlA(input, dst.as_mut_ptr(), &mut cap, flags),
                    TRUE
                );
                assert_eq!(strings::from_ansi(dst.as_ptr()), expected);
                assert_eq!(cap as usize, expected.len());
            }
            let base = strings::to_wide_z("http://example.org/a/b");
            let rel = strings::to_wide_z("../a b");
            let mut output = [0xa5u8; 260];
            let w = output.as_mut_ptr().add(1).cast::<u16>();
            let mut n = 128;
            assert_eq!(
                InternetCombineUrlW(base.as_ptr(), rel.as_ptr(), w, &mut n, 0),
                TRUE
            );
            assert_eq!(strings::read_wide_z(w, 128), "http://example.org/a%20b");
            assert_eq!(output[0], 0xa5);
        }
    }

    #[test]
    fn wininet_create_url_counts_characters_and_returns_required_bytes() {
        unsafe {
            let host = strings::to_wide_z("example.invalid");
            let path = strings::to_wide_z("a b");
            let mut c: URL_COMPONENTSW = std::mem::zeroed();
            c.dw_struct_size = size_of::<URL_COMPONENTSW>() as u32;
            c.n_scheme = 4;
            c.n_port = 443;
            c.lpsz_host_name = host.as_ptr().cast_mut();
            c.lpsz_url_path = path.as_ptr().cast_mut();
            let mut input = [0u8; size_of::<URL_COMPONENTSW>() + 1];
            let components = input.as_mut_ptr().add(1).cast::<URL_COMPONENTSW>();
            components.write_unaligned(c);
            let mut output = [0xa5u8; 130];
            let out = output.as_mut_ptr().add(1).cast::<u16>();
            let mut storage = [0u8; 5];
            let len = storage.as_mut_ptr().add(1).cast::<u32>();
            let expected = "https://example.invalid/a%20b";
            let count = expected.len() as u32;
            len.write_unaligned(count);
            assert_eq!(InternetCreateUrlW(components, ICU_ESCAPE, out, len), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(len.read_unaligned(), (count + 1) * 2);
            assert_eq!(output, [0xa5; 130]);
            len.write_unaligned(count + 1);
            assert_eq!(InternetCreateUrlW(components, ICU_ESCAPE, out, len), TRUE);
            assert_eq!(len.read_unaligned(), count);
            assert_eq!(strings::read_wide_z(out, 64), expected);
            assert_eq!((output[0], output[129]), (0xa5, 0xa5));
            // A counted path must not consume the next character or split
            // a surrogate pair. ICU_USERNAME is obsolete and ignored.
            const ICU_USERNAME: u32 = 0x4000_0000;
            let path = strings::to_wide_z("🚢suffix");
            let query = strings::to_wide_z("?q=é%");
            c.lpsz_url_path = path.as_ptr().cast_mut();
            c.dw_url_path_length = 1;
            c.lpsz_extra_info = query.as_ptr().cast_mut();
            components.write_unaligned(c);
            output.fill(0xa5);
            len.write_unaligned(64);
            assert_eq!(InternetCreateUrlW(components, ICU_ESCAPE, out, len), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(len.read_unaligned(), 64);
            assert_eq!(output, [0xa5; 130]);
            c.dw_url_path_length = 2;
            components.write_unaligned(c);
            assert_eq!(InternetCreateUrlW(components, ICU_ESCAPE | ICU_USERNAME, out, len), TRUE);
            let expected = "https://example.invalid/%F0%9F%9A%A2?q=%C3%A9%25";
            assert_eq!(strings::read_wide_z(out, 64), expected);
            assert_eq!(len.read_unaligned() as usize, expected.len());
            assert_eq!((output[0], output[129]), (0xa5, 0xa5));

            let mut a: URL_COMPONENTSA = std::mem::zeroed();
            a.dw_struct_size = size_of::<URL_COMPONENTSA>() as u32;
            a.n_scheme = 3;
            a.lpsz_scheme = b"aboutignored".as_ptr().cast_mut();
            a.dw_scheme_length = 5;
            a.lpsz_url_path = b"blank!!!".as_ptr().cast_mut();
            a.dw_url_path_length = 5;
            a.n_port = 8080;
            len.write_unaligned(64);
            assert_eq!(InternetCreateUrlA(&a, 0, out.cast(), len), TRUE);
            assert_eq!(strings::from_ansi(out.cast()), "about:blank");
            assert_eq!(len.read_unaligned(), 11);
            a.lpsz_password = b"\0".as_ptr().cast_mut();
            assert_eq!(InternetCreateUrlA(&a, 0, out.cast(), len), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(len.read_unaligned(), 11);
        }
    }

    #[test]
    fn create_url_ansi_counts_declared_fields_but_stops_output_at_the_first_nul() {
        // Wine tests/url.c, InternetCreateUrlA_test, CREATE_URL3 and
        // CREATE_URL5. A caller reuses lengths after clearing field data.
        unsafe {
            let mut parts: URL_COMPONENTSA = std::mem::zeroed();
            parts.dw_struct_size = size_of::<URL_COMPONENTSA>() as u32;
            parts.n_scheme = 3;
            parts.n_port = 80;
            parts.lpsz_host_name = c"www.example.invalid".as_ptr().cast_mut().cast();
            parts.lpsz_url_path = c"/path".as_ptr().cast_mut().cast();
            parts.dw_user_name_length = 5;
            parts.dw_password_length = 3;
            let full = "http://guest:tag@www.example.invalid/path";
            for (user, password, visible) in [
                (c"guest", c"tag", full),
                (c"guest", c"", "http://guest:"),
                (c"", c"tag", "http://"),
                (c"", c"", "http://"),
            ] {
                parts.lpsz_user_name = user.as_ptr().cast_mut().cast();
                parts.lpsz_password = password.as_ptr().cast_mut().cast();
                let mut data = [0xddu8; 72];
                let out = data.as_mut_ptr().add(1);
                let mut len = full.len() as u32;
                assert_eq!(InternetCreateUrlA(&parts, 0, out, &mut len), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(len as usize, full.len() + 1);
                assert_eq!(data, [0xdd; 72]);
                assert_eq!(InternetCreateUrlA(&parts, 0, out, &mut len), TRUE);
                assert_eq!(len as usize, full.len());
                assert_eq!(strings::read_ansi_z(out, full.len() + 1), visible);
                assert_eq!(data[0], 0xdd);
                assert!(data[visible.len() + 2..].iter().all(|&b| b == 0xdd));
            }
        }
    }

    #[test]
    fn extended_wininet_options_preserve_handle_scope_and_invalid_state_outputs() {
        unsafe {
            let null = std::ptr::null();
            let session = InternetOpenA(null, 1, null, null, 0);
            assert_ne!(session, 0);
            let val = 4321u32.to_ne_bytes();
            assert_eq!(InternetSetOptionExA(session, 2, val.as_ptr(), 4, 0), TRUE);
            assert_eq!(InternetSetOptionExW(session, 2, val.as_ptr(), 4, 4), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(InternetSetOptionExW(session, 2, val.as_ptr(), 4, 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let mut out = [0u8; 4];
            let mut len = 4;
            assert_eq!(
                InternetQueryOptionW(session, 2, out.as_mut_ptr(), &mut len),
                TRUE
            );
            assert_eq!(out, val);
            assert_eq!(InternetCloseHandle(session), TRUE);
            let mut status = 0xa5a5a5a5;
            let mut name = [0x99u8; 16];
            assert_eq!(
                InternetGetConnectedStateEx(&mut status, name.as_mut_ptr(), 16, 1),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(status, 0xa5a5a5a5);
            assert_eq!(name, [0x99; 16]);
        }
    }

    #[test]
    fn typed_cookie_and_cache_exports_are_local_to_wininet() {
        use crate::types::{FILETIME, HANDLE, HWND};
        use std::ffi::c_void;

        macro_rules! check {
            ($name:ident, ($($arg:ty),*) -> $out:ty) => {{
                let entry: unsafe extern "win64" fn($($arg),*) -> $out = $name;
                assert_eq!(crate::lookup("wininet.dll", stringify!($name)), Some(entry as *const ()));
                assert!(crate::lookup("winhttp.dll", stringify!($name)).is_none());
            }};
        }
        check!(InternetConfirmZoneCrossing, (HWND, LPSTR, LPSTR, BOOL) -> u32);
        check!(InternetConfirmZoneCrossingA, (HWND, LPSTR, LPSTR, BOOL) -> u32);
        check!(InternetConfirmZoneCrossingW, (HWND, LPWSTR, LPWSTR, BOOL) -> u32);
        assert_eq!(
            crate::lookup("wininet.dll", "InternetConfirmZoneCrossing"),
            Some(InternetConfirmZoneCrossingA as *const ())
        );
        check!(InternetGetConnectedStateEx, (*mut u32, LPSTR, u32, u32) -> BOOL);
        check!(InternetGetConnectedStateExA, (*mut u32, LPSTR, u32, u32) -> BOOL);
        assert_eq!(
            crate::lookup("wininet.dll", "InternetGetConnectedStateEx"),
            Some(InternetGetConnectedStateExA as *const ())
        );
        check!(InternetLockRequestFile, (usize, *mut HANDLE) -> BOOL);
        check!(InternetUnlockRequestFile, (HANDLE) -> BOOL);
        check!(InternetGetLastResponseInfoA, (*mut u32, LPSTR, *mut u32) -> BOOL);
        check!(InternetGetLastResponseInfoW, (*mut u32, LPWSTR, *mut u32) -> BOOL);
        check!(InternetSetStatusCallback, (usize, usize) -> usize);
        check!(InternetSetStatusCallbackA, (usize, usize) -> usize);
        check!(InternetSetStatusCallbackW, (usize, usize) -> usize);
        assert_eq!(
            crate::lookup("wininet.dll", "InternetSetStatusCallback"),
            Some(InternetSetStatusCallbackA as *const ())
        );
        check!(GopherCreateLocatorA, (LPCSTR, u16, LPCSTR, LPCSTR, u32, LPSTR, *mut u32) -> BOOL);
        check!(GopherCreateLocatorW, (LPCWSTR, u16, LPCWSTR, LPCWSTR, u32, LPWSTR, *mut u32) -> BOOL);
        check!(GopherGetLocatorTypeA, (LPCSTR, *mut u32) -> BOOL);
        check!(GopherGetLocatorTypeW, (LPCWSTR, *mut u32) -> BOOL);
        check!(IsHostInProxyBypassList, (i32, LPCSTR, u32) -> BOOL);
        check!(PrivacyGetZonePreferenceW, (u32, u32, *mut u32, LPWSTR, *mut u32) -> u32);
        check!(PrivacySetZonePreferenceW, (u32, u32, u32, LPCWSTR) -> u32);
        check!(InternetClearAllPerSiteCookieDecisions, () -> BOOL);
        check!(InternetSetPerSiteCookieDecisionA, (LPCSTR, u32) -> BOOL);
        check!(InternetSetPerSiteCookieDecisionW, (LPCWSTR, u32) -> BOOL);
        check!(InternetGetPerSiteCookieDecisionA, (LPCSTR, *mut u32) -> BOOL);
        check!(InternetGetPerSiteCookieDecisionW, (LPCWSTR, *mut u32) -> BOOL);
        check!(InternetEnumPerSiteCookieDecisionA, (LPSTR, *mut u32, *mut u32, u32) -> BOOL);
        check!(InternetEnumPerSiteCookieDecisionW, (LPWSTR, *mut u32, *mut u32, u32) -> BOOL);
        check!(InternetSetCookieA, (LPCSTR, LPCSTR, LPCSTR) -> BOOL);
        check!(InternetSetCookieW, (LPCWSTR, LPCWSTR, LPCWSTR) -> BOOL);
        check!(InternetGetCookieA, (LPCSTR, LPCSTR, LPSTR, *mut u32) -> BOOL);
        check!(InternetGetCookieW, (LPCWSTR, LPCWSTR, LPWSTR, *mut u32) -> BOOL);
        check!(InternetSetCookieExA, (LPCSTR, LPCSTR, LPCSTR, u32, usize) -> u32);
        check!(InternetSetCookieExW, (LPCWSTR, LPCWSTR, LPCWSTR, u32, usize) -> u32);
        check!(InternetGetCookieExA, (LPCSTR, LPCSTR, LPSTR, *mut u32, u32, *mut c_void) -> BOOL);
        check!(InternetGetCookieExW, (LPCWSTR, LPCWSTR, LPWSTR, *mut u32, u32, *mut c_void) -> BOOL);
        check!(CommitUrlCacheEntryA,
            (LPCSTR, LPCSTR, FILETIME, FILETIME, u32, *mut u8, u32, LPCSTR, LPCSTR) -> BOOL);
        check!(CommitUrlCacheEntryW,
            (LPCWSTR, LPCWSTR, FILETIME, FILETIME, u32, LPWSTR, u32, LPCWSTR, LPCWSTR) -> BOOL);
        check!(GetUrlCacheEntryInfoA, (LPCSTR, *mut u8, *mut u32) -> BOOL);
        check!(GetUrlCacheEntryInfoW, (LPCWSTR, *mut u8, *mut u32) -> BOOL);
        check!(GetUrlCacheEntryInfoExA,
            (LPCSTR, *mut u8, *mut u32, LPSTR, *mut u32, *mut c_void, u32) -> BOOL);
        check!(GetUrlCacheEntryInfoExW,
            (LPCWSTR, *mut u8, *mut u32, LPWSTR, *mut u32, *mut c_void, u32) -> BOOL);
        check!(SetUrlCacheEntryInfoA, (LPCSTR, *const u8, u32) -> BOOL);
        check!(SetUrlCacheEntryInfoW, (LPCWSTR, *const u8, u32) -> BOOL);
        check!(IsUrlCacheEntryExpiredA, (LPCSTR, u32, *mut FILETIME) -> BOOL);
        check!(IsUrlCacheEntryExpiredW, (LPCWSTR, u32, *mut FILETIME) -> BOOL);
        check!(FindFirstUrlCacheEntryA, (LPCSTR, *mut u8, *mut u32) -> HANDLE);
        check!(FindFirstUrlCacheEntryW, (LPCWSTR, *mut u8, *mut u32) -> HANDLE);
        check!(FindNextUrlCacheEntryA, (HANDLE, *mut u8, *mut u32) -> BOOL);
        check!(FindNextUrlCacheEntryW, (HANDLE, *mut u8, *mut u32) -> BOOL);
        check!(GetUrlCacheConfigInfoA, (*mut u8, *mut u32, u32) -> BOOL);
        check!(GetUrlCacheConfigInfoW, (*mut u8, *mut u32, u32) -> BOOL);
        check!(SetUrlCacheConfigInfoA, (*const u8, u32) -> BOOL);
        check!(SetUrlCacheConfigInfoW, (*const u8, u32) -> BOOL);
        check!(FreeUrlCacheSpaceA, (LPCSTR, u32, u32) -> BOOL);
        check!(FreeUrlCacheSpaceW, (LPCWSTR, u32, u32) -> BOOL);
        check!(FindCloseUrlCache, (HANDLE) -> BOOL);
        check!(CreateUrlCacheGroup, (u32, *mut c_void) -> i64);
        check!(DeleteUrlCacheGroup, (i64, u32, *mut c_void) -> BOOL);
        check!(FindFirstUrlCacheGroup,
            (u32, u32, *mut c_void, u32, *mut i64, *mut c_void) -> HANDLE);
        check!(FindNextUrlCacheGroup, (HANDLE, *mut i64, *mut c_void) -> BOOL);
        check!(GetUrlCacheGroupAttributeA,
            (i64, u32, u32, *mut u8, *mut u32, *mut c_void) -> BOOL);
        check!(GetUrlCacheGroupAttributeW,
            (i64, u32, u32, *mut u8, *mut u32, *mut c_void) -> BOOL);
        check!(SetUrlCacheGroupAttributeA, (i64, u32, u32, *const u8, *mut c_void) -> BOOL);
        check!(SetUrlCacheGroupAttributeW, (i64, u32, u32, *const u8, *mut c_void) -> BOOL);
        check!(SetUrlCacheEntryGroup, (LPCSTR, u32, i64, *mut u8, u32, *mut c_void) -> BOOL);
        check!(SetUrlCacheEntryGroupA, (LPCSTR, u32, i64, *mut u8, u32, *mut c_void) -> BOOL);
        check!(SetUrlCacheEntryGroupW, (LPCWSTR, u32, i64, *mut u8, u32, *mut c_void) -> BOOL);
        assert_eq!(
            crate::lookup("wininet.dll", "SetUrlCacheEntryGroup"),
            Some(SetUrlCacheEntryGroupA as *const ())
        );
        check!(FindFirstUrlCacheEntryExA,
            (LPCSTR, u32, u32, i64, *mut u8, *mut u32, *mut c_void, *mut u32, *mut c_void) -> HANDLE);
        check!(FindFirstUrlCacheEntryExW,
            (LPCWSTR, u32, u32, i64, *mut u8, *mut u32, *mut c_void, *mut u32, *mut c_void) -> HANDLE);
        check!(FindNextUrlCacheEntryExA,
            (HANDLE, *mut u8, *mut u32, *mut c_void, *mut u32, *mut c_void) -> BOOL);
        check!(FindNextUrlCacheEntryExW,
            (HANDLE, *mut u8, *mut u32, *mut c_void, *mut u32, *mut c_void) -> BOOL);
        check!(CreateUrlCacheEntryA, (LPCSTR, u32, LPCSTR, LPSTR, u32) -> BOOL);
        check!(CreateUrlCacheEntryW, (LPCWSTR, u32, LPCWSTR, LPWSTR, u32) -> BOOL);
        check!(RetrieveUrlCacheEntryFileA, (LPCSTR, *mut u8, *mut u32, u32) -> BOOL);
        check!(RetrieveUrlCacheEntryFileW, (LPCWSTR, *mut u8, *mut u32, u32) -> BOOL);
        check!(RetrieveUrlCacheEntryStreamA, (LPCSTR, *mut u8, *mut u32, BOOL, u32) -> HANDLE);
        check!(RetrieveUrlCacheEntryStreamW, (LPCWSTR, *mut u8, *mut u32, BOOL, u32) -> HANDLE);
        check!(ReadUrlCacheEntryStream, (HANDLE, u32, *mut c_void, *mut u32, u32) -> BOOL);
        check!(UnlockUrlCacheEntryStream, (HANDLE, u32) -> BOOL);
        check!(UnlockUrlCacheEntryFileA, (LPCSTR, u32) -> BOOL);
        check!(UnlockUrlCacheEntryFileW, (LPCWSTR, u32) -> BOOL);
        check!(UnlockUrlCacheEntryFile, (LPCSTR, u32) -> BOOL);
        assert_eq!(
            crate::lookup("wininet.dll", "UnlockUrlCacheEntryFile"),
            Some(UnlockUrlCacheEntryFileA as *const ())
        );
        check!(DeleteUrlCacheEntryA, (LPCSTR) -> BOOL);
        check!(DeleteUrlCacheEntryW, (LPCWSTR) -> BOOL);
        check!(DeleteUrlCacheEntry, (LPCSTR) -> BOOL);
        assert_eq!(
            crate::lookup("wininet.dll", "DeleteUrlCacheEntry"),
            Some(DeleteUrlCacheEntryA as *const ())
        );
    }

    #[test]
    fn private_wininet_slots_are_callable_only_by_ordinal() {
        let ras: unsafe extern "win64" fn() -> BOOL = connect::do_connectoids_exist;
        let disk: unsafe extern "win64" fn(LPCSTR, *mut u32, *mut u64, *mut u64) -> BOOL =
            cache_files::get_disk_info_a;
        let visit: unsafe extern "win64" fn(
            LPCSTR, u32, u32, i64, *mut std::ffi::c_void, *mut u32, *mut std::ffi::c_void,
            usize, *mut std::ffi::c_void,
        ) -> BOOL = cache::perform_cache_operation;
        let profiles: unsafe extern "win64" fn() -> BOOL = connect::profiles_enabled;
        let dav_a: unsafe extern "win64" fn(
            LPCSTR, LPCSTR, *mut BOOL, crate::types::HWND, *mut std::ffi::c_void,
        ) -> BOOL = crate::misc::winhttp::check_dav_a;
        let dav_w: unsafe extern "win64" fn(
            LPCWSTR, LPCWSTR, *mut BOOL, crate::types::HWND, *mut std::ffi::c_void,
        ) -> BOOL = crate::misc::winhttp::check_dav_w;
        let domain: unsafe extern "win64" fn(LPCWSTR, LPCWSTR) -> BOOL =
            cookies::is_domain_legal_cookie_domain_w;
        let ansi_domain: unsafe extern "win64" fn(LPCSTR, LPCSTR) -> BOOL =
            cookies::is_domain_legal_cookie_domain_a;
        let import_a: unsafe extern "win64" fn(LPCSTR) -> BOOL = cookies::import_cookie_file_a;
        let export_a: unsafe extern "win64" fn(LPCSTR, BOOL) -> BOOL =
            cookies::export_cookie_file_a;
        let import_w: unsafe extern "win64" fn(LPCWSTR) -> BOOL = cookies::import_cookie_file_w;
        let export_w: unsafe extern "win64" fn(LPCWSTR, BOOL) -> BOOL =
            cookies::export_cookie_file_w;
        for (slot, key, name, target) in [
            (101, "#101", "DoConnectoidsExist", ras as *const ()),
            (102, "#102", "GetDiskInfoA", disk as *const ()),
            (103, "#103", "PerformOperationOverUrlCacheA", visit as *const ()),
            (104, "#104", "HttpCheckDavComplianceA", dav_a as *const ()),
            (105, "#105", "HttpCheckDavComplianceW", dav_w as *const ()),
            (108, "#108", "ImportCookieFileA", import_a as *const ()),
            (109, "#109", "ExportCookieFileA", export_a as *const ()),
            (110, "#110", "ImportCookieFileW", import_w as *const ()),
            (111, "#111", "ExportCookieFileW", export_w as *const ()),
            (112, "#112", "IsProfilesEnabled", profiles as *const ()),
            (116, "#116", "IsDomainLegalCookieDomainA", ansi_domain as *const ()),
            (117, "#117", "IsDomainLegalCookieDomainW", domain as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("wininet.dll", slot), Some(target), "{key}");
            assert_eq!(crate::lookup("wininet.dll", name), None);
            assert_eq!(crate::lookup("wininet.dll", key), None);
            assert_ne!(crate::lookup_ordinal("winhttp.dll", slot), Some(target));
        }
        assert_eq!(
            crate::lookup("wininet.dll", "HttpCheckDavCompliance"),
            Some(dav_a as *const ())
        );
        assert_eq!(crate::lookup("wininet.dll", "IsDomainlegalCookieDomainA"), None);
        unsafe {
            let profiles: unsafe extern "win64" fn() -> BOOL =
                std::mem::transmute(crate::lookup_ordinal("wininet.dll", 112).unwrap());
            let (mut kind, previous) = (0, crate::teb::last_error());
            let expected = crate::misc::userenv::GetProfileType(&mut kind);
            crate::teb::set_last_error(0x1511);
            let actual = (profiles(), crate::teb::last_error());
            crate::teb::set_last_error(previous);
            assert_eq!(actual, (expected, 0x1511));
            let configured: unsafe extern "win64" fn() -> BOOL =
                std::mem::transmute(crate::lookup_ordinal("wininet.dll", 101).unwrap());
            assert_eq!(configured(), FALSE);
            use crate::misc::rasapi32::{RasDeleteEntryW, RasSetEntryPropertiesW};
            let entry = strings::to_wide_z("WinInetConnectoidProbe");
            let empty = std::ptr::null();
            assert_eq!(RasSetEntryPropertiesW(empty, entry.as_ptr(), empty.cast(), 0, empty.cast(), 0), 0);
            let previous = crate::teb::last_error();
            crate::teb::set_last_error(0x1fe4);
            let answer = configured();
            let error = crate::teb::last_error();
            crate::teb::set_last_error(previous);
            assert_eq!(RasDeleteEntryW(empty, entry.as_ptr()), 0);
            assert_eq!((answer, error), (TRUE, 0x1fe4));
            assert_eq!(configured(), FALSE);
            let ansi_domain: unsafe extern "win64" fn(LPCSTR, LPCSTR) -> BOOL =
                std::mem::transmute(crate::lookup_ordinal("wininet.dll", 116).unwrap());
            assert_eq!(ansi_domain(b"example.org\0".as_ptr(), b"site.example.org\0".as_ptr()), TRUE);
            assert_eq!(ansi_domain(b"example.org\0".as_ptr(), b"notexample.org\0".as_ptr()), FALSE);
        }
    }

    #[test]
    fn wininet_has_its_own_table_with_shared_http_entry_points() {
        use crate::types::SYSTEMTIME;
        let from: unsafe extern "win64" fn(*const SYSTEMTIME, u32, LPSTR, u32) -> BOOL =
            InternetTimeFromSystemTime;
        let to: unsafe extern "win64" fn(LPCSTR, *mut SYSTEMTIME, u32) -> BOOL =
            InternetTimeToSystemTime;
        assert_eq!(from as *const (), InternetTimeFromSystemTimeA as *const ());
        assert_eq!(to as *const (), InternetTimeToSystemTimeA as *const ());
        for (name, address) in [
            ("InternetTimeFromSystemTime", from as *const ()),
            ("InternetTimeToSystemTime", to as *const ()),
        ] {
            assert_eq!(crate::lookup("wininet.dll", name), Some(address));
        }
        let inet = crate::find_builtin("WinINet.DLL").expect("WinINet module");
        let http = crate::find_builtin("winhttp.dll").expect("WinHTTP module");
        assert_eq!(inet.name, "wininet.dll");
        assert_ne!(inet.name, http.name);
        for export in http
            .exports
            .iter()
            .filter(|e| e.name.starts_with("Internet") || e.name.starts_with("Http"))
        {
            assert_eq!(
                crate::lookup("wininet.dll", export.name),
                Some(export.ptr.0),
                "{}",
                export.name
            );
        }
        assert!(crate::lookup("wininet.dll", "WinHttpOpen").is_none());
        assert!(crate::lookup("wininet.dll", "InternetOpenA").is_some());
        assert!(crate::lookup("wininet.dll", "InternetTimeToSystemTimeW").is_some());
    }
}
