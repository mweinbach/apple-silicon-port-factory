// Ported from Wine 11.23 dlls/urlmon/ and dlls/iertutil/ (LGPL-2.1-or-later)
// Wine 12.0-rc2 dlls/urlmon/format.c (Copyright 2005 Jacek Caban)
// and dlls/urlmon/urlmon_main.c (Copyright 2000 Patrik Stridvall).
// Wine 12.0-rc2 dlls/iertutil/uri.c (Copyright 2010 Jacek Caban,
// 2010 Thomas Mullaly, 2026 Zhiyi Zhang).
// Adapted to native COM dispatch and unaligned Win64 structures, LGPL-2.1-or-later.
//! urlmon.dll: `IUri` COM object (`CreateUri`, `CreateUriWithFragment`,
//! `CreateUriFromMultiByteString`), URL parsing/combining/comparing
//! (`CoInternetParseUrl`, `CoInternetParseIUri`, `CoInternetCombineUrl`,
//! `CoInternetCombineUrlEx`, `CoInternetCombineIUri`, `CoInternetCompareUrl`),
//! MIME sniffing (`FindMimeFromData`), `IsValidURL`, `CoInternetGetSession`
//! (`IInternetSession`), `ObtainUserAgentString`, `CreateURLMonikerEx`
//! (`IMoniker` + `IUriContainer`), and `URLDownloadToFileA/W`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IPersist,
    IID_IUnknown,
};
use crate::misc::ole32::{CoTaskMemAlloc, ReleaseStgMedium};
use crate::misc::oleaut32::{SysAllocStringLen, SysFreeString, SysStringLen};
use crate::misc::propsys;
use crate::misc::winhttp;
use crate::strings;
use crate::types::*;
use std::ffi::c_void;
use std::io::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

mod encoding;
mod file_protocol;
mod session;
use session::build_user_agent;

mod security;
pub use security::{CoInternetCreateSecurityManager, CompareSecurityIds};
// @exports CoInternetCreateSecurityManager CompareSecurityIds

mod zones;
pub use zones::CoInternetCreateZoneManager;
pub(super) use zones::cookie_policy_absent;
// @exports CoInternetCreateZoneManager

mod browser;
pub use browser::{
    GetIUriPriv, IsLoggingEnabledA, IsLoggingEnabledW, ShouldShowIntranetWarningSecband,
    WriteHitLogging,
};
// @exports GetIUriPriv IsLoggingEnabledA IsLoggingEnabledW ShouldShowIntranetWarningSecband WriteHitLogging

mod software;
pub use software::{
    AsyncGetClassBits, AsyncInstallDistributionUnit, CoInstall, FaultInIEFeature,
    GetComponentIDFromCLSSPEC, GetSoftwareUpdateInfo, IEInstallScope,
    SetSoftwareUpdateAdvertisementState,
};
// @exports AsyncGetClassBits AsyncInstallDistributionUnit CoInstall FaultInIEFeature
// @exports GetComponentIDFromCLSSPEC GetSoftwareUpdateInfo IEInstallScope SetSoftwareUpdateAdvertisementState

mod features;
mod retail;
pub use retail::{
    CDLGetLongPathNameA, CDLGetLongPathNameW, GetMarkOfTheWeb, PrivateCoInstall,
    URLDownloadA, URLDownloadW, UrlMkBuildVersion, ZonesReInit,
};
// @exports CDLGetLongPathNameA CDLGetLongPathNameW GetMarkOfTheWeb PrivateCoInstall
// @exports URLDownloadA URLDownloadW UrlMkBuildVersion ZonesReInit
pub(in crate::misc) use features::IsInternetESCEnabledLocal;
pub use features::{
    CoInternetIsFeatureEnabled, CoInternetIsFeatureEnabledForUrl,
    CoInternetIsFeatureZoneElevationEnabled, CoInternetSetFeatureEnabled,
};
// @exports CoInternetIsFeatureEnabled CoInternetIsFeatureEnabledForUrl CoInternetIsFeatureZoneElevationEnabled
// @exports CoInternetSetFeatureEnabled

mod binding;
pub(crate) use binding::create_bind_context;
pub use binding::{BindAsyncMoniker, CreateAsyncBindCtx, CreateAsyncBindCtxEx};
// @exports BindAsyncMoniker CreateAsyncBindCtx CreateAsyncBindCtxEx

mod links;
pub use links::{
    HlinkGoBack, HlinkGoForward,
    HlinkNavigateMoniker, HlinkNavigateString, HlinkSimpleNavigateToMoniker,
    HlinkSimpleNavigateToString,
};
// @exports HlinkGoBack HlinkGoForward
// @exports HlinkNavigateMoniker HlinkNavigateString HlinkSimpleNavigateToMoniker HlinkSimpleNavigateToString

mod mime;
use mime::{detected_mime, sniff_mime_from_url};

mod media;
pub use media::{
    CoGetClassObjectFromURL, FindMediaType, FindMediaTypeClass, GetClassFileOrMime, RegisterMediaTypeClass,
    RegisterMediaTypes,
};
// @exports CoGetClassObjectFromURL FindMediaType FindMediaTypeClass GetClassFileOrMime RegisterMediaTypeClass RegisterMediaTypes

mod stream;
pub use stream::{
    URLOpenBlockingStreamA, URLOpenBlockingStreamW, URLOpenPullStreamA,
    URLOpenPullStreamW, URLOpenStreamA, URLOpenStreamW,
};
// @exports URLOpenPullStreamA URLOpenPullStreamW
// @exports URLOpenBlockingStreamA URLOpenBlockingStreamW URLOpenStreamA URLOpenStreamW

mod cache;
pub use cache::{URLDownloadToCacheFileA, URLDownloadToCacheFileW};
// @exports URLDownloadToCacheFileA URLDownloadToCacheFileW

mod callback;
pub use callback::{RegisterBindStatusCallback, RevokeBindStatusCallback};
// @exports RegisterBindStatusCallback RevokeBindStatusCallback

mod builder;
pub use builder::CreateIUriBuilder;
// @exports CreateIUriBuilder

mod uri_ops;
pub use uri_ops::{wine_get_canonicalized_uri, PrivateCoInternetCombineIUri, PrivateCoInternetParseIUri};
// The iertutil.dll alias resolves these Wine 12.0-rc2 implementations through URLMON.
// @exports PrivateCoInternetCombineIUri PrivateCoInternetParseIUri wine_get_canonicalized_uri

mod protocol;
pub use protocol::{
    CoInternetGetSecurityUrl, CoInternetGetSecurityUrlEx, CoInternetQueryInfo, MkParseDisplayNameEx,
};
// @exports CoInternetGetSecurityUrl CoInternetGetSecurityUrlEx CoInternetQueryInfo MkParseDisplayNameEx

unsafe fn com_call_slot(obj: *mut c_void, slot: usize, args: &[u64]) -> Option<u64> {
    if obj.is_null() {
        return None;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return None;
    }
    let method = std::ptr::read_unaligned(vtbl.add(slot));
    if method == 0 {
        return None;
    }
    // ProcessUrlAction and ProcessUrlActionEx/Ex2 use eight and nine
    // arguments after this. Never omit the reserved or PUAFOUT stack slots.
    match args.len() {
        8 => {
            let mut slots = [obj as u64; 9];
            slots[1..].copy_from_slice(args);
            return crate::call_guest9(method, slots);
        }
        9 => {
            let mut slots = [obj as u64; 10];
            slots[1..].copy_from_slice(args);
            return crate::call_guest10(method, slots);
        }
        0..=7 => {}
        _ => return None,
    }
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    Some(crate::call_guest8(
        method,
        obj as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ))
}

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    // Wine 12.0-rc2 dlls/urlmon/urlmon_main.c resolves cabinet!Extract by
    // name. Both builtins can share the same native entry point.
    crate::Export {
        name: "Extract",
        ptr: crate::Ptr(super::cabinet::Extract as *const ()),
    },
    crate::Export {
        name: "VariantCompare",
        ptr: crate::Ptr(propsys::VariantCompare as *const ()),
    },
    crate::Export {
        name: "VariantToGUID",
        ptr: crate::Ptr(propsys::VariantToGUID as *const ()),
    },
    crate::Export {
        name: "InitPropVariantFromBuffer",
        ptr: crate::Ptr(propsys::InitPropVariantFromBuffer as *const ()),
    },
    crate::Export {
        name: "InitVariantFromBuffer",
        ptr: crate::Ptr(propsys::InitVariantFromBuffer as *const ()),
    },
    crate::Export {
        name: "PropVariantToGUID",
        ptr: crate::Ptr(propsys::PropVariantToGUID as *const ()),
    },
    crate::Export {
        name: "InitVariantFromGUIDAsString",
        ptr: crate::Ptr(propsys::InitVariantFromGUIDAsString as *const ()),
    },
    // These Wine 12.0-rc2 dlls/urlmon/urlmon.spec entries are ordinal-only.
    crate::Export {
        name: "#108",
        ptr: crate::Ptr(IsInternetESCEnabledLocal as *const ()),
    },
    crate::Export {
        name: "#111",
        ptr: crate::Ptr(security::is_protected_mode_url as *const ()),
    },
    crate::Export {
        name: "#363",
        ptr: crate::Ptr(propsys::InitVariantFromResource as *const ()),
    },
    crate::Export {
        name: "#387",
        ptr: crate::Ptr(propsys::VariantToUInt32WithDefault as *const ()),
    },
    crate::Export {
        name: "#410",
        ptr: crate::Ptr(browser::log_sqm_bits as *const ()),
    },
    crate::Export {
        name: "#414",
        ptr: crate::Ptr(browser::log_sqm_increment as *const ()),
    },
    crate::Export {
        name: "#423",
        ptr: crate::Ptr(browser::log_sqm_command as *const ()),
    },
    crate::Export {
        name: "#444",
        ptr: crate::Ptr(browser::map_emulation_state as *const ()),
    },
    crate::Export {
        name: "#445",
        ptr: crate::Ptr(session::map_browser_emulation_mode_to_user_agent as *const ()),
    },
    crate::Export {
        name: "#446",
        ptr: crate::Ptr(browser::get_browser_profile as *const ()),
    },
    crate::Export {
        name: "#455",
        ptr: crate::Ptr(features::flush_zones_cache as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "CDLGetLongPathNameA"),
    (2, "CDLGetLongPathNameW"),
    (108, "#108"),
    (111, "#111"),
    (328, "VariantCompare"),
    (329, "VariantToGUID"),
    (331, "InitPropVariantFromBuffer"),
    (335, "InitVariantFromBuffer"),
    (350, "PropVariantToGUID"),
    (362, "InitVariantFromGUIDAsString"),
    (363, "#363"),
    (387, "#387"),
    (410, "#410"),
    (414, "#414"),
    (423, "#423"),
    (444, "#444"),
    (445, "#445"),
    (446, "#446"),
    (455, "#455"),
];

// ---------------------------------------------------------------------------
// Constants, IIDs, CLSIDs, and Flags
// ---------------------------------------------------------------------------

const E_ABORT: HRESULT = 0x8000_4004u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const MK_E_SYNTAX: HRESULT = 0x8004_01E4u32 as i32;
const MK_S_REDUCED_TO_SELF: HRESULT = 0x0004_01E2;
const INET_E_INVALID_URL: HRESULT = 0x800C_0002u32 as i32;
const INET_E_RESOURCE_NOT_FOUND: HRESULT = 0x800C_0005u32 as i32;
const INET_E_DOWNLOAD_FAILURE: HRESULT = 0x800C_0008u32 as i32;
const INET_E_UNKNOWN_PROTOCOL: HRESULT = 0x800C_000Du32 as i32;

const MKSYS_URLMONIKER: u32 = 6;

const IID_IUri: Guid = guid("a39ee748-6a27-4817-a6f2-13914bef5890");
const IID_IUriContainer: Guid = guid("a158a630-ed6f-45fb-b987-f68676f57752");
const IID_IInternetSession: Guid = guid("79eac9e7-baf9-11ce-8c82-00aa004ba90b");
const IID_IAsyncMoniker: Guid = guid("79eac9d3-baf9-11ce-8c82-00aa004ba90b");
const IID_IMoniker: Guid = guid("0000000f-0000-0000-c000-000000000046");
const IID_IPersistStream: Guid = guid("00000109-0000-0000-c000-000000000046");
pub(crate) const CLSID_StdURLMoniker: Guid = guid("79eac9e0-baf9-11ce-8c82-00aa004ba90b");

// Uri_PROPERTY
const URI_PROPERTY_ABSOLUTE_URI: u32 = 0;
const URI_PROPERTY_AUTHORITY: u32 = 1;
const URI_PROPERTY_DISPLAY_URI: u32 = 2;
const URI_PROPERTY_DOMAIN: u32 = 3;
const URI_PROPERTY_EXTENSION: u32 = 4;
const URI_PROPERTY_FRAGMENT: u32 = 5;
const URI_PROPERTY_HOST: u32 = 6;
const URI_PROPERTY_PASSWORD: u32 = 7;
const URI_PROPERTY_PATH: u32 = 8;
const URI_PROPERTY_PATH_AND_QUERY: u32 = 9;
const URI_PROPERTY_QUERY: u32 = 10;
const URI_PROPERTY_RAW_URI: u32 = 11;
const URI_PROPERTY_SCHEME_NAME: u32 = 12;
const URI_PROPERTY_USER_INFO: u32 = 13;
const URI_PROPERTY_USER_NAME: u32 = 14;
const URI_PROPERTY_STRING_LAST: u32 = 14;
const URI_PROPERTY_HOST_TYPE: u32 = 15;
const URI_PROPERTY_PORT: u32 = 16;
const URI_PROPERTY_SCHEME: u32 = 17;
const URI_PROPERTY_ZONE: u32 = 18;
const URI_PROPERTY_DWORD_LAST: u32 = 18;

// Uri_HOST_TYPE
const URI_HOST_UNKNOWN: u32 = 0;
const URI_HOST_DNS: u32 = 1;
const URI_HOST_IPV4: u32 = 2;
const URI_HOST_IPV6: u32 = 3;
const URI_HOST_IDN: u32 = 4;

// Uri_CREATE_* flags
const URI_CREATE_ALLOW_RELATIVE: u32 = 0x0001;
const URI_CREATE_ALLOW_IMPLICIT_WILDCARD_SCHEME: u32 = 0x0002;
const URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME: u32 = 0x0004;
const URI_CREATE_NOFRAG: u32 = 0x0008;
const URI_CREATE_NO_CANONICALIZE: u32 = 0x0010;
const URI_CREATE_FILE_USE_DOS_PATH: u32 = 0x0020;
const URI_CREATE_NO_DECODE_EXTRA_INFO: u32 = 0x0080;
const URI_CREATE_NO_CRACK_UNKNOWN_SCHEMES: u32 = 0x0400;
const URI_CREATE_NO_ENCODE_FORBIDDEN_CHARACTERS: u32 = 0x8000;

// URL_SCHEME
const URL_SCHEME_UNKNOWN: u32 = 0;
const URL_SCHEME_FTP: u32 = 1;
const URL_SCHEME_HTTP: u32 = 2;
const URL_SCHEME_GOPHER: u32 = 3;
const URL_SCHEME_MAILTO: u32 = 4;
const URL_SCHEME_NEWS: u32 = 5;
const URL_SCHEME_NNTP: u32 = 6;
const URL_SCHEME_TELNET: u32 = 7;
const URL_SCHEME_WAIS: u32 = 8;
const URL_SCHEME_FILE: u32 = 9;
const URL_SCHEME_MK: u32 = 10;
const URL_SCHEME_HTTPS: u32 = 11;
const URL_SCHEME_SHELL: u32 = 12;
const URL_SCHEME_SNEWS: u32 = 13;
const URL_SCHEME_LOCAL: u32 = 14;
const URL_SCHEME_JAVASCRIPT: u32 = 15;
const URL_SCHEME_VBSCRIPT: u32 = 16;
const URL_SCHEME_ABOUT: u32 = 17;
const URL_SCHEME_RES: u32 = 18;
const URL_SCHEME_WILDCARD: u32 = 23;

// URLZONE
const URLZONE_LOCAL_MACHINE: u32 = 0;
const URLZONE_INTERNET: u32 = 3;

// PARSEACTION
const PARSE_CANONICALIZE: u32 = 1;
const PARSE_FRIENDLY: u32 = 2;
const PARSE_SECURITY_URL: u32 = 3;
const PARSE_ROOTDOCUMENT: u32 = 4;
const PARSE_DOCUMENT: u32 = 5;
const PARSE_ANCHOR: u32 = 6;
const PARSE_ENCODE: u32 = 7;
const PARSE_DECODE: u32 = 8;
const PARSE_PATH_FROM_URL: u32 = 9;
const PARSE_URL_FROM_PATH: u32 = 10;
const PARSE_MIME: u32 = 11;
const PARSE_SERVER: u32 = 12;
const PARSE_SCHEMA: u32 = 13;
const PARSE_SITE: u32 = 14;
const PARSE_DOMAIN: u32 = 15;
const PARSE_LOCATION: u32 = 16;
const PARSE_SECURITY_DOMAIN: u32 = 17;
const PARSE_ESCAPE: u32 = 18;
const PARSE_UNESCAPE: u32 = 19;

// URL_MK_* flags
const URL_MK_LEGACY: u32 = 0;
const URL_MK_UNIFORM: u32 = 1;
const URL_MK_NO_CANONICALIZE: u32 = 2;

// URLMON_OPTION_*
const URLMON_OPTION_USERAGENT: u32 = 0x1000_0001;
const URLMON_OPTION_URL_ENCODING: u32 = 0x1000_0004;
const URL_ENCODING_ENABLE_UTF8: u32 = 0x1000_0000;

// BINDSTATUS_*
const BINDSTATUS_BEGINDOWNLOADDATA: u32 = 4;
const BINDSTATUS_DOWNLOADINGDATA: u32 = 5;
const BINDSTATUS_ENDDOWNLOADDATA: u32 = 6;

// URL_DONT_SIMPLIFY / URL_UNESCAPE
const URL_DONT_SIMPLIFY: u32 = 0x0800_0000;
const URL_UNESCAPE_FLAG: u32 = 0x1000_0000;

// ---------------------------------------------------------------------------
// URI Parsing, Domain Extraction & Canonicalization
// ---------------------------------------------------------------------------

fn scheme_from_name(s: &str) -> u32 {
    match s.to_ascii_lowercase().as_str() {
        "ftp" => URL_SCHEME_FTP,
        "http" => URL_SCHEME_HTTP,
        "gopher" => URL_SCHEME_GOPHER,
        "mailto" => URL_SCHEME_MAILTO,
        "news" => URL_SCHEME_NEWS,
        "nntp" => URL_SCHEME_NNTP,
        "telnet" => URL_SCHEME_TELNET,
        "wais" => URL_SCHEME_WAIS,
        "file" => URL_SCHEME_FILE,
        "mk" => URL_SCHEME_MK,
        "https" => URL_SCHEME_HTTPS,
        "shell" => URL_SCHEME_SHELL,
        "snews" => URL_SCHEME_SNEWS,
        "local" => URL_SCHEME_LOCAL,
        "javascript" => URL_SCHEME_JAVASCRIPT,
        "vbscript" => URL_SCHEME_VBSCRIPT,
        "about" => URL_SCHEME_ABOUT,
        "res" => URL_SCHEME_RES,
        "*" => URL_SCHEME_WILDCARD,
        _ => URL_SCHEME_UNKNOWN,
    }
}

fn default_port_for_scheme(scheme: u32) -> Option<u32> {
    match scheme {
        URL_SCHEME_HTTP => Some(80),
        URL_SCHEME_HTTPS => Some(443),
        URL_SCHEME_FTP => Some(21),
        URL_SCHEME_GOPHER => Some(70),
        URL_SCHEME_NNTP => Some(119),
        URL_SCHEME_TELNET => Some(23),
        URL_SCHEME_SNEWS => Some(563),
        _ => None,
    }
}

fn is_valid_scheme_str(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn classify_host(host: &str) -> u32 {
    if host.is_empty() {
        return URI_HOST_UNKNOWN;
    }
    if host.starts_with('[') && host.ends_with(']') {
        return URI_HOST_IPV6;
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return URI_HOST_IPV4;
    }
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        return URI_HOST_IPV6;
    }
    if host.chars().any(|c| !c.is_ascii()) {
        return URI_HOST_IDN;
    }
    URI_HOST_DNS
}

/// Ported from Wine 11.23 `dlls/urlmon/uri.c` (`find_domain_name`).
pub(super) fn extract_domain_name(host: &str) -> Option<String> {
    const RECOGNIZED_TLDS: &[&str] = &["com", "edu", "gov", "int", "mil", "net", "org"];
    if host.len() < 4 || classify_host(host) == URI_HOST_IPV4 || classify_host(host) == URI_HOST_IPV6
    {
        return None;
    }
    let bytes = host.as_bytes();
    let mut last_dot: Option<usize> = None;
    let mut sec_last_dot: Option<usize> = None;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'.' {
            sec_last_dot = last_dot;
            last_dot = Some(i);
        }
    }
    let last = last_dot?;
    let domain_start = match sec_last_dot {
        None => {
            if last == 0 {
                if bytes.len() < 4 {
                    return None;
                }
            } else if last == 3 {
                if RECOGNIZED_TLDS.iter().any(|t| host[..3].eq_ignore_ascii_case(t)) {
                    return None;
                }
            } else if last < 3 && host[..last].is_ascii() {
                return None;
            }
            0
        }
        Some(sec) => {
            let tld_len = bytes.len() - 1 - last;
            let mid_len = last - (sec + 1);
            if tld_len >= 3 {
                sec + 1
            } else if mid_len < 4 {
                let is_rec = mid_len == 3
                    && RECOGNIZED_TLDS
                        .iter()
                        .any(|t| host[sec + 1..last].eq_ignore_ascii_case(t));
                if mid_len < 3 || is_rec {
                    let mut p = sec;
                    while p > 0 && bytes[p - 1] != b'.' {
                        p -= 1;
                    }
                    p
                } else {
                    sec + 1
                }
            } else {
                sec + 1
            }
        }
    };
    Some(host[domain_start..].to_string())
}

fn normalize_dot_segments(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let leading_slash = path.starts_with('/');
    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut segs: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(last) = segs.last() {
                    if *last != ".." {
                        segs.pop();
                    } else if !leading_slash {
                        segs.push("..");
                    }
                } else if !leading_slash {
                    segs.push("..");
                }
            }
            other => segs.push(other),
        }
    }
    let mut out = String::new();
    if leading_slash {
        out.push('/');
    }
    out.push_str(&segs.join("/"));
    if trailing_slash && !out.ends_with('/') && (!segs.is_empty() || leading_slash) {
        out.push('/');
    }
    if out.is_empty() && leading_slash {
        out.push('/');
    }
    out
}

fn normalize_uri_path(scheme: u32, path: &str) -> String {
    // A drive prefix is a root, not a segment that ".." can consume.
    if scheme == URL_SCHEME_FILE && path.strip_prefix('/').is_some_and(is_dos_drive_path) {
        return format!("{}{}", &path[..3], normalize_dot_segments(&path[3..]));
    }
    normalize_dot_segments(path)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h1 = (b[i + 1] as char).to_digit(16);
            let h2 = (b[i + 2] as char).to_digit(16);
            if let (Some(d1), Some(d2)) = (h1, h2) {
                out.push(((d1 << 4) | d2) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '"' => out.push_str("%22"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '^' => out.push_str("%5E"),
            '`' => out.push_str("%60"),
            '{' => out.push_str("%7B"),
            '|' => out.push_str("%7C"),
            '}' => out.push_str("%7D"),
            other => out.push(other),
        }
    }
    out
}

fn is_dos_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'\\' || b[2] == b'/')
}

/// Parsed and builder-generated components enter the same canonicalization
/// path. A builder may specify a DWORD port or a host containing a literal
/// colon. Joining and reparsing the text would lose those distinctions.
struct UriComponents {
    scheme_name: Option<String>,
    user_name: Option<String>,
    password: Option<String>,
    host: Option<String>,
    explicit_port: Option<u32>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
    has_authority: bool,
}

impl UriComponents {
    fn scheme(&self) -> u32 {
        self.scheme_name
            .as_deref()
            .map_or(URL_SCHEME_UNKNOWN, scheme_from_name)
    }

    fn user_info(&self) -> Option<String> {
        match &self.password {
            Some(pass) => Some(format!(
                "{}:{pass}",
                self.user_name.as_deref().unwrap_or_default()
            )),
            None => self.user_name.clone(),
        }
    }

    fn authority(&self, display: bool) -> Option<String> {
        if !self.has_authority {
            return None;
        }
        let mut out = String::new();
        if !display || self.scheme() == URL_SCHEME_UNKNOWN {
            if let Some(user_info) = self.user_info() {
                out.push_str(&user_info);
                out.push('@');
            }
        }
        if let Some(host) = &self.host {
            out.push_str(host);
        }
        if let Some(port) = self.explicit_port {
            if Some(port) != default_port_for_scheme(self.scheme()) {
                out.push(':');
                out.push_str(&port.to_string());
            }
        }
        (!out.is_empty() || self.host.is_some()).then_some(out)
    }

    fn serialize(&self, display: bool) -> String {
        let mut s = String::new();
        if let Some(name) = &self.scheme_name {
            s.push_str(name);
            s.push(':');
        }
        if self.has_authority {
            s.push_str("//");
            if let Some(auth) = self.authority(display) {
                s.push_str(&auth);
            }
            if !self.path.is_empty() && !self.path.starts_with('/') {
                s.push('/');
            }
        }
        s.push_str(&self.path);
        if let Some(query) = &self.query {
            s.push_str(query);
        }
        if let Some(fragment) = &self.fragment {
            s.push_str(fragment);
        }
        s
    }
}

// Extra information uses the RFC 3986 unreserved set for decoding. Escaped
// delimiters stay escaped, even when the other characters are canonicalized.
fn canonical_extra_info(input: &str, flags: u32) -> String {
    let unreserved = |ch: char| ch.is_ascii_alphanumeric() || "-._~".contains(ch);
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            let mut next = chars.clone();
            if let (Some(hi), Some(lo)) = (next.next(), next.next()) {
                if let (Some(a), Some(b)) = (hi.to_digit(16), lo.to_digit(16)) {
                    let decoded = char::from((a * 16 + b) as u8);
                    if unreserved(decoded) {
                        out.push(decoded);
                        chars = next;
                        continue;
                    }
                }
            }
        } else if flags & URI_CREATE_NO_ENCODE_FORBIDDEN_CHARACTERS == 0
            && ch.is_ascii()
            && !unreserved(ch)
            && !":/?#[]@!$&'()*+,;=\\".contains(ch)
        {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[ch as usize >> 4] as char);
            out.push(HEX[ch as usize & 15] as char);
            continue;
        }
        out.push(ch);
    }
    out
}


fn valid_percent_escapes(s: &str) -> bool {
    let mut bytes = s.bytes();
    while let Some(ch) = bytes.next() {
        if ch == b'%' && !(bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
            && bytes.next().is_some_and(|b| b.is_ascii_hexdigit()))
        {
            return false;
        }
    }
    true
}

#[derive(Clone, Debug)]
struct ParsedUri {
    create_flags: u32,
    raw_uri: String,
    absolute_uri: Option<String>,
    display_uri: Option<String>,
    authority: Option<String>,
    scheme_name: Option<String>,
    scheme: u32,
    user_info: Option<String>,
    user_name: Option<String>,
    password: Option<String>,
    host: Option<String>,
    host_type: Option<u32>,
    domain: Option<String>,
    port: Option<u32>,
    path: Option<String>,
    query: Option<String>,
    path_and_query: Option<String>,
    fragment: Option<String>,
    extension: Option<String>,
    is_relative: bool,
    has_authority: bool,
}

impl ParsedUri {
    fn parse(input: &str, flags: u32) -> Result<Self, HRESULT> {
        let raw_uri = input.to_string();
        let trimmed = input.trim();
        let no_canon = (flags & URI_CREATE_NO_CANONICALIZE) != 0;
        let no_frag = (flags & URI_CREATE_NOFRAG) != 0;
        let allow_rel = (flags & URI_CREATE_ALLOW_RELATIVE) != 0;
        let allow_file = (flags & URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME) != 0;
        let allow_wild = (flags & URI_CREATE_ALLOW_IMPLICIT_WILDCARD_SCHEME) != 0;

        // Implicit DOS path or UNC path -> file://
        let working: String = if allow_file && is_dos_drive_path(trimmed) {
            format!("file:///{}", trimmed.replace('\\', "/"))
        } else if allow_file && trimmed.starts_with("\\\\") {
            format!("file:{}", trimmed.replace('\\', "/"))
        } else {
            trimmed.to_string()
        };

        // Split fragment
        let (before_frag, fragment) = if let Some(idx) = working.find('#') {
            if no_frag {
                (&working[..idx], None)
            } else {
                (&working[..idx], Some(working[idx..].to_string()))
            }
        } else {
            (working.as_str(), None)
        };

        // Split query
        let (before_query, query) = if let Some(idx) = before_frag.find('?') {
            (&before_frag[..idx], Some(before_frag[idx..].to_string()))
        } else {
            (before_frag, None)
        };

        // Detect scheme (only before any '/', '?', '#')
        let mut scheme_name: Option<String> = None;
        let mut scheme_val = URL_SCHEME_UNKNOWN;
        let mut rest = before_query;
        let mut is_relative = false;

        if let Some(colon) = before_query.find(':') {
            let cand = &before_query[..colon];
            if !cand.contains('/') && !cand.contains('\\') && (is_valid_scheme_str(cand) || (allow_wild && cand == "*")) {
                scheme_val = scheme_from_name(cand);
                scheme_name = Some(cand.to_ascii_lowercase());
                rest = &before_query[colon + 1..];
            }
        }

        if scheme_name.is_none() {
            // Wine 12.0-rc2 dlls/iertutil/uri.c gives the implicit wildcard
            // precedence over a relative URI (CoInternetGetSecurityUrlEx).
            if allow_wild {
                scheme_name = Some("*".to_string());
                scheme_val = URL_SCHEME_WILDCARD;
            } else if allow_rel {
                is_relative = true;
            } else {
                return Err(E_INVALIDARG);
            }
        }

        let is_hier = matches!(
            scheme_val,
            URL_SCHEME_HTTP | URL_SCHEME_HTTPS | URL_SCHEME_FTP | URL_SCHEME_FILE | URL_SCHEME_GOPHER
        );

        let mut rest_owned = rest.to_string();
        if is_hier || is_relative {
            if rest_owned.contains('\\') && (scheme_val == URL_SCHEME_FILE || !no_canon) {
                rest_owned = rest_owned.replace('\\', "/");
            }
        }

        if scheme_val == URL_SCHEME_FILE {
            // A DOS drive after file:// is a path, never a host and port.
            if rest_owned.strip_prefix("//").is_some_and(is_dos_drive_path) {
                rest_owned.insert(2, '/');
            } else if is_dos_drive_path(&rest_owned) {
                rest_owned.insert_str(0, "///");
            } else if rest_owned.starts_with("////") {
                rest_owned = format!("//{}", rest_owned.trim_start_matches('/'));
            }
        }

        let mut has_authority = false;
        let mut user_name: Option<String> = None;
        let mut password: Option<String> = None;
        let mut host: Option<String> = None;
        let mut explicit_port: Option<u32> = None;
        let path_str: String;

        if scheme_name.is_some()
            && scheme_val == URL_SCHEME_UNKNOWN
            && flags & URI_CREATE_NO_CRACK_UNKNOWN_SCHEMES != 0
            && rest_owned.starts_with("//")
        {
            // Wine 12 iertutil/uri.c treats the authority as opaque path
            // text. Preserve its two slashes without creating a host.
            path_str = format!("/.{rest_owned}");
        } else if let Some(after_slashes) = rest_owned.strip_prefix("//") {
            has_authority = true;
            let slash_pos = after_slashes.find('/').unwrap_or(after_slashes.len());
            let auth_slice = &after_slashes[..slash_pos];
            path_str = after_slashes[slash_pos..].to_string();

            let hostport = if let Some(at) = auth_slice.rfind('@') {
                let ui = &auth_slice[..at];
                if let Some((u, p)) = ui.split_once(':') {
                    user_name = (!u.is_empty()).then(|| u.to_string());
                    password = Some(p.to_string());
                } else {
                    user_name = Some(ui.to_string());
                }
                &auth_slice[at + 1..]
            } else {
                auth_slice
            };

            let (h_part, p_part) = if hostport.starts_with('[') {
                if let Some(end_b) = hostport.find(']') {
                    let h = &hostport[..=end_b];
                    let after = &hostport[end_b + 1..];
                    if !after.is_empty() && !after.starts_with(':') {
                        return Err(E_INVALIDARG);
                    }
                    (h, after.strip_prefix(':'))
                } else {
                    return Err(E_INVALIDARG);
                }
            } else if let Some(colon) = hostport.rfind(':') {
                (&hostport[..colon], Some(&hostport[colon + 1..]))
            } else {
                (hostport, None)
            };

            if let Some(ps) = p_part {
                if !ps.is_empty() {
                    let pnum: u32 = ps.parse().map_err(|_| E_INVALIDARG)?;
                    if pnum > 65535 {
                        return Err(E_INVALIDARG);
                    }
                    explicit_port = Some(pnum);
                }
            }

            if !h_part.is_empty() {
                host = Some(h_part.to_owned());
            } else if scheme_val == URL_SCHEME_HTTP || scheme_val == URL_SCHEME_HTTPS {
                return Err(E_INVALIDARG);
            }
        } else {
            path_str = rest_owned;
        }

        Ok(Self::compose(
            UriComponents {
                scheme_name,
                user_name,
                password,
                host,
                explicit_port,
                path: path_str,
                query,
                fragment,
                has_authority,
            },
            raw_uri,
            flags,
        ))
    }

    fn compose(mut parts: UriComponents, raw_uri: String, flags: u32) -> Self {
        let scheme = parts.scheme();
        let is_relative = parts.scheme_name.is_none();
        let no_canon = flags & URI_CREATE_NO_CANONICALIZE != 0;
        if let Some(name) = parts.scheme_name.as_mut() {
            name.make_ascii_lowercase();
        }
        if !no_canon {
            if let Some(host) = parts.host.as_mut() {
                host.make_ascii_lowercase();
            }
            if parts.has_authority && parts.path.is_empty() && scheme != URL_SCHEME_WILDCARD {
                parts.path.push('/');
            }
            if (is_relative
                || matches!(
                    scheme,
                    URL_SCHEME_HTTP
                        | URL_SCHEME_HTTPS
                        | URL_SCHEME_FTP
                        | URL_SCHEME_FILE
                        | URL_SCHEME_GOPHER
                ))
                && !parts.path.is_empty()
            {
                parts.path = normalize_uri_path(scheme, &parts.path.replace('\\', "/"));
                if flags & URI_CREATE_NO_ENCODE_FORBIDDEN_CHARACTERS == 0 {
                    parts.path = percent_encode_spaces(&parts.path);
                }
            }
        }
        if scheme != URL_SCHEME_UNKNOWN && flags & URI_CREATE_NO_DECODE_EXTRA_INFO == 0 {
            for value in [&mut parts.query, &mut parts.fragment]
                .into_iter()
                .flatten()
            {
                *value = canonical_extra_info(value, flags);
            }
        }
        let absolute_uri = (!is_relative).then(|| parts.serialize(false));
        let display_uri = if scheme == URL_SCHEME_FILE && flags & URI_CREATE_FILE_USE_DOS_PATH != 0
        {
            absolute_uri
                .as_deref()
                .and_then(file_url_to_dos_path)
                .map(|path| format!("file://{path}"))
                .unwrap_or_else(|| parts.serialize(true))
        } else {
            parts.serialize(true)
        };
        let user_info = parts.user_info();
        let authority = parts.authority(false);
        let port = parts
            .explicit_port
            .or_else(|| default_port_for_scheme(scheme));
        let domain = parts.host.as_deref().and_then(extract_domain_name);
        let host_type = parts
            .host
            .as_deref()
            .map_or(URI_HOST_UNKNOWN, classify_host);
        let path = if parts.path.is_empty()
            && !(is_relative
                && !parts.has_authority
                && parts.query.is_none()
                && parts.fragment.is_none())
        {
            None
        } else {
            Some(parts.path)
        };
        let extension = path
            .as_deref()
            .and_then(|p| p.rsplit('/').next())
            .and_then(|name| name.rfind('.').map(|dot| &name[dot..]))
            .filter(|ext| ext.len() > 1)
            .map(str::to_owned);
        let path_and_query = match (&path, &parts.query) {
            (Some(p), Some(q)) => Some(format!("{p}{q}")),
            (Some(p), None) => Some(p.clone()),
            (None, Some(q)) => Some(q.clone()),
            (None, None) => None,
        };
        Self {
            raw_uri,
            absolute_uri,
            display_uri: Some(display_uri),
            authority,
            scheme_name: parts.scheme_name,
            scheme,
            user_info,
            user_name: parts.user_name,
            password: parts.password,
            host: parts.host,
            host_type: Some(host_type),
            domain,
            port,
            path,
            query: parts.query,
            path_and_query,
            fragment: parts.fragment,
            extension,
            is_relative,
            has_authority: parts.has_authority,
            create_flags: normalized_create_flags(flags),
        }
    }

    fn string_prop(&self, prop: u32) -> Option<&str> {
        match prop {
            URI_PROPERTY_ABSOLUTE_URI => self.absolute_uri.as_deref(),
            URI_PROPERTY_AUTHORITY => self.authority.as_deref(),
            URI_PROPERTY_DISPLAY_URI => self.display_uri.as_deref(),
            URI_PROPERTY_DOMAIN => self.domain.as_deref(),
            URI_PROPERTY_EXTENSION => self.extension.as_deref(),
            URI_PROPERTY_FRAGMENT => self.fragment.as_deref(),
            URI_PROPERTY_HOST => self.host.as_deref().map(|host| {
                host.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(host)
            }),
            URI_PROPERTY_PASSWORD => self.password.as_deref(),
            URI_PROPERTY_PATH => self.path.as_deref(),
            URI_PROPERTY_PATH_AND_QUERY => self.path_and_query.as_deref(),
            URI_PROPERTY_QUERY => self.query.as_deref(),
            URI_PROPERTY_RAW_URI => Some(self.raw_uri.as_str()),
            URI_PROPERTY_SCHEME_NAME => self.scheme_name.as_deref(),
            URI_PROPERTY_USER_INFO => self.user_info.as_deref(),
            URI_PROPERTY_USER_NAME => self.user_name.as_deref(),
            _ => None,
        }
    }

    fn dword_prop(&self, prop: u32) -> Option<u32> {
        match prop {
            URI_PROPERTY_HOST_TYPE => self.host_type,
            URI_PROPERTY_PORT => self.port,
            URI_PROPERTY_SCHEME => Some(self.scheme),
            _ => None,
        }
    }

    fn property_mask(&self) -> u32 {
        let mut mask = 0u32;
        for p in 0..=URI_PROPERTY_STRING_LAST {
            if self.string_prop(p).is_some() {
                mask |= 1 << p;
            }
        }
        for p in URI_PROPERTY_HOST_TYPE..=URI_PROPERTY_DWORD_LAST {
            if self.dword_prop(p).is_some() {
                mask |= 1 << p;
            }
        }
        mask
    }
}

fn file_url_to_dos_path(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("file:") {
        return None;
    }
    let rest = &url[5..];
    let stripped = if let Some(r) = rest.strip_prefix("///") {
        r
    } else if let Some(r) = rest.strip_prefix("//localhost/") {
        r
    } else if let Some(r) = rest.strip_prefix("//") {
        // UNC path \\server\share
        let dec = percent_decode(r).replace('/', "\\");
        return Some(format!("\\\\{dec}"));
    } else {
        rest.trim_start_matches('/')
    };
    let without_qf = stripped.split(['?', '#']).next().unwrap_or(stripped);
    let dec = percent_decode(without_qf).replace('/', "\\");
    Some(dec)
}

// Offline binding is limited to local drive paths. Never convert a remote
// URL or UNC name into an implicit host filesystem access.
fn local_file_path(parsed: &ParsedUri) -> Result<String, HRESULT> {
    if parsed.scheme != URL_SCHEME_FILE {
        return Err(if matches!(parsed.scheme, URL_SCHEME_HTTP | URL_SCHEME_HTTPS | URL_SCHEME_FTP) {
            INET_E_DOWNLOAD_FAILURE
        } else {
            INET_E_UNKNOWN_PROTOCOL
        });
    }
    let path = parsed.absolute_uri.as_deref().and_then(file_url_to_dos_path)
        .ok_or(INET_E_INVALID_URL)?;
    if !is_dos_drive_path(&path) || path.len() < 3 || path.contains('\0') {
        return Err(INET_E_INVALID_URL);
    }
    Ok(path)
}

// ---------------------------------------------------------------------------
// IUri COM Object (28 vtable slots matching urlmon.idl)
// ---------------------------------------------------------------------------

#[repr(C)]
struct UriInner {
    factory_vtbl: *const usize,
    parsed: ParsedUri,
    canonical_wide: OnceLock<Vec<u16>>,
}

static URI_VTBL: OnceLock<[usize; 28]> = OnceLock::new();

unsafe fn alloc_bstr_str(s: &str) -> *mut u16 {
    let w = strings::to_wide(s);
    SysAllocStringLen(w.as_ptr(), w.len() as u32)
}

unsafe extern "win64" fn uri_qi(
    this: *mut ComObj<UriInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !this.is_null() && !ppv.is_null() && read_guid(riid) == Some(builder::IID_IUriBuilderFactory) {
        ComObj::add_ref(this);
        let iface = std::ptr::addr_of_mut!((*this).inner.factory_vtbl);
        std::ptr::write_unaligned(ppv, iface.cast());
        return S_OK;
    }
    qi_helper(this, riid, ppv, &[IID_IUri])
}

unsafe extern "win64" fn uri_get_property_bstr(
    this: *mut ComObj<UriInner>,
    uri_prop: u32,
    pbstr: *mut *mut u16,
    flags: u32,
) -> HRESULT {
    if pbstr.is_null() {
        return E_POINTER;
    }
    if uri_prop == URI_PROPERTY_ZONE {
        let empty = SysAllocStringLen(std::ptr::null(), 0);
        std::ptr::write_unaligned(pbstr, empty);
        return if empty.is_null() { E_OUTOFMEMORY } else { S_FALSE };
    }
    if uri_prop > URI_PROPERTY_STRING_LAST {
        write_null_out(pbstr);
        return E_INVALIDARG;
    }
    let parsed = &ComObj::inner(this).parsed;
    match encoding::property(parsed, uri_prop, flags, false) {
        Err(hr) => hr,
        Ok(Some(s)) => {
            let b = alloc_bstr_str(&s);
            if b.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(pbstr, b);
            S_OK
        }
        Ok(None) => {
            let b = SysAllocStringLen(std::ptr::null(), 0);
            std::ptr::write_unaligned(pbstr, b);
            if b.is_null() { E_OUTOFMEMORY } else { S_FALSE }
        }
    }
}

unsafe extern "win64" fn uri_get_property_length(
    this: *mut ComObj<UriInner>,
    uri_prop: u32,
    pcch: *mut u32,
    flags: u32,
) -> HRESULT {
    if pcch.is_null() {
        return E_POINTER;
    }
    if uri_prop > URI_PROPERTY_STRING_LAST {
        std::ptr::write_unaligned(pcch, 0);
        return E_INVALIDARG;
    }
    let parsed = &ComObj::inner(this).parsed;
    match encoding::property(parsed, uri_prop, flags, true) {
        Err(hr) => {
            std::ptr::write_unaligned(pcch, 0);
            hr
        }
        Ok(Some(s)) => {
            std::ptr::write_unaligned(pcch, s.encode_utf16().count() as u32);
            S_OK
        }
        Ok(None) => {
            std::ptr::write_unaligned(pcch, 0);
            S_FALSE
        }
    }
}

unsafe extern "win64" fn uri_get_property_dword(
    this: *mut ComObj<UriInner>,
    uri_prop: u32,
    pdw: *mut u32,
    _flags: u32,
) -> HRESULT {
    if pdw.is_null() {
        return E_INVALIDARG;
    }
    // Wine 12 dlls/iertutil/uri.c and the IUri tests distinguish this
    // unsupported property from IInternetSecurityManager::MapUrlToZone.
    // Never infer a zone from a file scheme or a dotless hostname.
    if uri_prop == URI_PROPERTY_ZONE {
        std::ptr::write_unaligned(pdw, u32::MAX);
        return E_NOTIMPL;
    }
    if !(URI_PROPERTY_HOST_TYPE..=URI_PROPERTY_DWORD_LAST).contains(&uri_prop) {
        std::ptr::write_unaligned(pdw, 0);
        return E_INVALIDARG;
    }
    let parsed = &ComObj::inner(this).parsed;
    match parsed.dword_prop(uri_prop) {
        Some(v) => {
            std::ptr::write_unaligned(pdw, v);
            S_OK
        }
        None => {
            std::ptr::write_unaligned(pdw, 0);
            S_FALSE
        }
    }
}

unsafe extern "win64" fn uri_has_property(
    this: *mut ComObj<UriInner>,
    uri_prop: u32,
    pf_has: *mut BOOL,
) -> HRESULT {
    if pf_has.is_null() {
        return E_INVALIDARG;
    }
    if uri_prop > URI_PROPERTY_DWORD_LAST {
        std::ptr::write_unaligned(pf_has, FALSE);
        return E_INVALIDARG;
    }
    let mask = ComObj::inner(this).parsed.property_mask();
    std::ptr::write_unaligned(pf_has, ((mask & (1 << uri_prop)) != 0) as BOOL);
    S_OK
}

unsafe extern "win64" fn uri_get_absolute_uri(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_ABSOLUTE_URI, out, 0)
}
unsafe extern "win64" fn uri_get_authority(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_AUTHORITY, out, 0)
}
unsafe extern "win64" fn uri_get_display_uri(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_DISPLAY_URI, out, 0)
}
unsafe extern "win64" fn uri_get_domain(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_DOMAIN, out, 0)
}
unsafe extern "win64" fn uri_get_extension(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_EXTENSION, out, 0)
}
unsafe extern "win64" fn uri_get_fragment(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_FRAGMENT, out, 0)
}
unsafe extern "win64" fn uri_get_host(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_HOST, out, 0)
}
unsafe extern "win64" fn uri_get_password(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_PASSWORD, out, 0)
}
unsafe extern "win64" fn uri_get_path(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_PATH, out, 0)
}
unsafe extern "win64" fn uri_get_path_and_query(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_PATH_AND_QUERY, out, 0)
}
unsafe extern "win64" fn uri_get_query(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_QUERY, out, 0)
}
unsafe extern "win64" fn uri_get_raw_uri(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_RAW_URI, out, 0)
}
unsafe extern "win64" fn uri_get_scheme_name(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_SCHEME_NAME, out, 0)
}
unsafe extern "win64" fn uri_get_user_info(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_USER_INFO, out, 0)
}
unsafe extern "win64" fn uri_get_user_name(this: *mut ComObj<UriInner>, out: *mut *mut u16) -> HRESULT {
    uri_get_property_bstr(this, URI_PROPERTY_USER_NAME, out, 0)
}
unsafe extern "win64" fn uri_get_host_type(this: *mut ComObj<UriInner>, out: *mut u32) -> HRESULT {
    uri_get_property_dword(this, URI_PROPERTY_HOST_TYPE, out, 0)
}
unsafe extern "win64" fn uri_get_port(this: *mut ComObj<UriInner>, out: *mut u32) -> HRESULT {
    uri_get_property_dword(this, URI_PROPERTY_PORT, out, 0)
}
unsafe extern "win64" fn uri_get_scheme(this: *mut ComObj<UriInner>, out: *mut u32) -> HRESULT {
    uri_get_property_dword(this, URI_PROPERTY_SCHEME, out, 0)
}
unsafe extern "win64" fn uri_get_zone(this: *mut ComObj<UriInner>, out: *mut u32) -> HRESULT {
    uri_get_property_dword(this, URI_PROPERTY_ZONE, out, 0)
}
unsafe extern "win64" fn uri_get_properties(this: *mut ComObj<UriInner>, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).parsed.property_mask());
    S_OK
}
unsafe extern "win64" fn uri_is_equal(
    this: *mut ComObj<UriInner>,
    other: *mut c_void,
    pf_equal: *mut BOOL,
) -> HRESULT {
    if pf_equal.is_null() {
        return E_POINTER;
    }
    if other.is_null() {
        std::ptr::write_unaligned(pf_equal, FALSE);
        return S_OK;
    }
    let self_str = ComObj::inner(this)
        .parsed
        .absolute_uri
        .as_deref()
        .unwrap_or(&ComObj::inner(this).parsed.raw_uri);
    let other_str = iuri_get_canonical_string(other);
    let eq = other_str.as_deref() == Some(self_str);
    std::ptr::write_unaligned(pf_equal, eq as BOOL);
    S_OK
}

fn uri_vtbl() -> *const usize {
    register_vtable_once(&URI_VTBL, || {
        [
            uri_qi as *const () as usize,
            com_add_ref::<UriInner> as *const () as usize,
            com_release::<UriInner> as *const () as usize,
            uri_get_property_bstr as *const () as usize,
            uri_get_property_length as *const () as usize,
            uri_get_property_dword as *const () as usize,
            uri_has_property as *const () as usize,
            uri_get_absolute_uri as *const () as usize,
            uri_get_authority as *const () as usize,
            uri_get_display_uri as *const () as usize,
            uri_get_domain as *const () as usize,
            uri_get_extension as *const () as usize,
            uri_get_fragment as *const () as usize,
            uri_get_host as *const () as usize,
            uri_get_password as *const () as usize,
            uri_get_path as *const () as usize,
            uri_get_path_and_query as *const () as usize,
            uri_get_query as *const () as usize,
            uri_get_raw_uri as *const () as usize,
            uri_get_scheme_name as *const () as usize,
            uri_get_user_info as *const () as usize,
            uri_get_user_name as *const () as usize,
            uri_get_host_type as *const () as usize,
            uri_get_port as *const () as usize,
            uri_get_scheme as *const () as usize,
            uri_get_zone as *const () as usize,
            uri_get_properties as *const () as usize,
            uri_is_equal as *const () as usize,
        ]
    })
}

unsafe fn iuri_get_canonical_string(iuri: *mut c_void) -> Option<String> {
    if iuri.is_null() {
        return None;
    }
    if let Some(obj) = ComObj::<UriInner>::from_iface(iuri, uri_vtbl()) {
        return Some(
            obj.inner
                .parsed
                .absolute_uri
                .clone()
                .unwrap_or_else(|| obj.inner.parsed.raw_uri.clone()),
        );
    }
    let mut bstr: *mut u16 = std::ptr::null_mut();
    let hr = com_call_slot(iuri, 7, &[(&mut bstr as *mut *mut u16) as u64]).unwrap_or(E_FAIL as u64)
        as HRESULT;
    if hr == S_OK && !bstr.is_null() {
        let s = strings::from_wide(bstr);
        SysFreeString(bstr);
        return Some(s);
    }
    if !bstr.is_null() {
        SysFreeString(bstr);
    }
    let mut raw: *mut u16 = std::ptr::null_mut();
    let hr2 = com_call_slot(iuri, 18, &[(&mut raw as *mut *mut u16) as u64])
        .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr2 >= 0 && !raw.is_null() {
        let s = strings::from_wide(raw);
        SysFreeString(raw);
        return Some(s);
    }
    None
}

// ---------------------------------------------------------------------------
// CreateUri, CreateUriWithFragment, CreateUriFromMultiByteString
// ---------------------------------------------------------------------------

fn normalized_create_flags(mut flags: u32) -> u32 {
    // IUriBuilder compares effective flags, including the defaults for
    // canonicalization, extra information, unknown schemes, HTML and IE.
    for (negative, default) in [
        (URI_CREATE_NO_CANONICALIZE, 0x0100),
        (URI_CREATE_NO_DECODE_EXTRA_INFO, 0x0040),
        (0x0400, 0x0200),
        (0x1000, 0x0800),
        (0x2000, 0x4000),
    ] {
        if flags & negative == 0 {
            flags |= default;
        }
    }
    flags
}

fn conflicting_create_flags(flags: u32) -> bool {
    // Each mask pairs a Uri_CREATE option and its explicit negative.
    [0x00c0, 0x0110, 0x0600, 0x1800, 0x6000].iter().any(|&pair| flags & pair == pair)
}

pub unsafe extern "win64" fn CreateUri(
    pwz_uri: LPCWSTR,
    dw_flags: u32,
    dw_reserved: usize,
    pp_uri: *mut *mut c_void,
) -> HRESULT {
    if pp_uri.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_uri);
    if pwz_uri.is_null() || dw_reserved != 0 || conflicting_create_flags(dw_flags) {
        return E_INVALIDARG;
    }
    let s = strings::from_wide(pwz_uri);
    let parsed = match ParsedUri::parse(&s, dw_flags) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    new_uri(parsed, pp_uri)
}

unsafe fn new_uri(parsed: ParsedUri, pp_uri: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(uri_vtbl(), UriInner {
        factory_vtbl: builder::factory_vtable(),
        parsed,
        canonical_wide: OnceLock::new(),
    });
    std::ptr::write_unaligned(pp_uri, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CreateUriWithFragment(
    pwz_uri: LPCWSTR,
    pwz_fragment: LPCWSTR,
    dw_flags: u32,
    dw_reserved: usize,
    pp_uri: *mut *mut c_void,
) -> HRESULT {
    if pp_uri.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_uri);
    if pwz_uri.is_null() || dw_reserved != 0 {
        return E_INVALIDARG;
    }
    let base = strings::from_wide(pwz_uri);
    if let Some(frag) = strings::from_wide_opt(pwz_fragment) {
        if base.contains('#') {
            return E_INVALIDARG;
        }
        let combined = if frag.starts_with('#') {
            format!("{base}{frag}")
        } else {
            format!("{base}#{frag}")
        };
        let w = strings::to_wide_z(&combined);
        CreateUri(w.as_ptr(), dw_flags, 0, pp_uri)
    } else {
        CreateUri(pwz_uri, dw_flags, 0, pp_uri)
    }
}

pub unsafe extern "win64" fn CreateUriFromMultiByteString(
    psz_ansi_input_uri: LPCSTR,
    dw_encoding_flags: u32,
    dw_code_page: u32,
    dw_create_flags: u32,
    dw_reserved: usize,
    pp_uri: *mut *mut c_void,
) -> HRESULT {
    if pp_uri.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_uri);
    if psz_ansi_input_uri.is_null() || dw_reserved != 0 || conflicting_create_flags(dw_create_flags) {
        return E_INVALIDARG;
    }
    let bytes = strings::read_ansi_bytes_z(psz_ansi_input_uri, strings::DEFAULT_MAX_STR_LEN);
    let text = match encoding::multibyte(&bytes, dw_encoding_flags, dw_code_page, dw_create_flags) {
        Ok(text) => text,
        Err(hr) => return hr,
    };
    match ParsedUri::parse(&text, dw_create_flags) {
        Ok(parsed) => new_uri(parsed, pp_uri),
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// CoInternetParseUrl / ParseIUri / CombineUrl / CombineUrlEx / CombineIUri / CompareUrl
// ---------------------------------------------------------------------------

unsafe fn write_parse_result(
    text: &str,
    psz_result: *mut u16,
    cch_result: u32,
    pcch_result: *mut u32,
    insufficient_hr: HRESULT,
) -> HRESULT {
    let wide = strings::to_wide(text);
    if !pcch_result.is_null() {
        std::ptr::write_unaligned(pcch_result, wide.len() as u32);
    }
    if psz_result.is_null() || (cch_result as usize) <= wide.len() {
        if !pcch_result.is_null() && (cch_result as usize) <= wide.len() {
            std::ptr::write_unaligned(pcch_result, (wide.len() + 1) as u32);
        }
        return insufficient_hr;
    }
    for (i, &u) in wide.iter().enumerate() {
        std::ptr::write_unaligned(psz_result.add(i), u);
    }
    std::ptr::write_unaligned(psz_result.add(wide.len()), 0u16);
    S_OK
}

fn parse_url_action(url: &str, action: u32, flags: u32) -> Result<String, HRESULT> {
    match action {
        PARSE_FRIENDLY => {
            let cf = if (flags & URL_DONT_SIMPLIFY) != 0 {
                URI_CREATE_NO_CANONICALIZE
            } else {
                0
            };
            let p = ParsedUri::parse(url, cf | URI_CREATE_ALLOW_RELATIVE | URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME)?;
            let mut res = p.absolute_uri.or(p.display_uri).unwrap_or_else(|| url.to_string());
            if (flags & URL_UNESCAPE_FLAG) != 0 {
                res = percent_decode(&res);
            }
            Ok(res)
        }
        PARSE_SERVER | PARSE_SITE => {
            let p = ParsedUri::parse(url, URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME).map_err(|_| E_FAIL)?;
            p.host.ok_or(E_FAIL)
        }
        PARSE_DOCUMENT => {
            let no_frag = url.split('#').next().unwrap_or(url);
            Ok(no_frag.to_string())
        }
        PARSE_ANCHOR | PARSE_LOCATION => {
            if let Some(idx) = url.find('#') {
                Ok(url[idx..].to_string())
            } else {
                Ok(String::new())
            }
        }
        PARSE_DECODE => Ok(percent_decode(url)),
        PARSE_ESCAPE => Ok(percent_encode_spaces(url)),
        PARSE_URL_FROM_PATH => {
            let norm = url.replace('\\', "/");
            if is_dos_drive_path(url) {
                Ok(format!("file:///{}", percent_encode_spaces(&norm)))
            } else {
                Ok(format!("file://{}", percent_encode_spaces(&norm)))
            }
        }
        PARSE_MIME => sniff_mime_from_url(url).ok_or(E_FAIL),
        _ => Err(E_NOTIMPL),
    }
}

pub unsafe extern "win64" fn CoInternetParseUrl(
    pwz_url: LPCWSTR,
    parse_action: u32,
    dw_flags: u32,
    psz_result: *mut u16,
    cch_result: u32,
    pcch_result: *mut u32,
    _dw_reserved: u32,
) -> HRESULT {
    if pwz_url.is_null() {
        return E_INVALIDARG;
    }
    protocol::parse_string(pwz_url, parse_action, dw_flags, psz_result, cch_result, pcch_result)
}

pub unsafe extern "win64" fn CoInternetParseIUri(
    p_iuri: *mut c_void,
    parse_action: u32,
    dw_flags: u32,
    pwz_result: *mut u16,
    cch_result: u32,
    pcch_result: *mut u32,
    _dw_reserved: usize,
) -> HRESULT {
    if pcch_result.is_null() {
        return E_POINTER;
    }
    if pwz_result.is_null() || p_iuri.is_null() {
        std::ptr::write_unaligned(pcch_result, 0);
        return E_INVALIDARG;
    }
    if let Some(hr) = uri_ops::parse_registered(
        p_iuri, parse_action, dw_flags, pwz_result, cch_result, pcch_result,
    ) {
        return hr;
    }
    PrivateCoInternetParseIUri(
        p_iuri, parse_action, dw_flags, pwz_result, cch_result, pcch_result, _dw_reserved,
    )
}

pub unsafe extern "win64" fn CoInternetCombineUrl(
    pwz_base_url: LPCWSTR,
    pwz_relative_url: LPCWSTR,
    dw_combine_flags: u32,
    pwz_result: *mut u16,
    cch_result: u32,
    pcch_result: *mut u32,
    dw_reserved: u32,
) -> HRESULT {
    if pwz_base_url.is_null() || pwz_relative_url.is_null() {
        return E_INVALIDARG;
    }
    protocol::combine_strings(
        pwz_base_url, pwz_relative_url, dw_combine_flags,
        pwz_result, cch_result, pcch_result, dw_reserved,
    )
}

pub unsafe extern "win64" fn CoInternetCombineUrlEx(
    p_base_uri: *mut c_void,
    pwz_relative_url: LPCWSTR,
    dw_combine_flags: u32,
    pp_combined_uri: *mut *mut c_void,
    _dw_reserved: usize,
) -> HRESULT {
    if pp_combined_uri.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_combined_uri);
    if pwz_relative_url.is_null() {
        return E_UNEXPECTED;
    }
    if p_base_uri.is_null() {
        return E_INVALIDARG;
    }
    uri_ops::combine_url(p_base_uri, pwz_relative_url, dw_combine_flags, pp_combined_uri)
}

pub unsafe extern "win64" fn CoInternetCombineIUri(
    p_base_uri: *mut c_void,
    p_relative_uri: *mut c_void,
    dw_combine_flags: u32,
    pp_combined_uri: *mut *mut c_void,
    _dw_reserved: usize,
) -> HRESULT {
    if pp_combined_uri.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_combined_uri);
    if p_base_uri.is_null() || p_relative_uri.is_null() {
        return E_INVALIDARG;
    }
    uri_ops::combine(p_base_uri, p_relative_uri, dw_combine_flags, pp_combined_uri)
}

pub unsafe extern "win64" fn CoInternetCompareUrl(
    pwz_url1: LPCWSTR,
    pwz_url2: LPCWSTR,
    dw_compare_flags: u32,
) -> HRESULT {
    if pwz_url1.is_null() || pwz_url2.is_null() {
        return E_INVALIDARG;
    }
    protocol::compare_strings(pwz_url1, pwz_url2, dw_compare_flags)
}

// ---------------------------------------------------------------------------
// FindMimeFromData (Wine 12.0-rc2 dlls/urlmon/mimefilter.c)
// ---------------------------------------------------------------------------

unsafe fn alloc_cotask_mime(mime: &str) -> Result<*mut u16, HRESULT> {
    let w = strings::to_wide_z(mime);
    let mem = CoTaskMemAlloc(w.len() * 2) as *mut u16;
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, mem as *mut u8, w.len() * 2);
    Ok(mem)
}

pub unsafe extern "win64" fn FindMimeFromData(
    _p_bc: *mut c_void,
    pwz_url: LPCWSTR,
    p_buffer: *const c_void,
    cb_size: u32,
    pwz_mime_proposed: LPCWSTR,
    _dw_mime_flags: u32,
    ppwz_mime_out: *mut *mut u16,
    _dw_reserved: u32,
) -> HRESULT {
    if ppwz_mime_out.is_null() || (pwz_url.is_null() && p_buffer.is_null()) {
        return E_INVALIDARG;
    }
    let url_opt = strings::from_wide_opt(pwz_url);
    let proposed_opt = strings::from_wide_opt(pwz_mime_proposed);

    let bytes = (!p_buffer.is_null()).then(|| {
        std::slice::from_raw_parts(p_buffer.cast::<u8>(), cb_size as usize)
    });
    let detected = match detected_mime(url_opt.as_deref(), bytes, proposed_opt.as_deref()) {
        Ok(mime) => mime,
        Err(hr) => return hr,
    };

    match alloc_cotask_mime(&detected) {
        Ok(mem) => {
            std::ptr::write_unaligned(ppwz_mime_out, mem);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// IsValidURL, CoInternetGetSession, ObtainUserAgentString & Session Options
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn IsValidURL(
    _p_bc: *mut c_void,
    sz_url: LPCWSTR,
    dw_reserved: u32,
) -> HRESULT {
    if dw_reserved != 0 || sz_url.is_null() {
        return E_INVALIDARG;
    }
    let s = strings::from_wide(sz_url);
    let t = s.trim();
    if t.is_empty() {
        return S_FALSE;
    }
    if let Some(colon) = t.find(':') {
        if is_valid_scheme_str(&t[..colon]) {
            return S_OK;
        }
    }
    S_FALSE
}

static CUSTOM_USER_AGENT: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

pub unsafe extern "win64" fn ObtainUserAgentString(
    dw_option: u32,
    psz_ua_out: *mut u8,
    cb_size: *mut u32,
) -> HRESULT {
    if psz_ua_out.is_null() || cb_size.is_null() {
        return E_INVALIDARG;
    }
    let ua = build_user_agent(dw_option);
    let needed = (ua.len() + 1) as u32;
    let avail = std::ptr::read_unaligned(cb_size);
    std::ptr::write_unaligned(cb_size, needed);
    if avail < needed {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(ua.as_ptr(), psz_ua_out, ua.len());
    std::ptr::write_unaligned(psz_ua_out.add(ua.len()), 0);
    S_OK
}

pub unsafe extern "win64" fn UrlMkGetSessionOption(
    dw_option: u32,
    p_buffer: *mut c_void,
    dw_buffer_length: u32,
    pdw_buffer_length: *mut u32,
    _dw_reserved: u32,
) -> HRESULT {
    if pdw_buffer_length.is_null() {
        return E_INVALIDARG;
    }
    match dw_option {
        URLMON_OPTION_USERAGENT => {
            let ua = build_user_agent(0);
            let needed = (ua.len() + 1) as u32;
            std::ptr::write_unaligned(pdw_buffer_length, needed);
            if needed <= dw_buffer_length {
                if p_buffer.is_null() {
                    return E_INVALIDARG;
                }
                std::ptr::copy_nonoverlapping(ua.as_ptr(), p_buffer as *mut u8, ua.len());
                std::ptr::write_unaligned((p_buffer as *mut u8).add(ua.len()), 0);
            }
            // Per Wine/Windows urlmon quirk: UrlMkGetSessionOption(USERAGENT) returns E_OUTOFMEMORY.
            E_OUTOFMEMORY
        }
        URLMON_OPTION_URL_ENCODING => {
            if p_buffer.is_null() || dw_buffer_length < 4 {
                return E_INVALIDARG;
            }
            std::ptr::write_unaligned(pdw_buffer_length, 4);
            std::ptr::write_unaligned(p_buffer as *mut u32, session::url_encoding());
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn UrlMkSetSessionOption(
    dw_option: u32,
    p_buffer: *mut c_void,
    dw_buffer_length: u32,
    _dw_reserved: u32,
) -> HRESULT {
    match dw_option {
        URLMON_OPTION_USERAGENT => {
            if p_buffer.is_null() || dw_buffer_length == 0 {
                return E_INVALIDARG;
            }
            // A NUL may end a short string before an oversized count.
            // Never form a slice over the caller's entire declared range.
            let count = dw_buffer_length as usize;
            let raw = strings::read_ansi_bytes_z(p_buffer.cast(), count.min(strings::DEFAULT_MAX_STR_LEN));
            if count > strings::DEFAULT_MAX_STR_LEN && raw.len() == strings::DEFAULT_MAX_STR_LEN {
                return E_INVALIDARG;
            }
            let s = String::from_utf8_lossy(&raw).into_owned();
            *CUSTOM_USER_AGENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

// IInternetSession COM object
struct RegisteredHandler {
    cf: Arc<OwnedComPtr>,
    _clsid: Guid,
    key: String,
}

struct InternetSessionState {
    namespaces: Vec<RegisteredHandler>,
    mime_filters: Vec<RegisteredHandler>,
}

static INTERNET_SESSION_STATE: LazyLock<Mutex<InternetSessionState>> = LazyLock::new(|| {
    Mutex::new(InternetSessionState {
        namespaces: Vec::new(),
        mime_filters: Vec::new(),
    })
});

struct InternetSessionInner;

static SESSION_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn session_qi(
    this: *mut ComObj<InternetSessionInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInternetSession])
}

unsafe extern "win64" fn session_register_ns(
    _this: *mut ComObj<InternetSessionInner>,
    p_cf: *mut c_void,
    rclsid: *const Guid,
    pwz_protocol: LPCWSTR,
    _c_patterns: u32,
    _ppwz_patterns: *const LPCWSTR,
    _dw_reserved: u32,
) -> HRESULT {
    if p_cf.is_null() || pwz_protocol.is_null() {
        return E_INVALIDARG;
    }
    let clsid = read_guid(rclsid).unwrap_or(Guid::ZERO);
    let proto = strings::from_wide(pwz_protocol).to_ascii_lowercase();
    com_call_add_ref(p_cf);
    INTERNET_SESSION_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .namespaces
        .push(RegisteredHandler { cf: Arc::new(OwnedComPtr(p_cf)), _clsid: clsid, key: proto });
    S_OK
}

unsafe extern "win64" fn session_unregister_ns(
    _this: *mut ComObj<InternetSessionInner>,
    p_cf: *mut c_void,
    psz_protocol: LPCWSTR,
) -> HRESULT {
    if p_cf.is_null() || psz_protocol.is_null() {
        return E_INVALIDARG;
    }
    let proto = strings::from_wide(psz_protocol).to_ascii_lowercase();
    let removed = {
        let mut st = INTERNET_SESSION_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.namespaces.iter().rposition(|h| h.cf.0 == p_cf && h.key == proto) {
            Some(st.namespaces.remove(idx))
        } else {
            None
        }
    };
    drop(removed); // Release outside the session lock.
    S_OK
}

unsafe extern "win64" fn session_register_mime(
    _this: *mut ComObj<InternetSessionInner>,
    p_cf: *mut c_void,
    rclsid: *const Guid,
    pwz_type: LPCWSTR,
) -> HRESULT {
    if p_cf.is_null() || pwz_type.is_null() {
        return E_INVALIDARG;
    }
    let clsid = read_guid(rclsid).unwrap_or(Guid::ZERO);
    let mime = strings::from_wide(pwz_type).to_ascii_lowercase();
    com_call_add_ref(p_cf);
    INTERNET_SESSION_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mime_filters
        .push(RegisteredHandler { cf: Arc::new(OwnedComPtr(p_cf)), _clsid: clsid, key: mime });
    S_OK
}

unsafe extern "win64" fn session_unregister_mime(
    _this: *mut ComObj<InternetSessionInner>,
    p_cf: *mut c_void,
    pwz_type: LPCWSTR,
) -> HRESULT {
    if p_cf.is_null() || pwz_type.is_null() {
        return E_INVALIDARG;
    }
    let mime = strings::from_wide(pwz_type).to_ascii_lowercase();
    let removed = {
        let mut st = INTERNET_SESSION_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.mime_filters.iter().rposition(|h| h.cf.0 == p_cf && h.key == mime) {
            Some(st.mime_filters.remove(idx))
        } else {
            None
        }
    };
    drop(removed); // Release outside the session lock.
    S_OK
}

unsafe extern "win64" fn session_create_binding(
    _this: *mut ComObj<InternetSessionInner>,
    context: *mut c_void,
    url: LPCWSTR,
    outer: *mut c_void,
    unknown: *mut *mut c_void,
    protocol: *mut *mut c_void,
    options: u32,
) -> HRESULT {
    file_protocol::create(context, url, outer, unknown, protocol, options)
}

unsafe extern "win64" fn session_set_option(
    _this: *mut ComObj<InternetSessionInner>,
    dw_option: u32,
    p_buffer: *mut c_void,
    dw_buffer_length: u32,
    dw_reserved: u32,
) -> HRESULT {
    UrlMkSetSessionOption(dw_option, p_buffer, dw_buffer_length, dw_reserved)
}

unsafe extern "win64" fn session_get_option(
    _this: *mut ComObj<InternetSessionInner>,
    dw_option: u32,
    p_buffer: *mut c_void,
    pdw_buffer_length: *mut u32,
    dw_reserved: u32,
) -> HRESULT {
    let buf_len = if pdw_buffer_length.is_null() {
        0
    } else {
        std::ptr::read_unaligned(pdw_buffer_length)
    };
    UrlMkGetSessionOption(dw_option, p_buffer, buf_len, pdw_buffer_length, dw_reserved)
}

fn session_vtbl() -> *const usize {
    register_vtable_once(&SESSION_VTBL, || {
        [
            session_qi as *const () as usize,
            com_add_ref::<InternetSessionInner> as *const () as usize,
            com_release::<InternetSessionInner> as *const () as usize,
            session_register_ns as *const () as usize,
            session_unregister_ns as *const () as usize,
            session_register_mime as *const () as usize,
            session_unregister_mime as *const () as usize,
            session_create_binding as *const () as usize,
            session_set_option as *const () as usize,
            session_get_option as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn CoInternetGetSession(
    _dw_session_mode: u32,
    pp_session: *mut *mut c_void,
    _dw_reserved: u32,
) -> HRESULT {
    if pp_session.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::new(session_vtbl(), InternetSessionInner);
    std::ptr::write_unaligned(pp_session, obj as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// URLMoniker (`IMoniker` + `IPersistStream` + `IAsyncMoniker` + `IUriContainer`)
// ---------------------------------------------------------------------------

/// Ref-counted wrapper around an owned COM interface pointer so `UrlMonikerObj`
/// can clone the `Arc`, release its state `Mutex`, and invoke `AddRef` /
/// `Release` / `IUri` methods strictly outside the lock without reentrancy
/// deadlocks or concurrent use-after-free.
struct OwnedComPtr(*mut c_void);

unsafe impl Send for OwnedComPtr {}
unsafe impl Sync for OwnedComPtr {}

impl Drop for OwnedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                com_call_release(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

struct UrlMonikerData {
    uri: Option<Arc<OwnedComPtr>>,
    url_name: *mut u16, // BSTR
}

impl Drop for UrlMonikerData {
    fn drop(&mut self) {
        unsafe {
            if !self.url_name.is_null() {
                SysFreeString(self.url_name);
                self.url_name = std::ptr::null_mut();
            }
        }
    }
}

#[repr(C)]
struct UrlMonikerObj {
    vtbl_moniker: *const usize,   // IMoniker (23 slots)
    vtbl_container: *const usize, // IUriContainer (4 slots)
    refs: AtomicU32,
    data: Mutex<UrlMonikerData>,
}

static MONIKER_VTBL: OnceLock<[usize; 23]> = OnceLock::new();
static URI_CONTAINER_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe extern "win64" fn mk_qi(
    this: *mut UrlMonikerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IPersist
        || iid == IID_IPersistStream
        || iid == IID_IMoniker
        || iid == IID_IAsyncMoniker
    {
        mk_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IUriContainer {
        mk_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_container) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn mk_add_ref(this: *mut UrlMonikerObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn mk_release(this: *mut UrlMonikerObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn mk_get_class_id(
    _this: *mut UrlMonikerObj,
    p_class_id: *mut Guid,
) -> HRESULT {
    if p_class_id.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_class_id, CLSID_StdURLMoniker);
    S_OK
}

unsafe extern "win64" fn mk_is_dirty(_this: *mut UrlMonikerObj) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn mk_load(this: *mut UrlMonikerObj, pstm: *mut c_void) -> HRESULT {
    if pstm.is_null() {
        return E_INVALIDARG;
    }
    let mut byte_size: u32 = 0;
    let mut got: u32 = 0;
    let hr = com_call_slot(
        pstm,
        3,
        &[(&mut byte_size as *mut u32) as u64, 4, (&mut got as *mut u32) as u64],
    )
    .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr < 0 || got != 4 {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let mut buf = vec![0u8; byte_size as usize + 2];
    let mut got2: u32 = 0;
    let hr2 = com_call_slot(
        pstm,
        3,
        &[buf.as_mut_ptr() as u64, byte_size as u64, (&mut got2 as *mut u32) as u64],
    )
    .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr2 < 0 {
        return hr2;
    }
    let mut new_uri: *mut c_void = std::ptr::null_mut();
    let hr3 = CreateUri(buf.as_ptr() as LPCWSTR, 0, 0, &mut new_uri);
    if hr3 < 0 {
        return hr3;
    }
    let mut new_url: *mut u16 = std::ptr::null_mut();
    let _ = com_call_slot(new_uri, 9, &[(&mut new_url as *mut *mut u16) as u64]);
    let new_uri_arc = if new_uri.is_null() {
        None
    } else {
        Some(Arc::new(OwnedComPtr(new_uri)))
    };
    let (old_uri, old_url) = {
        let mut d = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
        let ou = d.uri.take();
        let on = d.url_name;
        d.uri = new_uri_arc;
        d.url_name = new_url;
        (ou, on)
    };
    drop(old_uri);
    if !old_url.is_null() {
        SysFreeString(old_url);
    }
    S_OK
}

unsafe extern "win64" fn mk_save(
    this: *mut UrlMonikerObj,
    pstm: *mut c_void,
    _clear_dirty: BOOL,
) -> HRESULT {
    if pstm.is_null() {
        return E_INVALIDARG;
    }
    let wide = {
        let d = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
        strings::wide_vec_unaligned(d.url_name)
    };
    let byte_size = ((wide.len() + 1) * 2) as u32;
    let mut written: u32 = 0;
    let hr = com_call_slot(
        pstm,
        4,
        &[(&byte_size as *const u32) as u64, 4, (&mut written as *mut u32) as u64],
    )
    .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let mut with_nul = wide;
    with_nul.push(0);
    com_call_slot(
        pstm,
        4,
        &[with_nul.as_ptr() as u64, byte_size as u64, (&mut written as *mut u32) as u64],
    )
    .unwrap_or(E_FAIL as u64) as HRESULT
}

unsafe extern "win64" fn mk_get_size_max(this: *mut UrlMonikerObj, pcb: *mut u64) -> HRESULT {
    if pcb.is_null() {
        return E_INVALIDARG;
    }
    let len = {
        let d = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
        SysStringLen(d.url_name) as u64
    };
    std::ptr::write_unaligned(pcb, 4 + (len + 1) * 2);
    S_OK
}

unsafe extern "win64" fn mk_reduce(
    this: *mut UrlMonikerObj,
    _pbc: *mut c_void,
    _how_far: u32,
    _ppmk_left: *mut *mut c_void,
    ppmk_reduced: *mut *mut c_void,
) -> HRESULT {
    if ppmk_reduced.is_null() {
        return E_INVALIDARG;
    }
    mk_add_ref(this);
    std::ptr::write_unaligned(ppmk_reduced, this as *mut c_void);
    MK_S_REDUCED_TO_SELF
}

unsafe extern "win64" fn mk_compose_with(
    this: *mut UrlMonikerObj,
    right: *mut c_void,
    _only_if_not_generic: BOOL,
    composite: *mut *mut c_void,
) -> HRESULT {
    if composite.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(composite);
    if right.is_null() {
        return E_INVALIDARG;
    }
    let mut cont: *mut c_void = std::ptr::null_mut();
    if com_call_qi(right, &IID_IUriContainer, &mut cont) >= 0 && !cont.is_null() {
        let mut right_uri: *mut c_void = std::ptr::null_mut();
        let hr = com_call_slot(cont, 3, &[(&mut right_uri as *mut *mut c_void) as u64])
            .unwrap_or(E_FAIL as u64) as HRESULT;
        com_call_release(cont);
        if hr >= 0 && !right_uri.is_null() {
            let res = CreateURLMonikerEx2(this as *mut c_void, right_uri, composite, 0);
            com_call_release(right_uri);
            return res;
        }
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mk_is_equal(this: *mut UrlMonikerObj, other: *mut c_void) -> HRESULT {
    if other.is_null() {
        return E_INVALIDARG;
    }
    let mut cont: *mut c_void = std::ptr::null_mut();
    if com_call_qi(other, &IID_IUriContainer, &mut cont) < 0 || cont.is_null() {
        return S_FALSE;
    }
    let mut other_uri: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(cont, 3, &[(&mut other_uri as *mut *mut c_void) as u64])
        .unwrap_or(E_FAIL as u64) as HRESULT;
    com_call_release(cont);
    if hr < 0 || other_uri.is_null() {
        return S_FALSE;
    }
    let self_uri = {
        let d = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
        d.uri.clone()
    };
    let eq = if let Some(uri_arc) = self_uri {
        let mut flag: BOOL = FALSE;
        let _ = com_call_slot(
            uri_arc.0,
            27, // IUri::IsEqual
            &[other_uri as u64, (&mut flag as *mut BOOL) as u64],
        );
        drop(uri_arc);
        flag != FALSE
    } else {
        false
    };
    com_call_release(other_uri);
    if eq { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn mk_hash(this: *mut UrlMonikerObj, pdw_hash: *mut u32) -> HRESULT {
    if pdw_hash.is_null() {
        return E_INVALIDARG;
    }
    let s = {
        let d = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
        strings::from_wide(d.url_name)
    };
    let mut h: u32 = 2166136261;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    std::ptr::write_unaligned(pdw_hash, h);
    S_OK
}

unsafe extern "win64" fn mk_get_display_name(
    this: *mut UrlMonikerObj,
    _pbc: *mut c_void,
    _pmk_left: *mut c_void,
    ppsz_display_name: *mut *mut u16,
) -> HRESULT {
    if ppsz_display_name.is_null() {
        return E_INVALIDARG;
    }
    let units = {
        let d = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
        strings::wide_vec_unaligned(d.url_name)
    };
    let mem = CoTaskMemAlloc((units.len() + 1) * 2) as *mut u16;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, mem as *mut u8, units.len() * 2);
    }
    std::ptr::write_unaligned(mem.add(units.len()), 0);
    std::ptr::write_unaligned(ppsz_display_name, mem);
    S_OK
}

unsafe extern "win64" fn mk_is_system_moniker(
    _this: *mut UrlMonikerObj,
    pdw_mksys: *mut u32,
) -> HRESULT {
    if pdw_mksys.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_mksys, MKSYS_URLMONIKER);
    S_OK
}

unsafe extern "win64" fn mk_not_impl() -> HRESULT {
    E_NOTIMPL
}

unsafe fn mk_from_container(p: *mut c_void) -> *mut UrlMonikerObj {
    let off = std::mem::offset_of!(UrlMonikerObj, vtbl_container);
    (p as *mut u8).sub(off) as *mut UrlMonikerObj
}

unsafe extern "win64" fn uc_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    mk_qi(mk_from_container(p), riid, ppv)
}
unsafe extern "win64" fn uc_add_ref(p: *mut c_void) -> u32 {
    mk_add_ref(mk_from_container(p))
}
unsafe extern "win64" fn uc_release(p: *mut c_void) -> u32 {
    mk_release(mk_from_container(p))
}
unsafe extern "win64" fn uc_get_iuri(p: *mut c_void, pp_uri: *mut *mut c_void) -> HRESULT {
    if pp_uri.is_null() {
        return E_POINTER;
    }
    let obj = mk_from_container(p);
    let uri_arc = {
        let d = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
        d.uri.clone()
    };
    let uri = if let Some(arc) = uri_arc {
        let ptr = arc.0;
        com_call_add_ref(ptr);
        drop(arc);
        ptr
    } else {
        std::ptr::null_mut()
    };
    std::ptr::write_unaligned(pp_uri, uri);
    if uri.is_null() { S_FALSE } else { S_OK }
}

fn moniker_vtbl() -> *const usize {
    register_vtable_once(&MONIKER_VTBL, || {
        [
            mk_qi as *const () as usize,
            mk_add_ref as *const () as usize,
            mk_release as *const () as usize,
            mk_get_class_id as *const () as usize,
            mk_is_dirty as *const () as usize,
            mk_load as *const () as usize,
            mk_save as *const () as usize,
            mk_get_size_max as *const () as usize,
            mk_not_impl as *const () as usize, // BindToObject
            stream::bind_to_storage as *const () as usize, // BindToStorage
            mk_reduce as *const () as usize,
            mk_compose_with as *const () as usize,
            mk_not_impl as *const () as usize, // Enum
            mk_is_equal as *const () as usize,
            mk_hash as *const () as usize,
            mk_not_impl as *const () as usize, // IsRunning
            mk_not_impl as *const () as usize, // GetTimeOfLastChange
            mk_not_impl as *const () as usize, // Inverse
            mk_not_impl as *const () as usize, // CommonPrefixWith
            mk_not_impl as *const () as usize, // RelativePathTo
            mk_get_display_name as *const () as usize,
            mk_not_impl as *const () as usize, // ParseDisplayName
            mk_is_system_moniker as *const () as usize,
        ]
    })
}

fn uri_container_vtbl() -> *const usize {
    register_vtable_once(&URI_CONTAINER_VTBL, || {
        [
            uc_qi as *const () as usize,
            uc_add_ref as *const () as usize,
            uc_release as *const () as usize,
            uc_get_iuri as *const () as usize,
        ]
    })
}

unsafe fn create_moniker_from_uri(uri: *mut c_void) -> Result<*mut c_void, HRESULT> {
    let mut url_name: *mut u16 = std::ptr::null_mut();
    let owned_uri = if !uri.is_null() {
        com_call_add_ref(uri);
        let _ = com_call_slot(uri, 9, &[(&mut url_name as *mut *mut u16) as u64]); // GetDisplayUri
        Some(Arc::new(OwnedComPtr(uri)))
    } else {
        None
    };
    let obj = Box::into_raw(Box::new(UrlMonikerObj {
        vtbl_moniker: moniker_vtbl(),
        vtbl_container: uri_container_vtbl(),
        refs: AtomicU32::new(1),
        data: Mutex::new(UrlMonikerData { uri: owned_uri, url_name }),
    }));
    Ok(obj as *mut c_void)
}

pub unsafe extern "win64" fn CreateURLMonikerEx(
    pmk_context: *mut c_void,
    sz_url: LPCWSTR,
    ppmk: *mut *mut c_void,
    dw_flags: u32,
) -> HRESULT {
    write_null_out(ppmk);
    if sz_url.is_null() || ppmk.is_null() || dw_flags > URL_MK_NO_CANONICALIZE {
        return E_INVALIDARG;
    }

    let create_flag = match dw_flags {
        URL_MK_LEGACY => URI_CREATE_FILE_USE_DOS_PATH,
        URL_MK_UNIFORM => 0,
        URL_MK_NO_CANONICALIZE => URI_CREATE_NO_CANONICALIZE,
        _ => return E_INVALIDARG,
    };
    let combine_flag = match dw_flags {
        URL_MK_NO_CANONICALIZE => URL_DONT_SIMPLIFY,
        _ => 0,
    };

    let mut base_uri: *mut c_void = std::ptr::null_mut();
    if !pmk_context.is_null() {
        let mut cont: *mut c_void = std::ptr::null_mut();
        if com_call_qi(pmk_context, &IID_IUriContainer, &mut cont) >= 0 && !cont.is_null() {
            let _ = com_call_slot(cont, 3, &[(&mut base_uri as *mut *mut c_void) as u64]);
            com_call_release(cont);
        }
    }

    let mut uri: *mut c_void = std::ptr::null_mut();
    let hr = if !base_uri.is_null() {
        let r = CoInternetCombineUrlEx(base_uri, sz_url, combine_flag, &mut uri, 0);
        com_call_release(base_uri);
        r
    } else {
        CreateUri(
            sz_url,
            URI_CREATE_ALLOW_RELATIVE | URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME | create_flag,
            0,
            &mut uri,
        )
    };
    if hr < 0 {
        return MK_E_SYNTAX;
    }

    let mk = create_moniker_from_uri(uri);
    com_call_release(uri);
    match mk {
        Ok(ptr) => {
            std::ptr::write_unaligned(ppmk, ptr);
            S_OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn CreateURLMonikerEx2(
    pmk_context: *mut c_void,
    p_uri: *mut c_void,
    ppmk: *mut *mut c_void,
    dw_flags: u32,
) -> HRESULT {
    write_null_out(ppmk);
    if p_uri.is_null() || ppmk.is_null() || dw_flags > URL_MK_NO_CANONICALIZE {
        return E_INVALIDARG;
    }
    let combine_flag = if dw_flags == URL_MK_NO_CANONICALIZE {
        URL_DONT_SIMPLIFY
    } else {
        0
    };
    let mut ctx_uri: *mut c_void = std::ptr::null_mut();
    if !pmk_context.is_null() {
        let mut cont: *mut c_void = std::ptr::null_mut();
        if com_call_qi(pmk_context, &IID_IUriContainer, &mut cont) >= 0 && !cont.is_null() {
            let _ = com_call_slot(cont, 3, &[(&mut ctx_uri as *mut *mut c_void) as u64]);
            com_call_release(cont);
        }
    }
    let uri = if !ctx_uri.is_null() {
        let mut combined: *mut c_void = std::ptr::null_mut();
        let hr = CoInternetCombineIUri(ctx_uri, p_uri, combine_flag, &mut combined, 0);
        com_call_release(ctx_uri);
        if hr < 0 {
            return hr;
        }
        combined
    } else {
        com_call_add_ref(p_uri);
        p_uri
    };
    let mk = create_moniker_from_uri(uri);
    com_call_release(uri);
    match mk {
        Ok(ptr) => {
            std::ptr::write_unaligned(ppmk, ptr);
            S_OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn CreateURLMoniker(
    pmk_context: *mut c_void,
    sz_url: LPCWSTR,
    ppmk: *mut *mut c_void,
) -> HRESULT {
    CreateURLMonikerEx(pmk_context, sz_url, ppmk, URL_MK_LEGACY)
}

pub unsafe extern "win64" fn IsAsyncMoniker(pmk: *mut c_void) -> HRESULT {
    if pmk.is_null() {
        return E_INVALIDARG;
    }
    let mut am: *mut c_void = std::ptr::null_mut();
    if com_call_qi(pmk, &IID_IAsyncMoniker, &mut am) >= 0 && !am.is_null() {
        com_call_release(am);
        S_OK
    } else {
        S_FALSE
    }
}

// ---------------------------------------------------------------------------
// URLDownloadToFileW / URLDownloadToFileA
// ---------------------------------------------------------------------------

unsafe fn notify_bsc_progress(
    lpfn_cb: *mut c_void,
    progress: u32,
    progress_max: u32,
    status_code: u32,
    status_text: Option<&str>,
) -> HRESULT {
    if lpfn_cb.is_null() {
        return S_OK;
    }
    let wide = status_text.map(strings::to_wide_z);
    let ptr = wide.as_ref().map_or(0u64, |w| w.as_ptr() as u64);
    com_call_slot(
        lpfn_cb,
        6, // IBindStatusCallback::OnProgress
        &[progress as u64, progress_max as u64, status_code as u64, ptr],
    )
    .unwrap_or(S_OK as u64) as HRESULT
}

pub unsafe extern "win64" fn URLDownloadToFileW(
    _p_caller: *mut c_void,
    sz_url: LPCWSTR,
    sz_file_name: LPCWSTR,
    _dw_reserved: u32,
    lpfn_cb: *mut c_void,
) -> HRESULT {
    if sz_url.is_null() {
        return E_INVALIDARG;
    }
    let url = strings::from_wide(sz_url);
    let parsed = match ParsedUri::parse(&url, URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME) {
        Ok(p) => p,
        Err(_) => return INET_E_INVALID_URL,
    };

    let dst_opt = strings::from_wide_opt(sz_file_name).filter(|s| !s.is_empty());

    // 1. Local file:// download
    if parsed.scheme == URL_SCHEME_FILE {
        let Some(src_dos) = file_url_to_dos_path(parsed.absolute_uri.as_deref().unwrap_or(&url))
        else {
            return INET_E_INVALID_URL;
        };
        let Some(src_host) = crate::path::to_host(&src_dos) else {
            return INET_E_RESOURCE_NOT_FOUND;
        };
        let Ok(bytes) = std::fs::read(&src_host) else {
            return INET_E_RESOURCE_NOT_FOUND;
        };
        let total = bytes.len() as u32;
        if notify_bsc_progress(lpfn_cb, 0, total, BINDSTATUS_BEGINDOWNLOADDATA, Some(&url))
            == E_ABORT
        {
            return E_ABORT;
        }
        if let Some(dst_win) = dst_opt {
            let Some(dst_host) = crate::path::to_host(&dst_win) else {
                return INET_E_DOWNLOAD_FAILURE;
            };
            if let Some(parent) = dst_host.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::write(&dst_host, &bytes).is_err() {
                return INET_E_DOWNLOAD_FAILURE;
            }
        }
        let _ = notify_bsc_progress(lpfn_cb, total, total, BINDSTATUS_ENDDOWNLOADDATA, Some(&url));
        return S_OK;
    }

    // 2. HTTP / HTTPS download backed by `crate::misc::winhttp` (rustls TLS 1.2/1.3)
    if parsed.scheme == URL_SCHEME_HTTP || parsed.scheme == URL_SCHEME_HTTPS {
        let ua = strings::to_wide_z(&session::download_user_agent());
        let h_inet = winhttp::InternetOpenW(ua.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0);
        if h_inet == 0 {
            return INET_E_DOWNLOAD_FAILURE;
        }
        let canon = parsed.absolute_uri.as_deref().unwrap_or(&url);
        let canon_w = strings::to_wide_z(canon);
        let h_url = winhttp::InternetOpenUrlW(h_inet, canon_w.as_ptr(), std::ptr::null(), 0, 0, 0);
        if h_url == 0 {
            winhttp::InternetCloseHandle(h_inet);
            return INET_E_RESOURCE_NOT_FOUND;
        }

        if notify_bsc_progress(lpfn_cb, 0, 0, BINDSTATUS_BEGINDOWNLOADDATA, Some(canon)) == E_ABORT {
            winhttp::InternetCloseHandle(h_url);
            winhttp::InternetCloseHandle(h_inet);
            return E_ABORT;
        }

        let mut file_out = if let Some(ref dst_win) = dst_opt {
            let Some(dst_host) = crate::path::to_host(dst_win) else {
                winhttp::InternetCloseHandle(h_url);
                winhttp::InternetCloseHandle(h_inet);
                return INET_E_DOWNLOAD_FAILURE;
            };
            if let Some(parent) = dst_host.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::File::create(&dst_host) {
                Ok(f) => Some(f),
                Err(_) => {
                    winhttp::InternetCloseHandle(h_url);
                    winhttp::InternetCloseHandle(h_inet);
                    return INET_E_DOWNLOAD_FAILURE;
                }
            }
        } else {
            None
        };

        let mut buf = [0u8; 8192];
        let mut total_read: u32 = 0;
        let mut result_hr = S_OK;
        loop {
            let mut got: u32 = 0;
            if winhttp::InternetReadFile(h_url, buf.as_mut_ptr(), buf.len() as u32, &mut got)
                == FALSE
            {
                result_hr = INET_E_DOWNLOAD_FAILURE;
                break;
            }
            if got == 0 {
                break;
            }
            if let Some(ref mut f) = file_out {
                if f.write_all(&buf[..got as usize]).is_err() {
                    result_hr = INET_E_DOWNLOAD_FAILURE;
                    break;
                }
            }
            total_read = total_read.saturating_add(got);
            if notify_bsc_progress(lpfn_cb, total_read, 0, BINDSTATUS_DOWNLOADINGDATA, Some(canon))
                == E_ABORT
            {
                result_hr = E_ABORT;
                break;
            }
        }
        winhttp::InternetCloseHandle(h_url);
        winhttp::InternetCloseHandle(h_inet);
        if result_hr == S_OK {
            let _ = notify_bsc_progress(
                lpfn_cb,
                total_read,
                total_read,
                BINDSTATUS_ENDDOWNLOADDATA,
                Some(canon),
            );
        }
        return result_hr;
    }

    INET_E_UNKNOWN_PROTOCOL
}

pub unsafe extern "win64" fn URLDownloadToFileA(
    p_caller: *mut c_void,
    sz_url: LPCSTR,
    sz_file_name: LPCSTR,
    dw_reserved: u32,
    lpfn_cb: *mut c_void,
) -> HRESULT {
    if sz_url.is_null() {
        return E_INVALIDARG;
    }
    let url_w = strings::to_wide_z(&strings::from_ansi(sz_url));
    let file_w = strings::from_ansi_opt(sz_file_name).map(|s| strings::to_wide_z(&s));
    let file_ptr = file_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    URLDownloadToFileW(p_caller, url_w.as_ptr(), file_ptr, dw_reserved, lpfn_cb)
}

// ---------------------------------------------------------------------------
// Misc Helpers & ClassFactory (`DllGetClassObject`, `DllCanUnloadNow`)
// ---------------------------------------------------------------------------

// Win64 FORMATETC contains a caller-owned DVTARGETDEVICE pointer. Wine's
// IEnumFORMATETC copies the descriptor itself, including its padding, by value.
type FormatEtcBytes = [std::mem::MaybeUninit<u8>; 32];

// Shell32 shares these descriptors but has different Skip semantics.
// Wine 12.0-rc2 dlls/shell32/dataobject.c (Copyright 1998, 1999 Juergen Schmied), LGPL-2.1-or-later.
struct FormatEnum {
    shell: bool,
    entries: Arc<Vec<FormatEtcBytes>>,
    position: Mutex<usize>,
}

static FORMAT_ENUM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe extern "win64" fn format_qi(
    this: *mut ComObj<FormatEnum>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    const IID: Guid = guid("00000103-0000-0000-c000-000000000046");
    qi_helper(this, iid, out, &[IID])
}

unsafe extern "win64" fn format_next(
    this: *mut ComObj<FormatEnum>,
    requested: u32,
    output: *mut FormatEtcBytes,
    fetched: *mut u32,
) -> HRESULT {
    if output.is_null() {
        return E_INVALIDARG;
    }
    let inner = &(*this).inner;
    let mut position = inner.position.lock().unwrap_or_else(|e| e.into_inner());
    let count = inner.entries.len().saturating_sub(*position).min(requested as usize);
    if count != 0 {
        std::ptr::copy_nonoverlapping(inner.entries.as_ptr().add(*position), output, count);
        *position += count;
    }
    if !fetched.is_null() {
        fetched.write_unaligned(count as u32);
    }
    if count == requested as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn format_skip(this: *mut ComObj<FormatEnum>, count: u32) -> HRESULT {
    let inner = &(*this).inner;
    let mut position = inner.position.lock().unwrap_or_else(|e| e.into_inner());
    let target = (*position).saturating_add(count as usize);
    if inner.shell && target >= inner.entries.len() {
        return S_FALSE;
    }
    *position = target;
    if *position > inner.entries.len() { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn format_reset(this: *mut ComObj<FormatEnum>) -> HRESULT {
    *(*this).inner.position.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn format_clone(
    this: *mut ComObj<FormatEnum>,
    output: *mut *mut c_void,
) -> HRESULT {
    if output.is_null() {
        return E_INVALIDARG;
    }
    let inner = &(*this).inner;
    let position = *inner.position.lock().unwrap_or_else(|e| e.into_inner());
    let position = if inner.shell && position >= inner.entries.len() { 0 } else { position };
    output.write_unaligned(new_format_enum(Arc::clone(&inner.entries), position, inner.shell));
    S_OK
}

fn new_format_enum(entries: Arc<Vec<FormatEtcBytes>>, position: usize, shell: bool) -> *mut c_void {
    let table = register_vtable_once(&FORMAT_ENUM_VTBL, || {
        [
            format_qi as *const () as usize,
            com_add_ref::<FormatEnum> as *const () as usize,
            com_release::<FormatEnum> as *const () as usize,
            format_next as *const () as usize,
            format_skip as *const () as usize,
            format_reset as *const () as usize,
            format_clone as *const () as usize,
        ]
    });
    ComObj::new(table, FormatEnum { entries, position: Mutex::new(position), shell }).cast()
}

pub unsafe extern "win64" fn CreateFormatEnumerator(
    count: u32,
    formats: *const u8,
    output: *mut *mut c_void,
) -> HRESULT {
    create_format_enum(count, formats, output, false)
}

pub(super) unsafe fn create_format_enum(
    count: u32,
    formats: *const u8,
    output: *mut *mut c_void,
    shell: bool,
) -> HRESULT {
    if output.is_null() {
        return E_INVALIDARG;
    }
    if count == 0 {
        if !shell {
            return E_FAIL;
        }
        output.write_unaligned(new_format_enum(Arc::new(Vec::new()), 0, true));
        return S_OK;
    }
    let count = count as usize;
    let bytes = count * std::mem::size_of::<FormatEtcBytes>();
    if formats.is_null()
        || crate::kernel32::memory::inaccessible(formats as usize, bytes, false).is_some()
    {
        return E_INVALIDARG;
    }
    let mut entries = Vec::<FormatEtcBytes>::new();
    if entries.try_reserve_exact(count).is_err() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(formats.cast(), entries.as_mut_ptr(), count);
    entries.set_len(count);
    output.write_unaligned(new_format_enum(Arc::new(entries), 0, shell));
    S_OK
}

pub unsafe extern "win64" fn RegisterFormatEnumerator(
    context: *mut c_void,
    enumerator: *mut c_void,
    _reserved: u32,
) -> HRESULT {
    if context.is_null() || enumerator.is_null() {
        return E_INVALIDARG;
    }
    let key = strings::to_wide_z("_EnumFORMATETC_");
    // IBindCtx::RegisterObjectParam. The context owns the registration reference.
    com_call_slot(context, 9, &[key.as_ptr() as u64, enumerator as u64])
        .map_or(E_NOINTERFACE, |hr| hr as HRESULT)
}

pub unsafe extern "win64" fn RevokeFormatEnumerator(
    context: *mut c_void,
    _enumerator: *mut c_void,
) -> HRESULT {
    if context.is_null() {
        return E_INVALIDARG;
    }
    let key = strings::to_wide_z("_EnumFORMATETC_");
    com_call_slot(context, 12, &[key.as_ptr() as u64]).map_or(E_NOINTERFACE, |hr| hr as HRESULT)
}

unsafe fn copy_task_string(src: *const u16) -> Result<*mut u16, HRESULT> {
    if src.is_null() {
        return Ok(std::ptr::null_mut());
    }
    let bytes = strings::wcslen(src)
        .checked_add(1)
        .and_then(|size| size.checked_mul(2))
        .ok_or(E_OUTOFMEMORY)?;
    let dst = CoTaskMemAlloc(bytes);
    if dst.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    std::ptr::copy_nonoverlapping(src.cast::<u8>(), dst.cast(), bytes);
    Ok(dst.cast())
}

pub unsafe extern "win64" fn CopyStgMedium(src: *const u8, dst: *mut u8) -> HRESULT {
    use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock};

    if src.is_null() || dst.is_null() {
        return E_POINTER;
    }
    if crate::kernel32::memory::inaccessible(src as usize, 24, false).is_some()
        || crate::kernel32::memory::inaccessible(dst as usize, 24, true).is_some()
    {
        return E_INVALIDARG;
    }
    if std::ptr::eq(src, dst) {
        return S_OK;
    }
    // Keep ownership consistent with ole32::ReleaseStgMedium. A custom release
    // object owns the data and is the only interface released in that case.
    let tymed = src.cast::<u32>().read_unaligned();
    let data = src.add(8).cast::<*mut c_void>().read_unaligned();
    let owner = src.add(16).cast::<*mut c_void>().read_unaligned();
    let mut copy = data;
    if !owner.is_null() {
        com_call_add_ref(owner);
    } else if !data.is_null() {
        match tymed {
            0 => {}
            1 => {
                // A movable HGLOBAL is a handle, not a heap pointer. Query
                // the memory manager so both fixed and movable media work.
                let size = GlobalSize(data);
                if size == 0 {
                    return E_INVALIDARG;
                }
                let block = GlobalAlloc(0, size);
                if block.is_null() {
                    return E_OUTOFMEMORY;
                }
                let from = GlobalLock(data);
                let to = GlobalLock(block);
                if from.is_null() || to.is_null() {
                    if !from.is_null() {
                        GlobalUnlock(data);
                    }
                    if !to.is_null() {
                        GlobalUnlock(block);
                    }
                    GlobalFree(block);
                    return E_FAIL;
                }
                std::ptr::copy_nonoverlapping(from.cast::<u8>(), to.cast(), size);
                GlobalUnlock(data);
                GlobalUnlock(block);
                copy = block;
            }
            2 => match copy_task_string(data.cast()) {
                Ok(name) => copy = name.cast(),
                Err(hr) => return hr,
            },
            4 | 8 => {
                com_call_add_ref(data);
            }
            // GDI objects require a type-specific duplication operation.
            _ => return E_NOTIMPL,
        }
    }
    std::ptr::copy(src, dst, 24);
    dst.add(8).cast::<*mut c_void>().write_unaligned(copy);
    S_OK
}

// Win64 BINDINFO, including the padding preceding each 64-bit field. A short
// cbSize version must never cause an incomplete pointer to be dereferenced.
const BIND_EXTRA: usize = 8;
const BIND_MEDIUM: usize = 16;
const BIND_VERB: usize = 48;
const BIND_SECURITY: usize = 72;
const BIND_UNKNOWN: usize = 112;

pub unsafe extern "win64" fn CopyBindInfo(src: *const u8, dst: *mut u8) -> HRESULT {
    use super::ole32::CoTaskMemFree;

    if src.is_null() || dst.is_null() {
        return E_POINTER;
    }
    if crate::kernel32::memory::inaccessible(src as usize, 4, false).is_some()
        || crate::kernel32::memory::inaccessible(dst as usize, 4, true).is_some()
    {
        return E_INVALIDARG;
    }
    let src_size = src.cast::<u32>().read_unaligned() as usize;
    let dst_size = dst.cast::<u32>().read_unaligned() as usize;
    // Wine tests/misc.c passes a readable DWORD whose value is 1. A
    // nonzero source smaller than cbSize contains no fields to duplicate.
    // The destination still needs the full DWORD to retain its own size.
    if src_size == 0 || dst_size < 4 {
        return E_INVALIDARG;
    }
    if std::ptr::eq(src, dst) {
        return S_OK;
    }
    let common = src_size.min(dst_size);
    if crate::kernel32::memory::inaccessible(src as usize, common, false).is_some()
        || crate::kernel32::memory::inaccessible(dst as usize, dst_size, true).is_some()
    {
        return E_INVALIDARG;
    }
    let duplicate = |offset: usize| {
        if common >= offset + 8 {
            copy_task_string(src.add(offset).cast::<*const u16>().read_unaligned())
        } else {
            Ok(std::ptr::null_mut())
        }
    };
    // Acquire every owned field before publishing anything to the destination.
    let extra = match duplicate(BIND_EXTRA) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let verb = match duplicate(BIND_VERB) {
        Ok(value) => value,
        Err(hr) => {
            CoTaskMemFree(extra.cast());
            return hr;
        }
    };
    let mut medium = [0u8; 24];
    if common >= BIND_MEDIUM + 24 {
        let hr = CopyStgMedium(src.add(BIND_MEDIUM), medium.as_mut_ptr());
        if hr < 0 {
            CoTaskMemFree(extra.cast());
            CoTaskMemFree(verb.cast());
            return hr;
        }
    }
    let mut unknown: *mut c_void = std::ptr::null_mut();
    if common >= BIND_UNKNOWN + 8 {
        unknown = src.add(BIND_UNKNOWN).cast::<*mut c_void>().read_unaligned();
        if !unknown.is_null() {
            com_call_add_ref(unknown);
        }
    }
    std::ptr::copy(src, dst, common);
    std::ptr::write_bytes(dst.add(common), 0, dst_size - common);
    dst.cast::<u32>().write_unaligned(dst_size as u32);
    if dst_size >= BIND_EXTRA + 8 {
        dst.add(BIND_EXTRA).cast::<*mut u16>().write_unaligned(extra);
    }
    if dst_size >= BIND_MEDIUM + 24 {
        std::ptr::copy_nonoverlapping(medium.as_ptr(), dst.add(BIND_MEDIUM), 24);
    }
    if dst_size >= BIND_VERB + 8 {
        dst.add(BIND_VERB).cast::<*mut u16>().write_unaligned(verb);
    }
    if dst_size >= BIND_SECURITY + 24 {
        std::ptr::write_bytes(dst.add(BIND_SECURITY), 0, 24);
    }
    if dst_size >= BIND_UNKNOWN + 8 {
        dst.add(BIND_UNKNOWN).cast::<*mut c_void>().write_unaligned(unknown);
    }
    S_OK
}

pub unsafe extern "win64" fn ReleaseBindInfo(info: *mut u8) {
    if info.is_null() || crate::kernel32::memory::inaccessible(info as usize, 4, true).is_some() {
        return;
    }
    let size = info.cast::<u32>().read_unaligned() as usize;
    if size < 4 || crate::kernel32::memory::inaccessible(info as usize, size, true).is_some() {
        return;
    }
    // Disconnect all ownership first. A guest Release may reenter this routine.
    let get_ptr = |offset: usize| {
        if size >= offset + 8 {
            info.add(offset).cast::<*mut c_void>().read_unaligned()
        } else {
            std::ptr::null_mut()
        }
    };
    let extra = get_ptr(BIND_EXTRA);
    let verb = get_ptr(BIND_VERB);
    let unknown = get_ptr(BIND_UNKNOWN);
    let mut medium = [0u8; 24];
    if size >= BIND_MEDIUM + 24 {
        std::ptr::copy_nonoverlapping(info.add(BIND_MEDIUM), medium.as_mut_ptr(), 24);
    }
    if size > 4 {
        std::ptr::write_bytes(info.add(4), 0, size - 4);
    }
    super::ole32::CoTaskMemFree(extra);
    super::ole32::CoTaskMemFree(verb);
    ReleaseStgMedium(medium.as_mut_ptr().cast());
    if !unknown.is_null() {
        com_call_release(unknown);
    }
}

struct UrlMonikerFactoryInner;

static MK_FACTORY_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe extern "win64" fn mkf_qi(
    this: *mut ComObj<UrlMonikerFactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn mkf_create_instance(
    _this: *mut ComObj<UrlMonikerFactoryInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_url_moniker_class(riid, ppv)
}

unsafe extern "win64" fn mkf_lock_server(
    _this: *mut ComObj<UrlMonikerFactoryInner>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

fn mk_factory_vtbl() -> *const usize {
    register_vtable_once(&MK_FACTORY_VTBL, || {
        [
            mkf_qi as *const () as usize,
            com_add_ref::<UrlMonikerFactoryInner> as *const () as usize,
            com_release::<UrlMonikerFactoryInner> as *const () as usize,
            mkf_create_instance as *const () as usize,
            mkf_lock_server as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_url_moniker_class(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    match create_moniker_from_uri(std::ptr::null_mut()) {
        Ok(mk) => {
            let hr = com_call_qi(mk, riid, ppv);
            com_call_release(mk);
            hr
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid as *const Guid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_StdURLMoniker {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let obj = ComObj::new(mk_factory_vtbl(), UrlMonikerFactoryInner);
    let hr = mkf_qi(obj, riid as *const Guid, ppv);
    com_release(obj);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wine12_urlmon_registrations_and_propsys_ordinals() {
        let builder: unsafe extern "win64" fn(*mut c_void, u32, usize, *mut *mut c_void) -> HRESULT = CreateIUriBuilder;
        assert_eq!(crate::lookup("iertutil.dll", "CreateIUriBuilder"), Some(builder as *const ()));
        assert_eq!(crate::lookup("urlmon.dll", "CreateIUriBuilder"), Some(builder as *const ()));
        let back: unsafe extern "win64" fn(*mut c_void) -> HRESULT = HlinkGoBack;
        let forward: unsafe extern "win64" fn(*mut c_void) -> HRESULT = HlinkGoForward;
        let nav_name: unsafe extern "win64" fn(*mut c_void, LPCWSTR) -> HRESULT = HlinkNavigateString;
        let nav_mk: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = HlinkNavigateMoniker;
        let simple_name: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, LPCWSTR, *mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT = HlinkSimpleNavigateToString;
        let simple_mk: unsafe extern "win64" fn(*mut c_void, LPCWSTR, LPCWSTR, *mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT = HlinkSimpleNavigateToMoniker;
        let register_media: unsafe extern "win64" fn(u32, *const LPCSTR, *mut u16) -> HRESULT = RegisterMediaTypes;
        let find_media: unsafe extern "win64" fn(LPCSTR, *mut u16) -> HRESULT = FindMediaType;
        let register_class: unsafe extern "win64" fn(*mut c_void, u32, *const LPCSTR, *const Guid, u32) -> HRESULT = RegisterMediaTypeClass;
        let find_class: unsafe extern "win64" fn(*mut c_void, LPCSTR, *mut Guid, u32) -> HRESULT = FindMediaTypeClass;
        let installed_class: unsafe extern "win64" fn(*const Guid, LPCWSTR, u32, u32, LPCWSTR, *mut c_void, u32, *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = CoGetClassObjectFromURL;
        let class_or_mime: unsafe extern "win64" fn(*mut c_void, LPCWSTR, *const c_void, u32, LPCWSTR, u32, *mut Guid) -> HRESULT = GetClassFileOrMime;
        for (name, address) in [
            ("HlinkGoBack", back as *const ()),
            ("HlinkGoForward", forward as *const ()),
            ("HlinkNavigateString", nav_name as *const ()),
            ("HlinkNavigateMoniker", nav_mk as *const ()),
            ("HlinkSimpleNavigateToString", simple_name as *const ()),
            ("HlinkSimpleNavigateToMoniker", simple_mk as *const ()),
            ("RegisterMediaTypes", register_media as *const ()),
            ("FindMediaType", find_media as *const ()),
            ("RegisterMediaTypeClass", register_class as *const ()),
            ("FindMediaTypeClass", find_class as *const ()),
            ("CoGetClassObjectFromURL", installed_class as *const ()),
            ("GetClassFileOrMime", class_or_mime as *const ()),
        ] {
            assert_eq!(crate::lookup("urlmon.dll", name), Some(address), "{name}");
        }
        let pull_a: unsafe extern "win64" fn(*mut c_void, LPCSTR, u32, *mut c_void) -> HRESULT = URLOpenPullStreamA;
        let pull_w: unsafe extern "win64" fn(*mut c_void, LPCWSTR, u32, *mut c_void) -> HRESULT = URLOpenPullStreamW;
        assert_eq!(crate::lookup("urlmon.dll", "URLOpenPullStreamA"), Some(pull_a as *const ()));
        assert_eq!(crate::lookup("urlmon.dll", "URLOpenPullStreamW"), Some(pull_w as *const ()));
        let compare: unsafe extern "win64" fn(*const u8, u32, *const u8, u32, u32) -> HRESULT = CompareSecurityIds;
        assert_eq!(crate::lookup("urlmon.dll", "CompareSecurityIds"), Some(compare as *const ()));
        let security_factory: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, u32) -> HRESULT = CoInternetCreateSecurityManager;
        assert_eq!(crate::lookup("urlmon.dll", "CoInternetCreateSecurityManager"), Some(security_factory as *const ()));
        let zone_factory: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, u32) -> HRESULT = CoInternetCreateZoneManager;
        assert_eq!(crate::lookup("urlmon.dll", "CoInternetCreateZoneManager"), Some(zone_factory as *const ()));
        for (name, address) in [
            ("URLOpenBlockingStreamA", URLOpenBlockingStreamA as *const ()),
            ("URLOpenBlockingStreamW", URLOpenBlockingStreamW as *const ()),
            ("URLOpenStreamA", URLOpenStreamA as *const ()),
            ("URLOpenStreamW", URLOpenStreamW as *const ()),
            ("URLDownloadToCacheFileA", URLDownloadToCacheFileA as *const ()),
            ("URLDownloadToCacheFileW", URLDownloadToCacheFileW as *const ()),
            ("BindAsyncMoniker", BindAsyncMoniker as *const ()),
            ("CreateAsyncBindCtx", CreateAsyncBindCtx as *const ()),
            ("CreateAsyncBindCtxEx", CreateAsyncBindCtxEx as *const ()),
            ("RegisterBindStatusCallback", RegisterBindStatusCallback as *const ()),
            ("RevokeBindStatusCallback", RevokeBindStatusCallback as *const ()),
            ("CoInternetGetSecurityUrl", CoInternetGetSecurityUrl as *const ()),
            ("CoInternetGetSecurityUrlEx", CoInternetGetSecurityUrlEx as *const ()),
            ("CoInternetQueryInfo", CoInternetQueryInfo as *const ()),
            ("MkParseDisplayNameEx", MkParseDisplayNameEx as *const ()),
            ("CoInternetIsFeatureEnabled", CoInternetIsFeatureEnabled as *const ()),
            ("CoInternetSetFeatureEnabled", CoInternetSetFeatureEnabled as *const ()),
            ("CoInternetIsFeatureEnabledForUrl", CoInternetIsFeatureEnabledForUrl as *const ()),
            ("CoInternetIsFeatureZoneElevationEnabled", CoInternetIsFeatureZoneElevationEnabled as *const ()),
        ] {
            assert_eq!(crate::lookup("urlmon.dll", name), Some(address), "{name}");
        }
        assert_eq!(crate::lookup("iertutil.dll", "PrivateCoInternetParseIUri"), Some(PrivateCoInternetParseIUri as *const ()));
        assert_eq!(crate::lookup("iertutil.dll", "PrivateCoInternetCombineIUri"), Some(PrivateCoInternetCombineIUri as *const ()));
        let ua: unsafe extern "win64" fn(*const c_void, *mut LPWSTR) -> HRESULT =
            session::map_browser_emulation_mode_to_user_agent;
        assert_eq!(crate::lookup_ordinal("urlmon.dll", 445), Some(ua as *const ()));
        assert_eq!(crate::lookup("urlmon.dll", "MapBrowserEmulationModeToUserAgent"), None);
        let esc: unsafe extern "win64" fn() -> BOOL = IsInternetESCEnabledLocal;
        assert_eq!(crate::lookup_ordinal("urlmon.dll", 108), Some(esc as *const ()));
        assert_eq!(crate::lookup("urlmon.dll", "IsInternetESCEnabledLocal"), None);
        let init: unsafe extern "win64" fn(HINSTANCE, u32, *mut u8) -> HRESULT = propsys::InitVariantFromResource;
        let convert: unsafe extern "win64" fn(*const u8, u32) -> u32 = propsys::VariantToUInt32WithDefault;
        for (ordinal, name, address) in [
            (363, "InitVariantFromResource", init as *const ()),
            (387, "VariantToUInt32WithDefault", convert as *const ()),
        ] {
            assert_eq!(crate::lookup("propsys.dll", name), Some(address));
            assert_eq!(crate::lookup_ordinal("urlmon.dll", ordinal), Some(address));
            assert_eq!(crate::lookup("urlmon.dll", name), None);
        }
        let mut value = [0u8; 25];
        let variant = unsafe { value.as_mut_ptr().add(1) };
        unsafe {
            assert_eq!(convert(variant, 77), 77);
            variant.cast::<u16>().write_unaligned(19); // VT_UI4
            variant.add(8).cast::<u32>().write_unaligned(1234);
            assert_eq!(convert(variant, 77), 1234);
        }
    }

    #[test]
    fn extract_routes_to_cabinet_ordinal_three_and_preserves_member_checks() {
        use crate::misc::cabinet::{self, EXTRACT_EXTRACTFILES, SESSION};
        use crate::path::tests::scoped_mount_for_test;
        use std::fs;

        let entry = crate::lookup("urlmon.dll", "Extract").expect("urlmon!Extract");
        assert_eq!(entry, cabinet::Extract as *const ());
        assert_eq!(crate::lookup("cabinet.dll", "Extract"), Some(entry));
        assert_eq!(crate::lookup_ordinal("cabinet.dll", 3), Some(entry));
        // URLMON exports by name. The numbered entry belongs to CABINET.
        assert_ne!(crate::lookup_ordinal("urlmon.dll", 3), Some(entry));

        let root = std::env::temp_dir().join(format!("pf_urlmon_cab_{}", std::process::id()));
        let destination = root.join("output");
        fs::create_dir_all(&destination).unwrap();
        let _mount = scoped_mount_for_test(r"S:\UrlmonCab", &root);
        let archive = root.join("input.cab");
        fs::write(&archive, cabinet::tests::test_cabinet(&[b"nested\\hello.txt"])).unwrap();
        unsafe {
            // Use the same native/guest bridge as a translated indirect call.
            let invoke = |session: *mut SESSION| {
                crate::call_guest8(
                    entry as usize, session as u64, b"S:\\UrlmonCab\\input.cab\0".as_ptr() as u64,
                    0, 0, 0, 0, 0, 0,
                ) as HRESULT
            };
            assert_eq!(invoke(std::ptr::null_mut()), E_INVALIDARG);
            let mut storage = [0u8; std::mem::size_of::<SESSION>() + 1];
            let session = storage.as_mut_ptr().add(1).cast::<SESSION>();
            let mut settings: SESSION = std::mem::zeroed();
            settings.Operation = EXTRACT_EXTRACTFILES;
            let path = b"S:\\UrlmonCab\\output";
            settings.Destination[..path.len()].copy_from_slice(path);
            session.write_unaligned(settings);
            assert_eq!(invoke(session), S_OK);
            assert_eq!(session.read_unaligned().FileSize, 4);
            assert_eq!(fs::read(destination.join("nested/hello.txt")).unwrap(), b"test");

            fs::write(&archive, cabinet::tests::test_cabinet(&[b"..\\outside.txt"])).unwrap();
            assert_eq!(invoke(session), E_FAIL);
            assert_ne!(session.read_unaligned().Error.fError, FALSE);
            assert!(!root.join("outside.txt").exists());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn format_enumerator_copies_packed_input_and_clones_position() {
        unsafe {
            let mut formats = [0_u8; 65];
            let p = formats.as_mut_ptr().add(1);
            p.cast::<u16>().write_unaligned(8);
            p.add(32).cast::<u16>().write_unaligned(13);
            let mut obj = std::ptr::null_mut();
            assert_eq!(CreateFormatEnumerator(1, p, std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(CreateFormatEnumerator(0, p, &mut obj), E_FAIL);
            assert_eq!(CreateFormatEnumerator(2, p, &mut obj), S_OK);
            formats.fill(0);
            let mut data = [0xcc_u8; 66];
            let out = data.as_mut_ptr().add(1);
            let mut count = [0xccu8; 6];
            let fetched = count.as_mut_ptr().add(1).cast::<u32>();
            let next = |object, n| {
                com_call_slot(object, 3, &[n, out as u64, fetched as u64]).unwrap() as HRESULT
            };
            assert_eq!(next(obj, 1), S_OK);
            assert_eq!(fetched.read_unaligned(), 1);
            assert_eq!(out.cast::<u16>().read_unaligned(), 8);
            let mut clone: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(obj, 6, &[(&mut clone as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(next(obj, 2), S_FALSE);
            assert_eq!(fetched.read_unaligned(), 1);
            assert_eq!(out.cast::<u16>().read_unaligned(), 13);
            assert_eq!(next(obj, 1), S_FALSE);
            assert_eq!(fetched.read_unaligned(), 0);
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(next(clone, 1), S_OK);
            assert_eq!(out.cast::<u16>().read_unaligned(), 13);
            assert_eq!(com_call_slot(clone, 5, &[]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot(clone, 4, &[3]).unwrap() as HRESULT, S_FALSE);
            assert_eq!(next(clone, 0), S_OK);
            assert_eq!(com_call_release(clone), 0);
            assert_eq!((data[0], data[65], count[0], count[5]), (0xcc, 0xcc, 0xcc, 0xcc));
            assert_eq!(RegisterFormatEnumerator(std::ptr::null_mut(), std::ptr::null_mut(), 0), E_INVALIDARG);
            assert_eq!(RevokeFormatEnumerator(std::ptr::null_mut(), std::ptr::null_mut()), E_INVALIDARG);
        }
    }

    #[test]
    fn copy_bind_info_short_source_clears_only_the_declared_destination() {
        unsafe {
            let mut header = [0u8; 5];
            let src = header.as_mut_ptr().add(1);
            for size in 0..=3 {
                let mut destination = [0x5au8; 134];
                let dst = destination.as_mut_ptr().add(1);
                src.cast::<u32>().write_unaligned(size);
                dst.cast::<u32>().write_unaligned(132);
                let hr = CopyBindInfo(src, dst);
                assert_eq!(hr, if size == 0 { E_INVALIDARG } else { S_OK });
                assert_eq!(dst.cast::<u32>().read_unaligned(), 132);
                let expected = if size == 0 { 0x5a } else { 0 };
                assert!(destination[5..133].iter().all(|&b| b == expected));
                assert_eq!((destination[0], destination[133]), (0x5a, 0x5a));
            }
        }
    }

    #[test]
    fn copy_bind_info_owns_strings_and_honors_structure_extent() {
        unsafe {
            let extra = strings::to_wide_z("query");
            let verb = strings::to_wide_z("CUSTOM");
            let mut src = [0u8; 130];
            let mut dst = [0xccu8; 130];
            let p = src.as_mut_ptr().add(1);
            let q = dst.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(128);
            p.add(BIND_EXTRA).cast::<*const u16>().write_unaligned(extra.as_ptr());
            p.add(BIND_VERB).cast::<*const u16>().write_unaligned(verb.as_ptr());
            p.add(BIND_SECURITY).write(24);
            q.cast::<u32>().write_unaligned(3);
            assert_eq!(CopyBindInfo(p, q), E_INVALIDARG);
            q.cast::<u32>().write_unaligned(128);
            assert_eq!(CopyBindInfo(p, q), S_OK);
            let get = |offset: usize| q.add(offset).cast::<*const u16>().read_unaligned();
            assert_ne!(get(BIND_EXTRA), extra.as_ptr());
            assert_ne!(get(BIND_VERB), verb.as_ptr());
            assert_eq!(strings::from_wide(get(BIND_EXTRA)), "query");
            assert_eq!(strings::from_wide(get(BIND_VERB)), "CUSTOM");
            assert_eq!(q.add(BIND_SECURITY).read(), 0);
            ReleaseBindInfo(q);
            ReleaseBindInfo(q);
            assert_eq!(q.cast::<u32>().read_unaligned(), 128);
            assert!(get(BIND_EXTRA).is_null());
            assert!(get(BIND_VERB).is_null());
            assert_eq!((dst[0], dst[129]), (0xcc, 0xcc));
            q.cast::<u32>().write_unaligned(16);
            q.add(16).write(0xaa);
            assert_eq!(CopyBindInfo(p, q), S_OK);
            assert_eq!(strings::from_wide(get(BIND_EXTRA)), "query");
            ReleaseBindInfo(q);
            assert_eq!(q.add(16).read(), 0xaa);
        }
    }

    #[test]
    fn bind_info_headers_are_preflighted_and_movable_media_are_copied() {
        use crate::kernel32::memory::{GlobalAlloc, GlobalLock, GlobalUnlock};
        unsafe {
            let mut buf = [0_u8; 128];
            buf[0] = 128;
            // Address wraparound fails the range check before any cbSize read.
            let bad = (usize::MAX - 1) as *mut u8;
            assert_eq!(CopyBindInfo(bad, buf.as_mut_ptr()), E_INVALIDARG);
            assert_eq!(CopyBindInfo(buf.as_ptr(), bad), E_INVALIDARG);
            assert_eq!(CopyStgMedium(bad, buf.as_mut_ptr()), E_INVALIDARG);
            ReleaseBindInfo(bad);
            assert_eq!(buf[0], 128);
            let handle = GlobalAlloc(0x42, 16);
            let data = GlobalLock(handle).cast::<u8>();
            assert!(!data.is_null());
            data.add(15).write(0x56);
            GlobalUnlock(handle);
            let mut src = [1u64, handle as u64, 0];
            let mut dst = [0u64; 3];
            assert_eq!(CopyStgMedium(src.as_ptr().cast(), dst.as_mut_ptr().cast()), S_OK);
            ReleaseStgMedium(src.as_mut_ptr().cast());
            let copy = dst[1] as *mut c_void;
            assert_eq!(GlobalLock(copy).cast::<u8>().add(15).read(), 0x56);
            GlobalUnlock(copy);
            ReleaseStgMedium(dst.as_mut_ptr().cast());
        }
    }

    #[test]
    fn copy_storage_medium_duplicates_global_bytes_without_aliasing() {
        unsafe {
            let global = crate::kernel32::memory::GlobalAlloc(0, 12);
            assert!(!global.is_null());
            std::ptr::write_bytes(global.cast::<u8>(), 0x7b, 12);
            let mut src = [0_u8; 25];
            let mut dst = [0_u8; 25];
            let p = src.as_mut_ptr().add(1);
            let q = dst.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(1);
            p.add(8).cast::<*mut c_void>().write_unaligned(global);
            assert_eq!(CopyStgMedium(std::ptr::null(), q), E_POINTER);
            assert_eq!(CopyStgMedium(p, q), S_OK);
            let copy = q.add(8).cast::<*mut c_void>().read_unaligned();
            assert_ne!(copy, global);
            assert_eq!(std::slice::from_raw_parts(copy.cast::<u8>(), 12), &[0x7b; 12]);
            copy.cast::<u8>().write(0);
            assert_eq!(global.cast::<u8>().read(), 0x7b);
            ReleaseStgMedium(q.cast());
            ReleaseStgMedium(p.cast());
        }
    }

    unsafe fn bstr_call(iuri: *mut c_void, slot: usize) -> (HRESULT, String) {
        let mut b: *mut u16 = std::ptr::null_mut();
        let hr = com_call_slot(iuri, slot, &[(&mut b as *mut *mut u16) as u64]).unwrap() as HRESULT;
        let s = if b.is_null() {
            String::new()
        } else {
            let out = strings::from_wide(b);
            SysFreeString(b);
            out
        };
        (hr, s)
    }

    #[test]
    fn create_uri_and_properties() {
        unsafe {
            let u = strings::to_wide_z(
                "https://user:pass@sub.example.com:8443/a/b/../c/index.html?k=1#sec",
            );
            let mut iuri: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateUri(u.as_ptr(), 0, 0, &mut iuri), S_OK);
            assert!(!iuri.is_null());

            assert_eq!(bstr_call(iuri, 19), (S_OK, "https".to_string())); // GetSchemeName
            assert_eq!(bstr_call(iuri, 13), (S_OK, "sub.example.com".to_string())); // GetHost
            assert_eq!(bstr_call(iuri, 10), (S_OK, "example.com".to_string())); // GetDomain
            assert_eq!(bstr_call(iuri, 15), (S_OK, "/a/c/index.html".to_string())); // GetPath
            assert_eq!(bstr_call(iuri, 11), (S_OK, ".html".to_string())); // GetExtension
            assert_eq!(bstr_call(iuri, 17), (S_OK, "?k=1".to_string())); // GetQuery
            assert_eq!(bstr_call(iuri, 12), (S_OK, "#sec".to_string())); // GetFragment
            assert_eq!(bstr_call(iuri, 21), (S_OK, "user".to_string())); // GetUserName
            assert_eq!(bstr_call(iuri, 14), (S_OK, "pass".to_string())); // GetPassword

            let mut port: u32 = 0;
            let mut scheme: u32 = 0;
            let mut htype: u32 = 0;
            assert_eq!(com_call_slot(iuri, 23, &[(&mut port as *mut u32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(port, 8443);
            assert_eq!(com_call_slot(iuri, 24, &[(&mut scheme as *mut u32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(scheme, URL_SCHEME_HTTPS);
            assert_eq!(com_call_slot(iuri, 22, &[(&mut htype as *mut u32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(htype, URI_HOST_DNS);

            // CreateUriWithFragment & CreateUriFromMultiByteString
            let base = strings::to_wide_z("http://example.com/page");
            let frag = strings::to_wide_z("top");
            let mut iuri2: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateUriWithFragment(base.as_ptr(), frag.as_ptr(), 0, 0, &mut iuri2), S_OK);
            assert_eq!(bstr_call(iuri2, 12), (S_OK, "#top".to_string()));

            let mut iuri3: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateUriFromMultiByteString(b"http://example.com/page#top\0".as_ptr(), 0, 65001, 0, 0, &mut iuri3),
                S_OK
            );
            let mut eq: BOOL = FALSE;
            assert_eq!(
                com_call_slot(iuri2, 27, &[iuri3 as u64, (&mut eq as *mut BOOL) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(eq, TRUE);

            com_call_release(iuri3);
            com_call_release(iuri2);
            com_call_release(iuri);
        }
    }

    #[test]
    fn parse_combine_compare_and_valid_url() {
        unsafe {
            let base = strings::to_wide_z("https://example.com/dir/page.html");
            let rel = strings::to_wide_z("../img/logo.png?v=2");
            let mut out = [0u16; 256];
            let mut out_len: u32 = 0;

            assert_eq!(
                CoInternetCombineUrl(base.as_ptr(), rel.as_ptr(), 0, out.as_mut_ptr(), 256, &mut out_len, 0),
                S_OK
            );
            assert_eq!(strings::from_wide(out.as_ptr()), "https://example.com/img/logo.png?v=2");

            // Parse schema & domain & root document
            let mut res_len: u32 = 0;
            assert_eq!(
                CoInternetParseUrl(base.as_ptr(), PARSE_SCHEMA, 0, out.as_mut_ptr(), 256, &mut res_len, 0),
                S_OK
            );
            assert_eq!(strings::from_wide(out.as_ptr()), "https");

            assert_eq!(
                CoInternetParseUrl(base.as_ptr(), PARSE_DOMAIN, 0, out.as_mut_ptr(), 256, &mut res_len, 0),
                S_OK
            );
            assert_eq!(strings::from_wide(out.as_ptr()), "example.com");

            assert_eq!(
                CoInternetParseUrl(base.as_ptr(), PARSE_ROOTDOCUMENT, 0, out.as_mut_ptr(), 256, &mut res_len, 0),
                S_OK
            );
            assert_eq!(strings::from_wide(out.as_ptr()), "https://example.com");

            // CombineUrlEx & CompareUrl & IsValidURL
            let mut base_iuri: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateUri(base.as_ptr(), 0, 0, &mut base_iuri), S_OK);
            let mut comb_iuri: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoInternetCombineUrlEx(base_iuri, rel.as_ptr(), 0, &mut comb_iuri, 0), S_OK);
            assert_eq!(
                CoInternetParseIUri(comb_iuri, PARSE_CANONICALIZE, 0, out.as_mut_ptr(), 256, &mut res_len, 0),
                S_OK
            );
            assert_eq!(strings::from_wide(out.as_ptr()), "https://example.com/img/logo.png?v=2");

            assert_eq!(CoInternetCompareUrl(base.as_ptr(), base.as_ptr(), 0), S_OK);
            assert_eq!(IsValidURL(std::ptr::null_mut(), base.as_ptr(), 0), S_OK);
            let bad = strings::to_wide_z("not a url");
            assert_eq!(IsValidURL(std::ptr::null_mut(), bad.as_ptr(), 0), S_FALSE);

            com_call_release(comb_iuri);
            com_call_release(base_iuri);
        }
    }

    #[test]
    fn mime_sniffing_user_agent_session_moniker_and_file_download() {
        unsafe {
            // MIME sniffing: PNG header
            let png = b"\x89PNG\r\n\x1A\n\x00\x00\x00\rIHDR";
            let mut mime_out: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                FindMimeFromData(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    png.as_ptr() as *const c_void,
                    png.len() as u32,
                    std::ptr::null(),
                    0,
                    &mut mime_out,
                    0,
                ),
                S_OK
            );
            assert_eq!(strings::from_wide(mime_out), "image/x-png");
            crate::misc::ole32::CoTaskMemFree(mime_out as *mut c_void);

            // MIME sniffing: HTML
            let html = b"<html><body>Hi</body></html>";
            assert_eq!(
                FindMimeFromData(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    html.as_ptr() as *const c_void,
                    html.len() as u32,
                    std::ptr::null(),
                    0,
                    &mut mime_out,
                    0,
                ),
                S_OK
            );
            assert_eq!(strings::from_wide(mime_out), "text/html");
            crate::misc::ole32::CoTaskMemFree(mime_out as *mut c_void);

            // ObtainUserAgentString
            let mut ua_buf = [0u8; 256];
            let mut ua_sz: u32 = ua_buf.len() as u32;
            assert_eq!(ObtainUserAgentString(0, ua_buf.as_mut_ptr(), &mut ua_sz), S_OK);
            let ua_str = strings::from_ansi(ua_buf.as_ptr());
            assert!(ua_str.contains("Mozilla/"));

            // CoInternetGetSession
            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoInternetGetSession(0, &mut sess, 0), S_OK);
            assert!(!sess.is_null());
            com_call_release(sess);

            // CreateURLMonikerEx + GetDisplayName + IsAsyncMoniker
            let url_w = strings::to_wide_z("https://example.com/test.dat");
            let mut mk: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateURLMonikerEx(std::ptr::null_mut(), url_w.as_ptr(), &mut mk, URL_MK_UNIFORM), S_OK);
            assert_eq!(IsAsyncMoniker(mk), S_OK);
            let mut disp: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mk, 20, &[0, 0, (&mut disp as *mut *mut u16) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(strings::from_wide(disp), "https://example.com/test.dat");
            crate::misc::ole32::CoTaskMemFree(disp as *mut c_void);
            com_call_release(mk);

            // URLDownloadToFileA/W with local file:// URL
            let dir = std::env::temp_dir().join(format!("urlmon_dl_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let src = dir.join("src.bin");
            let dst = dir.join("dst.bin");
            std::fs::write(&src, b"hello urlmon").unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test("Y:\\UrlmonDlTest", &dir);
            let src_win = crate::path::to_win(&src).expect("scoped mount resolves src");
            let dst_win = crate::path::to_win(&dst).expect("scoped mount resolves dst");
            let src_url = format!("file:///{}", src_win.replace('\\', "/"));
            let url_c = format!("{src_url}\0");
            let dst_c = format!("{dst_win}\0");
            assert_eq!(
                URLDownloadToFileA(
                    std::ptr::null_mut(),
                    url_c.as_ptr(),
                    dst_c.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            assert_eq!(std::fs::read(&dst).unwrap(), b"hello urlmon");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn urlmon_exports_uri_fragment_multibyte_and_combine_iuri() {
        let dll = crate::misc::dlls()
            .into_iter()
            .find(|d| d.name == "urlmon.dll")
            .expect("urlmon.dll registered");
        for req in [
            "CreateUri",
            "CreateUriWithFragment",
            "CreateUriFromMultiByteString",
            "CoInternetParseUrl",
            "CoInternetParseIUri",
            "CoInternetCombineUrl",
            "CoInternetCombineUrlEx",
            "CoInternetCombineIUri",
            "CoInternetCompareUrl",
            "FindMimeFromData",
            "IsValidURL",
            "CoInternetGetSession",
            "ObtainUserAgentString",
            "CreateURLMonikerEx",
            "URLDownloadToFileA",
            "URLDownloadToFileW",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == req),
                "urlmon.dll missing export {req}"
            );
        }
        assert!(dll.ordinals.iter().any(|&(o, n)| o == 328 && n == "VariantCompare"));

        unsafe {
            // CreateUriWithFragment
            let base_w = strings::to_wide_z("https://example.com/page");
            let frag_w = strings::to_wide_z("section1");
            let mut u1: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateUriWithFragment(base_w.as_ptr(), frag_w.as_ptr(), 0, 0, &mut u1),
                S_OK
            );
            let mut abs_b: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(u1, 9, &[(&mut abs_b as *mut *mut u16) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(strings::from_wide(abs_b), "https://example.com/page#section1");
            SysFreeString(abs_b);

            // CreateUriFromMultiByteString + CoInternetCombineIUri
            let rel_a = b"sub/item.json\0";
            let mut u_rel: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateUriFromMultiByteString(rel_a.as_ptr(), 0, 0, 0, 0, &mut u_rel),
                E_INVALIDARG
            );
            assert_eq!(
                CreateUriFromMultiByteString(
                    rel_a.as_ptr(),
                    0,
                    0,
                    URI_CREATE_ALLOW_RELATIVE,
                    0,
                    &mut u_rel,
                ),
                S_OK
            );
            let mut u_comb: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoInternetCombineIUri(u1, u_rel, 0, &mut u_comb, 0), S_OK);
            let mut comb_b: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(u_comb, 9, &[(&mut comb_b as *mut *mut u16) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(strings::from_wide(comb_b), "https://example.com/sub/item.json");
            SysFreeString(comb_b);

            com_call_release(u_comb);
            com_call_release(u_rel);
            com_call_release(u1);
        }
    }

    #[test]
    fn session_get_option_slot9_and_release_bind_info_short_struct() {
        unsafe {
            // 1. IInternetSession::GetSessionOption (slot 9) delegates to UrlMkGetSessionOption.
            let mut session: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoInternetGetSession(0, &mut session, 0), S_OK);
            let mut enc: u32 = 0;
            let mut len: u32 = 4;
            assert_eq!(
                com_call_slot(
                    session,
                    9, // GetSessionOption
                    &[
                        URLMON_OPTION_URL_ENCODING as u64,
                        (&mut enc as *mut u32) as u64,
                        (&mut len as *mut u32) as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(enc, URL_ENCODING_ENABLE_UTF8);
            assert_eq!(len, 4);
            com_call_release(session);

            // 2. ReleaseBindInfo with 0 < cbSize < 16 must NOT read or clear offset 8.
            let mut small = [0xAAu8; 16];
            small[0..4].copy_from_slice(&8u32.to_le_bytes());
            ReleaseBindInfo(small.as_mut_ptr());
            assert_eq!(&small[8..16], &[0xAAu8; 8]);
        }
    }

    #[test]
    fn url_moniker_drops_mutex_before_com_addref_isequal_and_release() {
        use std::sync::atomic::AtomicUsize;

        #[repr(C)]
        struct ReentrantUri {
            _vtbl: *const usize,
            refs: AtomicU32,
            moniker: AtomicUsize,
            addref_reentries: AtomicU32,
            isequal_reentries: AtomicU32,
        }

        static REENTRANT_URI_VTBL: OnceLock<[usize; 28]> = OnceLock::new();

        unsafe extern "win64" fn ru_qi(
            this: *mut ReentrantUri,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if ppv.is_null() {
                return E_POINTER;
            }
            write_null_out(ppv);
            let Some(iid) = read_guid(riid) else {
                return E_INVALIDARG;
            };
            if iid == IID_IUnknown || iid == IID_IUri {
                ru_add_ref(this);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }

        unsafe extern "win64" fn ru_add_ref(this: *mut ReentrantUri) -> u32 {
            let new_refs = (*this).refs.fetch_add(1, Ordering::AcqRel) + 1;
            let mk = (*this).moniker.load(Ordering::Acquire) as *mut c_void;
            if !mk.is_null() {
                // Re-enter UrlMonikerObj::Hash (slot 14), which acquires `UrlMonikerObj::data`.
                // Would deadlock if `uc_get_iuri` or `mk_is_equal` called AddRef under the mutex.
                let mut h: u32 = 0;
                let hr = com_call_slot(mk, 14, &[(&mut h as *mut u32) as u64]).unwrap() as HRESULT;
                assert_eq!(hr, S_OK);
                (*this).addref_reentries.fetch_add(1, Ordering::AcqRel);
            }
            new_refs
        }

        unsafe extern "win64" fn ru_release(this: *mut ReentrantUri) -> u32 {
            let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            if prev <= 1 {
                drop(Box::from_raw(this));
                0
            } else {
                prev - 1
            }
        }

        unsafe extern "win64" fn ru_get_display_uri(
            _this: *mut ReentrantUri,
            pbstr: *mut *mut u16,
        ) -> HRESULT {
            let w = strings::to_wide_z("https://reentrant.example/test");
            let b = SysAllocStringLen(w.as_ptr(), (w.len() - 1) as u32);
            std::ptr::write_unaligned(pbstr, b);
            S_OK
        }

        unsafe extern "win64" fn ru_is_equal(
            this: *mut ReentrantUri,
            other: *mut c_void,
            pf_equal: *mut BOOL,
        ) -> HRESULT {
            let mk = (*this).moniker.load(Ordering::Acquire) as *mut c_void;
            if !mk.is_null() {
                let mut h: u32 = 0;
                let hr = com_call_slot(mk, 14, &[(&mut h as *mut u32) as u64]).unwrap() as HRESULT;
                assert_eq!(hr, S_OK);
                (*this).isequal_reentries.fetch_add(1, Ordering::AcqRel);
            }
            std::ptr::write_unaligned(
                pf_equal,
                if other == this as *mut c_void { TRUE } else { FALSE },
            );
            S_OK
        }

        unsafe extern "win64" fn ru_not_impl() -> HRESULT {
            E_NOTIMPL
        }

        let vtbl = register_vtable_once(&REENTRANT_URI_VTBL, || {
            let mut t = [ru_not_impl as *const () as usize; 28];
            t[0] = ru_qi as *const () as usize;
            t[1] = ru_add_ref as *const () as usize;
            t[2] = ru_release as *const () as usize;
            t[9] = ru_get_display_uri as *const () as usize;
            t[27] = ru_is_equal as *const () as usize;
            t
        });

        unsafe {
            let uri_obj = Box::into_raw(Box::new(ReentrantUri {
                _vtbl: vtbl,
                refs: AtomicU32::new(1),
                moniker: AtomicUsize::new(0),
                addref_reentries: AtomicU32::new(0),
                isequal_reentries: AtomicU32::new(0),
            }));

            let mut mk: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateURLMonikerEx2(
                    std::ptr::null_mut(),
                    uri_obj as *mut c_void,
                    &mut mk,
                    URL_MK_UNIFORM,
                ),
                S_OK
            );
            assert!(!mk.is_null());

            // Arm reentrancy now that the moniker holds our custom IUri.
            (*uri_obj).moniker.store(mk as usize, Ordering::Release);

            // 1. IUriContainer::GetIUri must drop the moniker mutex before AddRef.
            let mut cont: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(mk, &IID_IUriContainer, &mut cont), S_OK);
            let mut got_uri: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cont, 3, &[(&mut got_uri as *mut *mut c_void) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(got_uri, uri_obj as *mut c_void);
            assert_eq!((*uri_obj).addref_reentries.load(Ordering::Acquire), 1);
            com_call_release(got_uri);
            com_call_release(cont);

            // 2. IMoniker::IsEqual must drop the moniker mutex before calling IUri::IsEqual.
            assert_eq!(com_call_slot(mk, 13, &[mk as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!((*uri_obj).addref_reentries.load(Ordering::Acquire), 2);
            assert_eq!((*uri_obj).isequal_reentries.load(Ordering::Acquire), 1);

            // Disarm before final teardown so Release does not touch the dying moniker.
            (*uri_obj).moniker.store(0, Ordering::Release);
            assert_eq!(com_call_release(mk), 0);
            assert_eq!((*uri_obj).refs.load(Ordering::Acquire), 1);
            assert_eq!(com_call_release(uri_obj as *mut c_void), 0);
        }
    }
}
