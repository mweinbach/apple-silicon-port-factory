//! `davclnt.dll`: guest-local WebDAV Network Provider (`NP*`) operations.
//!
//! ABI and constants cross-referenced against:
//! - MinGW-w64 `npapi.h` (`NPGetCaps`, `NPFormatNetworkName`,
//!   `NPGetResourceInformation`, `NPGetResourceParent`, `NPGetUniversalName`,
//!   `NPGetConnection`, `NPGetUser`, `NPCancelConnection`, `NPOpenEnum`,
//!   `NPEnumResource`, `NPCloseEnum`)
//! - MinGW-w64 `wnnc.h` (`WNNC_NET_DAV = 0x002E0000`)
//! - `third_party/wine-12/include/{npapi.h,winnetwk.h}` (LGPL-2.1-or-later)
//! - Microsoft Learn Network Provider API reference (`npapi.h`)
//!
//! Strictly guest-local: parses WebDAV URL/UNC path syntax (`http://`,
//! `https://`, `@SSL`, `@port`, `DavWWWRoot`) and queries or cancels existing
//! WebDAV-syntax guest WNet mappings in `crate::misc::mpr::uses`. Performs no
//! network communications and never starts or fakes a WebClient/MRxDAV service.
//! `NPAddConnection` and `NPAddConnection3` only bind additional local drives
//! to an existing guest session. WebClient cache/lock/COM exports remain unavailable.

use crate::kernel32::memory::read_terminated_text;
use crate::misc::mpr::uses::{self as redirector, Mapping};
use crate::misc::mpr::{
    current_posix_username as current_guest_username, finish_wnet,
    is_valid_drive_device as is_drive_device, NetResourceW, RemoteNameInfoW, UniversalNameInfoW,
    CONNECT_INTERACTIVE, REMOTE_NAME_INFO_LEVEL, RESOURCEDISPLAYTYPE_NETWORK,
    RESOURCEDISPLAYTYPE_SERVER, RESOURCEDISPLAYTYPE_SHARE, RESOURCETYPE_ANY, RESOURCETYPE_DISK,
    RESOURCETYPE_PRINT, RESOURCEUSAGE_CONNECTABLE, RESOURCEUSAGE_CONTAINER, RESOURCE_CONNECTED,
    RESOURCE_CONTEXT, RESOURCE_GLOBALNET, RESOURCE_RECENT, RESOURCE_REMEMBERED,
    UNIVERSAL_NAME_INFO_LEVEL, WNNC_ADMIN, WNNC_CONNECTION, WNNC_CON_ADDCONNECTION,
    WNNC_CON_ADDCONNECTION3, WNNC_CON_CANCELCONNECTION, WNNC_CON_GETCONNECTIONS, WNNC_DIALOG,
    WNNC_DLG_GETRESOURCEINFORMATION, WNNC_DLG_GETRESOURCEPARENT, WNNC_DRIVER_VERSION,
    WNNC_ENUMERATION, WNNC_ENUM_LOCAL, WNNC_NET_TYPE, WNNC_SPEC_VERSION, WNNC_SPEC_VERSION51,
    WNNC_START, WNNC_USER, WNNC_USR_GETUSER, WNNC_WAIT_FOR_START, WN_BAD_DEV_TYPE, WN_BAD_HANDLE,
    WN_BAD_LEVEL, WN_BAD_LOCALNAME, WN_BAD_NETNAME, WN_BAD_POINTER, WN_BAD_PROVIDER, WN_BAD_VALUE,
    WN_MORE_DATA, WN_NOT_CONNECTED, WN_NOT_SUPPORTED, WN_NO_MORE_ENTRIES, WN_SUCCESS,
};
use crate::misc::mswsock::storage::{readable, writable};
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::{BOOL, DWORD, HANDLE, HWND, LPVOID, LPWSTR};
use std::collections::BTreeMap;
use std::mem::size_of;
use std::sync::{LazyLock, Mutex};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const PROVIDER_NAME: &str = "Web Client Network";
const DAV_WWW_ROOT: &str = "DavWWWRoot";
const DAV_ENUM_HANDLE_BASE: usize = 0x4441_5601;

// MinGW-w64 wnnc.h / npapi.h / winnetwk.h constants
const WNNC_NET_DAV: DWORD = 0x002E_0000;
const WNNC_DLG_FORMATNETWORKNAME: DWORD = 0x0000_0080;
const WNFMT_MULTILINE: DWORD = 0x01;
const WNFMT_ABBREVIATED: DWORD = 0x02;
const WNFMT_INENUM: DWORD = 0x10;
const WNFMT_CONNECTION: DWORD = 0x20;
const WNFMT_VALID_MASK: DWORD =
    WNFMT_MULTILINE | WNFMT_ABBREVIATED | WNFMT_INENUM | WNFMT_CONNECTION;

// ---------------------------------------------------------------------------
// Guest-local WebDAV enumeration handle table
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct DavEnumItem {
    local_name: Option<String>,
    remote_name: String,
}

struct DavEnumHandle {
    items: Vec<DavEnumItem>,
    cursor: usize,
}

struct DavEnumState {
    handles: BTreeMap<usize, DavEnumHandle>,
    next_handle: usize,
}

impl Default for DavEnumState {
    fn default() -> Self {
        Self {
            handles: BTreeMap::new(),
            next_handle: DAV_ENUM_HANDLE_BASE,
        }
    }
}

static DAV_ENUMS: LazyLock<Mutex<DavEnumState>> =
    LazyLock::new(|| Mutex::new(DavEnumState::default()));

// ---------------------------------------------------------------------------
// Helpers: error reporting, checked UTF-16 I/O, host user lookup
// ---------------------------------------------------------------------------

fn is_dav_provider(name: &str) -> bool {
    name.eq_ignore_ascii_case(PROVIDER_NAME)
}

fn is_lpt_device(name: &str) -> bool {
    let port = name.strip_suffix(':').unwrap_or(name).as_bytes();
    port.len() == 4 && port[..3].eq_ignore_ascii_case(b"LPT") && matches!(port[3], b'1'..=b'9')
}

unsafe fn read_wide_checked(p: LPWSTR) -> Result<String, DWORD> {
    if p.is_null() {
        return Err(WN_BAD_POINTER);
    }
    read_terminated_text(p as usize, true, DEFAULT_MAX_STR_LEN).map_err(|_| WN_BAD_POINTER)
}

unsafe fn read_wide_opt_checked(p: LPWSTR) -> Result<Option<String>, DWORD> {
    if p.is_null() {
        return Ok(None);
    }
    read_terminated_text(p as usize, true, DEFAULT_MAX_STR_LEN)
        .map(Some)
        .map_err(|_| WN_BAD_POINTER)
}

unsafe fn write_wide_sized(s: &str, dst: LPWSTR, cap_chars: *mut DWORD) -> DWORD {
    if cap_chars.is_null() || writable(cap_chars, 1).is_err() {
        return WN_BAD_POINTER;
    }
    let cap = cap_chars.read_unaligned();
    if dst.is_null() && cap > 0 {
        return WN_BAD_POINTER;
    }
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let Ok(needed) = DWORD::try_from(units.len()) else {
        return WN_BAD_VALUE;
    };
    if dst.is_null() || cap < needed {
        cap_chars.write_unaligned(needed);
        return WN_MORE_DATA;
    }
    if writable(dst, units.len()).is_err() {
        return WN_BAD_POINTER;
    }
    for (i, &u) in units.iter().enumerate() {
        dst.add(i).write_unaligned(u);
    }
    WN_SUCCESS
}

// ---------------------------------------------------------------------------
// Offline WebDAV URL and UNC path parser / formatter
// ---------------------------------------------------------------------------

fn default_port(secure: bool) -> u16 {
    if secure {
        443
    } else {
        80
    }
}

fn parse_port(s: &str) -> Option<u16> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u16>().ok().filter(|&p| p > 0)
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && !matches!(host, "." | ".." | "?")
        && host.bytes().all(|b| {
            b > 0x20
                && !matches!(
                    b,
                    b'\\' | b'/' | b':' | b'@' | b'?' | b'#' | b'*' | b'"' | b'<' | b'>' | b'|'
                )
        })
}

#[derive(Clone, Debug)]
struct DavPath {
    host: String,
    secure: bool,
    port: Option<u16>,
    unc_server: String,
    share: Option<String>,
    suffix: String,
    is_explicit_dav: bool,
    from_url: bool,
}

impl DavPath {
    fn parse(raw: &str) -> Option<Self> {
        if raw.is_empty() {
            return None;
        }
        if raw
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
            || raw
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        {
            return Self::parse_url(raw);
        }
        Self::parse_unc(raw)
    }

    fn parse_url(url: &str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        let secure = if scheme.eq_ignore_ascii_case("https") {
            true
        } else if scheme.eq_ignore_ascii_case("http") {
            false
        } else {
            return None;
        };
        if rest.contains('\\') || rest.contains('?') || rest.contains('#') {
            return None;
        }
        let (authority, tail_opt) = match rest.split_once('/') {
            Some((a, t)) => (a, Some(t)),
            None => (rest, None),
        };
        let (host, raw_port) = match authority.split_once(':') {
            Some((h, p)) => {
                if p.contains(':') {
                    return None;
                }
                (h, Some(parse_port(p)?))
            }
            None => (authority, None),
        };
        if !valid_host(host) {
            return None;
        }
        let port = raw_port.filter(|&p| p != default_port(secure));
        let mut unc_server = host.to_owned();
        if secure {
            unc_server.push_str("@SSL");
        }
        if let Some(p) = port {
            unc_server.push('@');
            unc_server.push_str(&p.to_string());
        }
        let mut tail = tail_opt.unwrap_or("");
        while let Some(shorter) = tail.strip_suffix('/') {
            tail = shorter;
        }
        if tail.starts_with('/') || tail.contains("//") {
            return None;
        }
        if !tail.is_empty() && tail.split('/').any(|seg| matches!(seg, "" | "." | "..")) {
            return None;
        }
        Some(Self {
            host: host.to_owned(),
            secure,
            port,
            unc_server,
            share: Some(DAV_WWW_ROOT.to_owned()),
            suffix: tail.replace('/', "\\"),
            is_explicit_dav: true,
            from_url: true,
        })
    }

    fn parse_unc(path: &str) -> Option<Self> {
        let rest = if path
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"\\?\UNC\"))
        {
            &path[8..]
        } else {
            path.strip_prefix(r"\\")?
        };
        if rest.is_empty() || rest.contains(':') || rest.contains('/') || rest.contains(r"\\") {
            return None;
        }
        let (server_token, tail_opt) = match rest.split_once('\\') {
            Some((s, t)) => (s, Some(t)),
            None => (rest, None),
        };
        let mut tags = server_token.split('@');
        let host = tags.next()?;
        if !valid_host(host) {
            return None;
        }
        let first = tags.next();
        let secure = first.is_some_and(|t| t.eq_ignore_ascii_case("SSL"));
        let port_tag = if secure { tags.next() } else { first };
        if tags.next().is_some() {
            return None;
        }
        let explicit_port = match port_tag {
            Some(raw) => Some(parse_port(raw)?),
            None => None,
        };
        let has_tag = secure || explicit_port.is_some();
        let port = explicit_port.filter(|&p| p != default_port(secure));

        let mut tail = tail_opt.unwrap_or("");
        if let Some(shorter) = tail.strip_suffix('\\') {
            tail = shorter;
        }
        let (share, suffix) = if tail.is_empty() {
            (None, String::new())
        } else {
            let (s, rem) = match tail.split_once('\\') {
                Some((s, r)) => (s, r),
                None => (tail, ""),
            };
            if matches!(s, "" | "." | "..") {
                return None;
            }
            if !rem.is_empty() && rem.split('\\').any(|seg| matches!(seg, "" | "." | "..")) {
                return None;
            }
            (Some(s.to_owned()), rem.to_owned())
        };
        let is_explicit_dav = has_tag
            || share
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(DAV_WWW_ROOT));

        Some(Self {
            host: host.to_owned(),
            secure,
            port,
            unc_server: server_token.to_owned(),
            share,
            suffix,
            is_explicit_dav,
            from_url: false,
        })
    }

    fn host_display(&self) -> String {
        match self.port {
            Some(p) => format!("{}:{p}", self.host),
            None => self.host.clone(),
        }
    }

    fn canonical_unc_server(&self) -> String {
        let mut s = self.host.clone();
        if self.secure {
            s.push_str("@SSL");
        }
        if let Some(p) = self.port {
            s.push('@');
            s.push_str(&p.to_string());
        }
        s
    }

    fn server_unc(&self) -> String {
        format!(r"\\{}", self.unc_server)
    }

    fn share_unc(&self) -> Option<String> {
        Some(format!(r"\\{}\{}", self.unc_server, self.share.as_deref()?))
    }

    fn full_unc(&self) -> String {
        match self.share.as_deref() {
            Some(share) if !self.suffix.is_empty() => {
                format!(r"\\{}\{}\{}", self.unc_server, share, self.suffix)
            }
            Some(share) => format!(r"\\{}\{}", self.unc_server, share),
            None => self.server_unc(),
        }
    }

    fn canonical_unc_key(&self) -> String {
        let server = self.canonical_unc_server();
        let full = match self.share.as_deref() {
            Some(share) if !self.suffix.is_empty() => {
                format!(r"\\{server}\{share}\{}", self.suffix)
            }
            Some(share) => format!(r"\\{server}\{share}"),
            None => format!(r"\\{server}"),
        };
        full.to_ascii_lowercase()
    }

    fn canonical_url(&self) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        let base = format!("{scheme}://{}", self.host_display());
        if self.suffix.is_empty() {
            base
        } else {
            format!("{base}/{}", self.suffix.replace('\\', "/"))
        }
    }
}

fn abbreviate_ellipsis(text: &str, max_chars: usize) -> String {
    if max_chars < 4 || text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

fn format_dav_name(path: &DavPath, flags: DWORD, ave_char_per_line: DWORD) -> String {
    let multiline = (flags & WNFMT_MULTILINE) != 0;
    let abbreviated = (flags & WNFMT_ABBREVIATED) != 0;
    let limit = ave_char_per_line as usize;

    if abbreviated {
        let host = path.host_display();
        let target = match path.share.as_deref() {
            Some(share) if share.eq_ignore_ascii_case(DAV_WWW_ROOT) && !path.suffix.is_empty() => {
                if path.from_url {
                    Some(path.suffix.replace('\\', "/"))
                } else {
                    Some(path.suffix.clone())
                }
            }
            Some(share) if !path.suffix.is_empty() => Some(format!(r"{share}\{}", path.suffix)),
            Some(share) => Some(share.to_owned()),
            None => None,
        };
        if let Some(target) = target {
            let single = format!("{target} on '{host}'");
            if limit > 0 && single.chars().count() > limit {
                if multiline {
                    return format!("{target}\non '{host}'");
                }
                if limit >= 4 {
                    return abbreviate_ellipsis(&single, limit);
                }
            }
            return single;
        }
        if limit >= 4 && host.chars().count() > limit {
            return abbreviate_ellipsis(&host, limit);
        }
        return host;
    }

    if path.from_url {
        let full = path.canonical_url();
        if multiline && limit > 0 && full.chars().count() > limit && !path.suffix.is_empty() {
            let scheme = if path.secure { "https" } else { "http" };
            return format!(
                "{scheme}://{}\n/{}",
                path.host_display(),
                path.suffix.replace('\\', "/")
            );
        }
        return full;
    }

    let full = path.full_unc();
    if multiline && limit > 0 && full.chars().count() > limit {
        if let Some(share) = path.share.as_deref() {
            return if path.suffix.is_empty() {
                format!("\\\\{}\n\\{share}", path.unc_server)
            } else {
                format!("\\\\{}\n\\{share}\\{}", path.unc_server, path.suffix)
            };
        }
    }
    full
}

// ---------------------------------------------------------------------------
// Guest-local WebDAV connection view over `crate::misc::mpr::uses`
// ---------------------------------------------------------------------------

fn is_webdav_mapping(m: &Mapping) -> bool {
    m.assignment == 0
        && DavPath::parse(&m.remote).is_some_and(|p| p.is_explicit_dav && p.share.is_some())
}

fn webdav_mappings() -> Vec<Mapping> {
    redirector::mappings(None)
        .into_iter()
        .filter(is_webdav_mapping)
        .collect()
}

fn find_webdav_drive_mapping(drive: &str) -> Option<Mapping> {
    redirector::mappings(Some(drive))
        .into_iter()
        .find(|m| is_webdav_mapping(m) && m.local.eq_ignore_ascii_case(drive))
}

fn find_webdav_mapping(name: &str) -> Option<Mapping> {
    if is_drive_device(name) {
        return find_webdav_drive_mapping(name);
    }
    let query_key = DavPath::parse(name).map(|p| p.canonical_unc_key());
    webdav_mappings().into_iter().find(|m| {
        m.remote.eq_ignore_ascii_case(name)
            || query_key.as_ref().is_some_and(|qk| {
                DavPath::parse(&m.remote)
                    .map(|p| p.canonical_unc_key())
                    .as_ref()
                    == Some(qk)
            })
    })
}

fn find_active_prefix_connection(path: &DavPath) -> Option<(String, String)> {
    let target_server = path.canonical_unc_server();
    let target_share = path.share.as_deref()?;
    let target_segs: Vec<&str> = if path.suffix.is_empty() {
        Vec::new()
    } else {
        path.suffix.split('\\').collect()
    };
    let mut best: Option<(usize, String, String)> = None;
    for m in webdav_mappings() {
        let Some(mp) = DavPath::parse(&m.remote) else {
            continue;
        };
        let Some(mp_share) = mp.share.as_deref() else {
            continue;
        };
        if !mp
            .canonical_unc_server()
            .eq_ignore_ascii_case(&target_server)
            || !mp_share.eq_ignore_ascii_case(target_share)
        {
            continue;
        }
        let mp_segs: Vec<&str> = if mp.suffix.is_empty() {
            Vec::new()
        } else {
            mp.suffix.split('\\').collect()
        };
        if target_segs.len() < mp_segs.len()
            || !mp_segs
                .iter()
                .zip(target_segs.iter())
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            continue;
        }
        let score = 1 + mp_segs.len();
        let rem = if target_segs.len() == mp_segs.len() {
            String::new()
        } else {
            format!(r"\{}", target_segs[mp_segs.len()..].join(r"\"))
        };
        if best.as_ref().is_none_or(|(b, _, _)| score > *b) {
            best = Some((score, m.remote.trim_end_matches('\\').to_owned(), rem));
        }
    }
    best.map(|(_, conn, rem)| (conn, rem))
}

fn mapping_user(m: &Mapping) -> String {
    if !m.domain.is_empty() && !m.user.is_empty() {
        format!("{}\\{}", m.domain, m.user)
    } else if !m.user.is_empty() {
        m.user.clone()
    } else {
        current_guest_username()
    }
}

// ---------------------------------------------------------------------------
// Exported Network Provider (`NP*`) functions for `davclnt.dll`
// ---------------------------------------------------------------------------

pub extern "win64" fn NPGetCaps(n_index: DWORD) -> DWORD {
    match n_index {
        WNNC_SPEC_VERSION => WNNC_SPEC_VERSION51,
        WNNC_NET_TYPE => WNNC_NET_DAV,
        WNNC_DRIVER_VERSION => 0x0001_0000,
        WNNC_USER => WNNC_USR_GETUSER,
        WNNC_CONNECTION => {
            WNNC_CON_ADDCONNECTION
                | WNNC_CON_ADDCONNECTION3
                | WNNC_CON_CANCELCONNECTION
                | WNNC_CON_GETCONNECTIONS
        }
        WNNC_DIALOG => {
            WNNC_DLG_FORMATNETWORKNAME
                | WNNC_DLG_GETRESOURCEPARENT
                | WNNC_DLG_GETRESOURCEINFORMATION
        }
        WNNC_ADMIN => 0,
        WNNC_ENUMERATION => WNNC_ENUM_LOCAL,
        WNNC_START => WNNC_WAIT_FOR_START,
        _ => 0,
    }
}

pub unsafe extern "win64" fn NPFormatNetworkName(
    lp_remote_name: LPWSTR,
    lp_formatted_name: LPWSTR,
    lpn_length: *mut DWORD,
    dw_flags: DWORD,
    dw_ave_char_per_line: DWORD,
) -> DWORD {
    if (dw_flags & !WNFMT_VALID_MASK) != 0 {
        return finish_wnet(WN_BAD_VALUE);
    }
    if lp_remote_name.is_null() || lpn_length.is_null() || writable(lpn_length, 1).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let Ok(remote) = read_wide_checked(lp_remote_name) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let Some(parsed) = DavPath::parse(&remote) else {
        return finish_wnet(WN_BAD_NETNAME);
    };
    if !parsed.is_explicit_dav && find_webdav_mapping(&remote).is_none() {
        return finish_wnet(WN_BAD_NETNAME);
    }
    let formatted = format_dav_name(&parsed, dw_flags, dw_ave_char_per_line);
    finish_wnet(write_wide_sized(&formatted, lp_formatted_name, lpn_length))
}

pub unsafe extern "win64" fn NPGetResourceInformation(
    lp_net_resource: *mut NetResourceW,
    lp_buffer: LPVOID,
    lpcb_buffer: *mut DWORD,
    lplp_system: *mut LPWSTR,
) -> DWORD {
    if lp_net_resource.is_null()
        || lpcb_buffer.is_null()
        || readable(lp_net_resource.cast_const(), 1).is_err()
        || writable(lpcb_buffer, 1).is_err()
    {
        return finish_wnet(WN_BAD_POINTER);
    }
    if !lplp_system.is_null() && writable(lplp_system, 1).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = lpcb_buffer.read_unaligned() as usize;
    if lp_buffer.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }

    let nr = lp_net_resource.read_unaligned();
    let provider = match read_wide_opt_checked(nr.lp_provider) {
        Ok(p) => p,
        Err(code) => return finish_wnet(code),
    };
    let explicit_provider = match provider.as_deref() {
        Some(p) if !p.is_empty() => {
            if !is_dav_provider(p) {
                return finish_wnet(WN_BAD_PROVIDER);
            }
            true
        }
        _ => false,
    };
    if !matches!(nr.dw_type, RESOURCETYPE_ANY | RESOURCETYPE_DISK) {
        return finish_wnet(WN_BAD_DEV_TYPE);
    }
    let remote = match read_wide_opt_checked(nr.lp_remote_name) {
        Ok(Some(r)) => r,
        Ok(None) => return finish_wnet(WN_BAD_NETNAME),
        Err(code) => return finish_wnet(code),
    };
    let Some(parsed) = DavPath::parse(&remote) else {
        return finish_wnet(WN_BAD_NETNAME);
    };
    let active_match = find_active_prefix_connection(&parsed);
    if !parsed.is_explicit_dav && !explicit_provider && active_match.is_none() {
        return finish_wnet(WN_BAD_NETNAME);
    }

    let (res_remote, system, res_type, display_type, usage) =
        if let Some((conn, rem)) = active_match {
            (
                conn,
                rem,
                RESOURCETYPE_DISK,
                RESOURCEDISPLAYTYPE_SHARE,
                RESOURCEUSAGE_CONNECTABLE,
            )
        } else if let Some(share_root) = parsed.share_unc() {
            let sys = if parsed.suffix.is_empty() {
                String::new()
            } else {
                format!(r"\{}", parsed.suffix)
            };
            (
                share_root,
                sys,
                RESOURCETYPE_DISK,
                RESOURCEDISPLAYTYPE_SHARE,
                RESOURCEUSAGE_CONNECTABLE,
            )
        } else {
            if nr.dw_type == RESOURCETYPE_DISK {
                return finish_wnet(WN_BAD_DEV_TYPE);
            }
            (
                parsed.server_unc(),
                String::new(),
                RESOURCETYPE_ANY,
                RESOURCEDISPLAYTYPE_SERVER,
                RESOURCEUSAGE_CONTAINER,
            )
        };

    let remote_u16: Vec<u16> = res_remote
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let prov_u16: Vec<u16> = PROVIDER_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let sys_u16: Vec<u16> = if system.is_empty() {
        Vec::new()
    } else {
        system.encode_utf16().chain(std::iter::once(0)).collect()
    };
    let needed = size_of::<NetResourceW>()
        + (remote_u16.len() + prov_u16.len() + sys_u16.len()) * size_of::<u16>();
    let Ok(needed_dw) = DWORD::try_from(needed) else {
        return finish_wnet(WN_BAD_VALUE);
    };
    if lp_buffer.is_null() || cap < needed {
        lpcb_buffer.write_unaligned(needed_dw);
        return finish_wnet(WN_MORE_DATA);
    }
    let base = lp_buffer as *mut u8;
    if writable(base, needed).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }

    let mut off = size_of::<NetResourceW>();
    let p_remote = base.add(off) as LPWSTR;
    for (i, &u) in remote_u16.iter().enumerate() {
        p_remote.add(i).write_unaligned(u);
    }
    off += remote_u16.len() * size_of::<u16>();

    let p_prov = base.add(off) as LPWSTR;
    for (i, &u) in prov_u16.iter().enumerate() {
        p_prov.add(i).write_unaligned(u);
    }
    off += prov_u16.len() * size_of::<u16>();

    if !lplp_system.is_null() {
        if sys_u16.is_empty() {
            lplp_system.write_unaligned(std::ptr::null_mut());
        } else {
            let p_sys = base.add(off) as LPWSTR;
            for (i, &u) in sys_u16.iter().enumerate() {
                p_sys.add(i).write_unaligned(u);
            }
            lplp_system.write_unaligned(p_sys);
        }
    }

    (lp_buffer as *mut NetResourceW).write_unaligned(NetResourceW {
        dw_scope: 0,
        dw_type: res_type,
        dw_display_type: display_type,
        dw_usage: usage,
        lp_local_name: std::ptr::null_mut(),
        lp_remote_name: p_remote,
        lp_comment: std::ptr::null_mut(),
        lp_provider: p_prov,
    });
    WN_SUCCESS
}

pub unsafe extern "win64" fn NPGetResourceParent(
    lp_net_resource: *mut NetResourceW,
    lp_buffer: LPVOID,
    lpcb_buffer: *mut DWORD,
) -> DWORD {
    if lp_net_resource.is_null()
        || lpcb_buffer.is_null()
        || readable(lp_net_resource.cast_const(), 1).is_err()
        || writable(lpcb_buffer, 1).is_err()
    {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = lpcb_buffer.read_unaligned() as usize;
    if lp_buffer.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }

    let nr = lp_net_resource.read_unaligned();
    let provider = match read_wide_opt_checked(nr.lp_provider) {
        Ok(p) => p,
        Err(code) => return finish_wnet(code),
    };
    if !provider.as_deref().is_some_and(is_dav_provider) {
        return finish_wnet(WN_BAD_PROVIDER);
    }
    if !matches!(nr.dw_type, RESOURCETYPE_ANY | RESOURCETYPE_DISK) {
        return finish_wnet(WN_BAD_DEV_TYPE);
    }
    let remote = match read_wide_opt_checked(nr.lp_remote_name) {
        Ok(Some(r)) => r,
        Ok(None) => return finish_wnet(WN_BAD_NETNAME),
        Err(code) => return finish_wnet(code),
    };
    let Some(parsed) = DavPath::parse(&remote) else {
        return finish_wnet(WN_BAD_NETNAME);
    };

    let (parent_remote, display_type) = if parsed.share.is_some() {
        (Some(parsed.server_unc()), RESOURCEDISPLAYTYPE_SERVER)
    } else {
        if nr.dw_type == RESOURCETYPE_DISK {
            return finish_wnet(WN_BAD_DEV_TYPE);
        }
        (None, RESOURCEDISPLAYTYPE_NETWORK)
    };

    let remote_u16: Vec<u16> = parent_remote
        .as_deref()
        .map(|s| s.encode_utf16().chain(std::iter::once(0)).collect())
        .unwrap_or_default();
    let prov_u16: Vec<u16> = PROVIDER_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let needed = size_of::<NetResourceW>() + (remote_u16.len() + prov_u16.len()) * size_of::<u16>();
    let Ok(needed_dw) = DWORD::try_from(needed) else {
        return finish_wnet(WN_BAD_VALUE);
    };
    if lp_buffer.is_null() || cap < needed {
        lpcb_buffer.write_unaligned(needed_dw);
        return finish_wnet(WN_MORE_DATA);
    }
    let base = lp_buffer as *mut u8;
    if writable(base, needed).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }

    let mut off = size_of::<NetResourceW>();
    let p_remote = if remote_u16.is_empty() {
        std::ptr::null_mut()
    } else {
        let p = base.add(off) as LPWSTR;
        for (i, &u) in remote_u16.iter().enumerate() {
            p.add(i).write_unaligned(u);
        }
        off += remote_u16.len() * size_of::<u16>();
        p
    };

    let p_prov = base.add(off) as LPWSTR;
    for (i, &u) in prov_u16.iter().enumerate() {
        p_prov.add(i).write_unaligned(u);
    }

    (lp_buffer as *mut NetResourceW).write_unaligned(NetResourceW {
        dw_scope: 0,
        dw_type: RESOURCETYPE_ANY,
        dw_display_type: display_type,
        dw_usage: RESOURCEUSAGE_CONTAINER,
        lp_local_name: std::ptr::null_mut(),
        lp_remote_name: p_remote,
        lp_comment: std::ptr::null_mut(),
        lp_provider: p_prov,
    });
    WN_SUCCESS
}

pub unsafe extern "win64" fn NPGetUniversalName(
    lp_local_path: LPWSTR,
    dw_info_level: DWORD,
    lp_buffer: LPVOID,
    lpn_buffer_size: *mut DWORD,
) -> DWORD {
    if lp_local_path.is_null() || lpn_buffer_size.is_null() || writable(lpn_buffer_size, 1).is_err()
    {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = lpn_buffer_size.read_unaligned() as usize;
    if lp_buffer.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    if dw_info_level != UNIVERSAL_NAME_INFO_LEVEL && dw_info_level != REMOTE_NAME_INFO_LEVEL {
        return finish_wnet(WN_BAD_LEVEL);
    }
    let Ok(local_path) = read_wide_checked(lp_local_path) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let bytes = local_path.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return finish_wnet(WN_BAD_LOCALNAME);
    }
    let drive = &local_path[..2];
    let Some(mapping) = find_webdav_drive_mapping(drive) else {
        return finish_wnet(WN_NOT_CONNECTED);
    };

    let conn = mapping.remote.trim_end_matches('\\').to_owned();
    let tail = &local_path[2..];
    let rem = if tail.is_empty() || tail.starts_with('\\') {
        tail.to_owned()
    } else {
        format!(r"\{tail}")
    };
    let univ = format!("{conn}{rem}");

    let univ_u16: Vec<u16> = univ.encode_utf16().chain(std::iter::once(0)).collect();
    let conn_u16: Vec<u16> = conn.encode_utf16().chain(std::iter::once(0)).collect();
    let rem_u16: Vec<u16> = rem.encode_utf16().chain(std::iter::once(0)).collect();

    match dw_info_level {
        UNIVERSAL_NAME_INFO_LEVEL => {
            let needed = size_of::<UniversalNameInfoW>() + univ_u16.len() * size_of::<u16>();
            let Ok(needed_dw) = DWORD::try_from(needed) else {
                return finish_wnet(WN_BAD_VALUE);
            };
            if lp_buffer.is_null() || cap < needed {
                lpn_buffer_size.write_unaligned(needed_dw);
                return finish_wnet(WN_MORE_DATA);
            }
            let base = lp_buffer as *mut u8;
            if writable(base, needed).is_err() {
                return finish_wnet(WN_BAD_POINTER);
            }
            let p_univ = base.add(size_of::<UniversalNameInfoW>()) as LPWSTR;
            for (i, &u) in univ_u16.iter().enumerate() {
                p_univ.add(i).write_unaligned(u);
            }
            (lp_buffer as *mut UniversalNameInfoW).write_unaligned(UniversalNameInfoW {
                lp_universal_name: p_univ,
            });
            WN_SUCCESS
        }
        REMOTE_NAME_INFO_LEVEL => {
            let needed = size_of::<RemoteNameInfoW>()
                + (univ_u16.len() + conn_u16.len() + rem_u16.len()) * size_of::<u16>();
            let Ok(needed_dw) = DWORD::try_from(needed) else {
                return finish_wnet(WN_BAD_VALUE);
            };
            if lp_buffer.is_null() || cap < needed {
                lpn_buffer_size.write_unaligned(needed_dw);
                return finish_wnet(WN_MORE_DATA);
            }
            let base = lp_buffer as *mut u8;
            if writable(base, needed).is_err() {
                return finish_wnet(WN_BAD_POINTER);
            }
            let mut off = size_of::<RemoteNameInfoW>();
            let p_univ = base.add(off) as LPWSTR;
            for (i, &u) in univ_u16.iter().enumerate() {
                p_univ.add(i).write_unaligned(u);
            }
            off += univ_u16.len() * size_of::<u16>();

            let p_conn = base.add(off) as LPWSTR;
            for (i, &u) in conn_u16.iter().enumerate() {
                p_conn.add(i).write_unaligned(u);
            }
            off += conn_u16.len() * size_of::<u16>();

            let p_rem = base.add(off) as LPWSTR;
            for (i, &u) in rem_u16.iter().enumerate() {
                p_rem.add(i).write_unaligned(u);
            }

            (lp_buffer as *mut RemoteNameInfoW).write_unaligned(RemoteNameInfoW {
                lp_universal_name: p_univ,
                lp_connection_name: p_conn,
                lp_remaining_path: p_rem,
            });
            WN_SUCCESS
        }
        _ => finish_wnet(WN_BAD_LEVEL),
    }
}

pub unsafe extern "win64" fn NPGetConnection(
    lp_local_name: LPWSTR,
    lp_remote_name: LPWSTR,
    lpn_buffer_len: *mut DWORD,
) -> DWORD {
    if lp_local_name.is_null() || lpn_buffer_len.is_null() || writable(lpn_buffer_len, 1).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = lpn_buffer_len.read_unaligned();
    if lp_remote_name.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    let Ok(local) = read_wide_checked(lp_local_name) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    if is_drive_device(&local) {
        let Some(mapping) = find_webdav_drive_mapping(&local) else {
            return finish_wnet(WN_NOT_CONNECTED);
        };
        return finish_wnet(write_wide_sized(
            &mapping.remote,
            lp_remote_name,
            lpn_buffer_len,
        ));
    }
    if is_lpt_device(&local) {
        return finish_wnet(WN_NOT_CONNECTED);
    }
    finish_wnet(WN_BAD_LOCALNAME)
}

pub unsafe extern "win64" fn NPGetUser(
    lp_name: LPWSTR,
    lp_user_name: LPWSTR,
    lpn_buffer_len: *mut DWORD,
) -> DWORD {
    if lpn_buffer_len.is_null() || writable(lpn_buffer_len, 1).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = lpn_buffer_len.read_unaligned();
    if lp_user_name.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    let name = match read_wide_opt_checked(lp_name) {
        Ok(n) => n,
        Err(code) => return finish_wnet(code),
    };
    let user = match name.as_deref() {
        Some(n) if !n.is_empty() => match find_webdav_mapping(n) {
            Some(m) => mapping_user(&m),
            None => return finish_wnet(WN_NOT_CONNECTED),
        },
        _ => current_guest_username(),
    };
    finish_wnet(write_wide_sized(&user, lp_user_name, lpn_buffer_len))
}

// npapi.h: only the remote name, device and type fields are inputs.
pub unsafe extern "win64" fn NPAddConnection(
    resource: *const NetResourceW,
    password: LPWSTR,
    user: LPWSTR,
) -> DWORD {
    NPAddConnection3(std::ptr::null_mut(), resource, password, user, 0)
}

pub unsafe extern "win64" fn NPAddConnection3(
    _owner: HWND,
    resource: *const NetResourceW,
    password: LPWSTR,
    user: LPWSTR,
    flags: DWORD,
) -> DWORD {
    const CONNECT_PROMPT: DWORD = 0x10;
    const CONNECT_DEFERRED: DWORD = 0x400;
    if resource.is_null() || readable(resource, 1).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    if !password.is_null() || flags & (CONNECT_INTERACTIVE | CONNECT_PROMPT | CONNECT_DEFERRED) != 0
    {
        return finish_wnet(WN_NOT_SUPPORTED);
    }
    let nr = resource.read_unaligned();
    if !matches!(nr.dw_type, RESOURCETYPE_DISK | RESOURCETYPE_ANY) {
        return finish_wnet(WN_BAD_DEV_TYPE);
    }
    let (Ok(remote), Ok(local), Ok(user)) = (
        read_wide_checked(nr.lp_remote_name),
        read_wide_opt_checked(nr.lp_local_name),
        read_wide_opt_checked(user),
    ) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let Some(drive) = local.filter(|s| !s.is_empty()) else {
        return finish_wnet(WN_NOT_SUPPORTED);
    };
    if !is_drive_device(&drive) {
        return finish_wnet(WN_BAD_LOCALNAME);
    }
    if !DavPath::parse(&remote).is_some_and(|p| p.is_explicit_dav && p.share.is_some()) {
        return finish_wnet(WN_BAD_NETNAME);
    }
    let Some(source) = find_webdav_mapping(&remote) else {
        return finish_wnet(WN_BAD_NETNAME);
    };
    finish_wnet(redirector::alias_disk(
        &drive,
        &source.remote,
        user.as_deref(),
        PROVIDER_NAME,
    ))
}

// davclnt.h: a bare server selects every endpoint on that host. A URL or
// UNC with a path selects only that resource. Guest connections have no
// remote file handles that would require a forced disconnect.
pub unsafe extern "win64" fn DavCancelConnectionsToServer(name: LPWSTR, _force: BOOL) -> DWORD {
    let Ok(name) = read_wide_checked(name) else {
        return WN_BAD_VALUE;
    };
    if name.is_empty() {
        return WN_BAD_VALUE;
    }
    let bare = valid_host(&name);
    let target = if bare {
        DavPath::parse_unc(&format!(r"\\{name}"))
    } else {
        DavPath::parse(&name)
    };
    let Some(target) = target else {
        return WN_BAD_NETNAME;
    };
    let key = target.canonical_unc_key();
    redirector::remove_disks_matching(|remote| {
        let Some(path) = DavPath::parse(remote) else {
            return false;
        };
        if !path.is_explicit_dav
            || path.share.is_none()
            || !target.host.eq_ignore_ascii_case(&path.host)
        {
            return false;
        }
        if bare || (target.share.is_none() && !target.is_explicit_dav) {
            return true;
        }
        if target.share.is_none() || (target.from_url && target.suffix.is_empty()) {
            return path.secure == target.secure && path.port == target.port;
        }
        path.canonical_unc_key() == key
    })
}

pub unsafe extern "win64" fn NPCancelConnection(lp_name: LPWSTR, f_force: BOOL) -> DWORD {
    let Ok(name) = read_wide_checked(lp_name) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    if name.is_empty() {
        return finish_wnet(WN_NOT_CONNECTED);
    }
    let Some(mapping) = find_webdav_mapping(&name) else {
        return finish_wnet(WN_NOT_CONNECTED);
    };
    let key = if !mapping.local.is_empty() {
        mapping.local.as_str()
    } else {
        mapping.remote.as_str()
    };
    let force = if f_force != 0 { 2 } else { 1 };
    let result = redirector::remove_if_remote(key, force, Some(&mapping.remote));
    finish_wnet(if result == WN_SUCCESS {
        result
    } else {
        WN_NOT_CONNECTED
    })
}

pub unsafe extern "win64" fn NPOpenEnum(
    dw_scope: DWORD,
    dw_type: DWORD,
    dw_usage: DWORD,
    lp_net_resource: *mut NetResourceW,
    lph_enum: *mut HANDLE,
) -> DWORD {
    if lph_enum.is_null() || writable(lph_enum, 1).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    lph_enum.write_unaligned(std::ptr::null_mut());
    if !matches!(
        dw_type,
        RESOURCETYPE_ANY | RESOURCETYPE_DISK | RESOURCETYPE_PRINT
    ) {
        return finish_wnet(WN_BAD_VALUE);
    }
    if !lp_net_resource.is_null() {
        if readable(lp_net_resource.cast_const(), 1).is_err() {
            return finish_wnet(WN_BAD_POINTER);
        }
        let nr = lp_net_resource.read_unaligned();
        match read_wide_opt_checked(nr.lp_provider) {
            Ok(Some(p)) if !p.is_empty() && !is_dav_provider(&p) => {
                return finish_wnet(WN_BAD_PROVIDER);
            }
            Ok(_) => {}
            Err(code) => return finish_wnet(code),
        }
    }

    match dw_scope {
        RESOURCE_CONNECTED => {
            let include_disk = dw_type == RESOURCETYPE_ANY || dw_type == RESOURCETYPE_DISK;
            let include_usage = dw_usage == 0 || (dw_usage & RESOURCEUSAGE_CONNECTABLE) != 0;
            let items = if include_disk && include_usage {
                webdav_mappings()
                    .into_iter()
                    .map(|m| DavEnumItem {
                        local_name: (!m.local.is_empty()).then_some(m.local),
                        remote_name: m.remote,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let mut state = DAV_ENUMS.lock().unwrap();
            let handle_val = state.next_handle;
            state.next_handle = state.next_handle.wrapping_add(1).max(DAV_ENUM_HANDLE_BASE);
            state
                .handles
                .insert(handle_val, DavEnumHandle { items, cursor: 0 });
            lph_enum.write_unaligned(handle_val as HANDLE);
            WN_SUCCESS
        }
        RESOURCE_GLOBALNET | RESOURCE_REMEMBERED | RESOURCE_RECENT | RESOURCE_CONTEXT => {
            finish_wnet(WN_NOT_SUPPORTED)
        }
        _ => finish_wnet(WN_BAD_VALUE),
    }
}

pub unsafe extern "win64" fn NPEnumResource(
    h_enum: HANDLE,
    lpc_count: *mut DWORD,
    lp_buffer: LPVOID,
    lp_buffer_size: *mut DWORD,
) -> DWORD {
    if h_enum.is_null() {
        return finish_wnet(WN_BAD_HANDLE);
    }
    if lpc_count.is_null()
        || lp_buffer.is_null()
        || lp_buffer_size.is_null()
        || writable(lpc_count, 1).is_err()
        || writable(lp_buffer_size, 1).is_err()
    {
        return finish_wnet(WN_BAD_POINTER);
    }
    let requested = lpc_count.read_unaligned();
    if requested == 0 {
        return finish_wnet(WN_BAD_VALUE);
    }
    let cap = lp_buffer_size.read_unaligned() as usize;

    let mut state = DAV_ENUMS.lock().unwrap();
    let Some(en) = state.handles.get_mut(&(h_enum as usize)) else {
        return finish_wnet(WN_BAD_HANDLE);
    };
    if en.cursor >= en.items.len() {
        lpc_count.write_unaligned(0);
        return finish_wnet(WN_NO_MORE_ENTRIES);
    }

    let remaining = &en.items[en.cursor..];
    let limit = if requested == u32::MAX {
        remaining.len()
    } else {
        (requested as usize).min(remaining.len())
    };
    let prov_bytes = (PROVIDER_NAME.encode_utf16().count() + 1) * size_of::<u16>();
    let item_bytes = |item: &DavEnumItem| -> usize {
        let local_bytes = item
            .local_name
            .as_ref()
            .map(|s| (s.encode_utf16().count() + 1) * size_of::<u16>())
            .unwrap_or(0);
        let remote_bytes = (item.remote_name.encode_utf16().count() + 1) * size_of::<u16>();
        size_of::<NetResourceW>() + local_bytes + remote_bytes + prov_bytes
    };

    let first_needed = item_bytes(&remaining[0]);
    if cap < first_needed {
        lpc_count.write_unaligned(0);
        lp_buffer_size.write_unaligned(first_needed as DWORD);
        return finish_wnet(WN_MORE_DATA);
    }

    let mut count = 0usize;
    let mut total = 0usize;
    for item in remaining.iter().take(limit) {
        let add = item_bytes(item);
        if total + add > cap {
            break;
        }
        total += add;
        count += 1;
    }

    let base = lp_buffer as *mut u8;
    if writable(base, total).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }

    let mut str_off = count * size_of::<NetResourceW>();
    for (idx, item) in remaining.iter().take(count).enumerate() {
        let mut write_w = |text: &str| -> LPWSTR {
            let p = base.add(str_off) as LPWSTR;
            let mut n = 0usize;
            for u in text.encode_utf16().chain(std::iter::once(0)) {
                p.add(n).write_unaligned(u);
                n += 1;
            }
            str_off += n * size_of::<u16>();
            p
        };
        let p_local = match item.local_name.as_deref() {
            Some(s) => write_w(s),
            None => std::ptr::null_mut(),
        };
        let p_remote = write_w(&item.remote_name);
        let p_prov = write_w(PROVIDER_NAME);
        (base.add(idx * size_of::<NetResourceW>()) as *mut NetResourceW).write_unaligned(
            NetResourceW {
                dw_scope: RESOURCE_CONNECTED,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: RESOURCEDISPLAYTYPE_SHARE,
                dw_usage: RESOURCEUSAGE_CONNECTABLE,
                lp_local_name: p_local,
                lp_remote_name: p_remote,
                lp_comment: std::ptr::null_mut(),
                lp_provider: p_prov,
            },
        );
    }

    en.cursor += count;
    lpc_count.write_unaligned(count as DWORD);
    WN_SUCCESS
}

pub unsafe extern "win64" fn NPCloseEnum(h_enum: HANDLE) -> DWORD {
    if h_enum.is_null() {
        return finish_wnet(WN_BAD_HANDLE);
    }
    if DAV_ENUMS
        .lock()
        .unwrap()
        .handles
        .remove(&(h_enum as usize))
        .is_some()
    {
        WN_SUCCESS
    } else {
        finish_wnet(WN_BAD_HANDLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::mpr::{WNetAddConnection2W, WNetCancelConnection2W};
    use crate::strings::read_wide_z;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct CleanupDrive(Vec<u16>);
    impl Drop for CleanupDrive {
        fn drop(&mut self) {
            unsafe {
                let _ = WNetCancelConnection2W(self.0.as_ptr(), 0, 1);
            }
        }
    }

    #[test]
    fn caps_report_webdav_type_and_only_implemented_operations() {
        assert_eq!(NPGetCaps(WNNC_SPEC_VERSION), WNNC_SPEC_VERSION51);
        assert_eq!(NPGetCaps(WNNC_NET_TYPE), WNNC_NET_DAV);
        assert_eq!(NPGetCaps(WNNC_DRIVER_VERSION), 0x0001_0000);
        assert_eq!(NPGetCaps(WNNC_USER), WNNC_USR_GETUSER);
        assert_eq!(
            NPGetCaps(WNNC_CONNECTION),
            WNNC_CON_ADDCONNECTION
                | WNNC_CON_ADDCONNECTION3
                | WNNC_CON_CANCELCONNECTION
                | WNNC_CON_GETCONNECTIONS
        );
        assert_eq!(
            NPGetCaps(WNNC_DIALOG),
            WNNC_DLG_FORMATNETWORKNAME
                | WNNC_DLG_GETRESOURCEPARENT
                | WNNC_DLG_GETRESOURCEINFORMATION
        );
        assert_eq!(NPGetCaps(WNNC_ADMIN), 0);
        assert_eq!(NPGetCaps(WNNC_ENUMERATION), WNNC_ENUM_LOCAL);
        assert_eq!(NPGetCaps(WNNC_START), WNNC_WAIT_FOR_START);
        assert_eq!(NPGetCaps(0xFFFF), 0);
    }

    #[test]
    fn format_network_name_parses_webdav_paths_flags_errors_and_unaligned_io() {
        unsafe {
            let mut unc = wide(r"\\dav.example@SSL@8443\DavWWWRoot\docs");
            let mut url = wide("https://dav.example:8443/team/specs");
            let mut smb = wide(r"\\filesrv\smbshare");
            let mut bad = wide("ftp://dav.example/docs");

            let mut len_raw = [0u8; 6];
            let len_ptr = len_raw.as_mut_ptr().add(1).cast::<DWORD>();
            len_ptr.write_unaligned(0);

            assert_eq!(
                NPFormatNetworkName(unc.as_mut_ptr(), std::ptr::null_mut(), len_ptr, 0x8000, 20,),
                WN_BAD_VALUE
            );
            assert_eq!(
                NPFormatNetworkName(
                    smb.as_mut_ptr(),
                    std::ptr::null_mut(),
                    len_ptr,
                    WNFMT_ABBREVIATED,
                    40,
                ),
                WN_BAD_NETNAME
            );
            assert_eq!(
                NPFormatNetworkName(bad.as_mut_ptr(), std::ptr::null_mut(), len_ptr, 0, 0,),
                WN_BAD_NETNAME
            );
            assert_eq!(
                NPFormatNetworkName(
                    unc.as_mut_ptr(),
                    std::ptr::null_mut(),
                    len_ptr,
                    WNFMT_ABBREVIATED,
                    40,
                ),
                WN_MORE_DATA
            );
            // "docs on 'dav.example:8443'\0" -> 27 UTF-16 code units
            assert_eq!(len_ptr.read_unaligned(), 27);

            let mut out_raw = [0x5au8; 160];
            let out_w = out_raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                NPFormatNetworkName(unc.as_mut_ptr(), out_w, len_ptr, WNFMT_ABBREVIATED, 40,),
                WN_SUCCESS
            );
            assert_eq!(out_raw[0], 0x5a);
            assert_eq!(
                read_wide_z(out_w, DEFAULT_MAX_STR_LEN),
                "docs on 'dav.example:8443'"
            );

            len_ptr.write_unaligned(64);
            assert_eq!(
                NPFormatNetworkName(
                    unc.as_mut_ptr(),
                    out_w,
                    len_ptr,
                    WNFMT_ABBREVIATED | WNFMT_MULTILINE,
                    12,
                ),
                WN_SUCCESS
            );
            assert_eq!(
                read_wide_z(out_w, DEFAULT_MAX_STR_LEN),
                "docs\non 'dav.example:8443'"
            );

            len_ptr.write_unaligned(64);
            assert_eq!(
                NPFormatNetworkName(url.as_mut_ptr(), out_w, len_ptr, WNFMT_ABBREVIATED, 60,),
                WN_SUCCESS
            );
            assert_eq!(
                read_wide_z(out_w, DEFAULT_MAX_STR_LEN),
                "team/specs on 'dav.example:8443'"
            );

            len_ptr.write_unaligned(64);
            assert_eq!(
                NPFormatNetworkName(url.as_mut_ptr(), out_w, len_ptr, 0, 0),
                WN_SUCCESS
            );
            assert_eq!(
                read_wide_z(out_w, DEFAULT_MAX_STR_LEN),
                "https://dav.example:8443/team/specs"
            );

            // Non-zero capacity with null output buffer is a bad pointer.
            len_ptr.write_unaligned(8);
            assert_eq!(
                NPFormatNetworkName(unc.as_mut_ptr(), std::ptr::null_mut(), len_ptr, 0, 0),
                WN_BAD_POINTER
            );
        }
    }

    #[test]
    fn resource_information_and_parent_resolve_webdav_hierarchy() {
        unsafe {
            let mut url = wide("https://dav.example/docs/q1.txt");
            let mut wrong_prov = wide("Microsoft Windows Network");
            let mut dav_prov = wide(PROVIDER_NAME);
            let mut smb = wide(r"\\filesrv\smbshare");

            let mut nr = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: std::ptr::null_mut(),
                lp_remote_name: url.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: std::ptr::null_mut(),
            };

            let mut needed: DWORD = 0;
            let mut sys_ptr: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                NPGetResourceInformation(&mut nr, std::ptr::null_mut(), &mut needed, &mut sys_ptr),
                WN_MORE_DATA
            );
            assert!(needed as usize > size_of::<NetResourceW>());

            let mut buf = vec![0u8; needed as usize + 3];
            let unaligned = buf.as_mut_ptr().add(1);
            assert_eq!(
                NPGetResourceInformation(&mut nr, unaligned.cast(), &mut needed, &mut sys_ptr),
                WN_SUCCESS
            );
            let out_nr = (unaligned as *const NetResourceW).read_unaligned();
            assert_eq!(out_nr.dw_type, RESOURCETYPE_DISK);
            assert_eq!(out_nr.dw_display_type, RESOURCEDISPLAYTYPE_SHARE);
            assert_eq!(out_nr.dw_usage, RESOURCEUSAGE_CONNECTABLE);
            assert_eq!(
                read_wide_z(out_nr.lp_remote_name, DEFAULT_MAX_STR_LEN),
                r"\\dav.example@SSL\DavWWWRoot"
            );
            assert_eq!(
                read_wide_z(out_nr.lp_provider, DEFAULT_MAX_STR_LEN),
                PROVIDER_NAME
            );
            assert!(!sys_ptr.is_null());
            assert_eq!(read_wide_z(sys_ptr, DEFAULT_MAX_STR_LEN), r"\docs\q1.txt");

            // Reject non-WebDAV SMB path without explicit provider, wrong provider, and print type.
            let mut smb_nr = nr;
            smb_nr.lp_remote_name = smb.as_mut_ptr();
            let mut sz: DWORD = 512;
            let mut scratch = vec![0u8; 512];
            assert_eq!(
                NPGetResourceInformation(
                    &mut smb_nr,
                    scratch.as_mut_ptr().cast(),
                    &mut sz,
                    &mut sys_ptr
                ),
                WN_BAD_NETNAME
            );
            let mut bad_prov_nr = nr;
            bad_prov_nr.lp_provider = wrong_prov.as_mut_ptr();
            assert_eq!(
                NPGetResourceInformation(
                    &mut bad_prov_nr,
                    scratch.as_mut_ptr().cast(),
                    &mut sz,
                    &mut sys_ptr
                ),
                WN_BAD_PROVIDER
            );
            let mut print_nr = nr;
            print_nr.dw_type = RESOURCETYPE_PRINT;
            assert_eq!(
                NPGetResourceInformation(
                    &mut print_nr,
                    scratch.as_mut_ptr().cast(),
                    &mut sz,
                    &mut sys_ptr
                ),
                WN_BAD_DEV_TYPE
            );

            // Walk parent hierarchy: share -> server -> network root (NULL remote).
            let mut share_nr = out_nr;
            assert_eq!(
                NPGetResourceParent(&mut nr, scratch.as_mut_ptr().cast(), &mut sz),
                WN_BAD_PROVIDER
            );
            let mut p_sz: DWORD = 0;
            assert_eq!(
                NPGetResourceParent(&mut share_nr, std::ptr::null_mut(), &mut p_sz),
                WN_MORE_DATA
            );
            let mut p_buf = vec![0u8; p_sz as usize];
            assert_eq!(
                NPGetResourceParent(&mut share_nr, p_buf.as_mut_ptr().cast(), &mut p_sz),
                WN_SUCCESS
            );
            let srv_nr = (p_buf.as_ptr() as *const NetResourceW).read_unaligned();
            assert_eq!(srv_nr.dw_display_type, RESOURCEDISPLAYTYPE_SERVER);
            assert_eq!(srv_nr.dw_usage, RESOURCEUSAGE_CONTAINER);
            assert_eq!(
                read_wide_z(srv_nr.lp_remote_name, DEFAULT_MAX_STR_LEN),
                r"\\dav.example@SSL"
            );

            let mut srv_in = srv_nr;
            srv_in.lp_provider = dav_prov.as_mut_ptr();
            let mut root_sz: DWORD = 512;
            let mut root_buf = vec![0u8; 512];
            assert_eq!(
                NPGetResourceParent(&mut srv_in, root_buf.as_mut_ptr().cast(), &mut root_sz),
                WN_SUCCESS
            );
            let root_nr = (root_buf.as_ptr() as *const NetResourceW).read_unaligned();
            assert_eq!(root_nr.dw_display_type, RESOURCEDISPLAYTYPE_NETWORK);
            assert!(root_nr.lp_remote_name.is_null());
            assert_eq!(
                read_wide_z(root_nr.lp_provider, DEFAULT_MAX_STR_LEN),
                PROVIDER_NAME
            );
        }
    }

    #[test]
    fn guest_webdav_connections_drive_universal_connection_user_enum_and_cancel() {
        unsafe {
            let mut dav_drive = wide("W:");
            let mut dav_remote = wide(r"\\dav.example@SSL\DavWWWRoot\docs");
            let dav_user = wide(r"CORP\davuser");
            let mut smb_drive = wide("V:");
            let mut smb_remote = wide(r"\\filesrv\smbshare");

            let _guard_w = CleanupDrive(dav_drive.clone());
            let _guard_v = CleanupDrive(smb_drive.clone());

            let mut dav_nr = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: dav_drive.as_mut_ptr(),
                lp_remote_name: dav_remote.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: std::ptr::null_mut(),
            };
            assert_eq!(
                WNetAddConnection2W(&mut dav_nr, std::ptr::null(), dav_user.as_ptr(), 0),
                WN_SUCCESS
            );

            let mut smb_nr = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: smb_drive.as_mut_ptr(),
                lp_remote_name: smb_remote.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: std::ptr::null_mut(),
            };
            assert_eq!(
                WNetAddConnection2W(&mut smb_nr, std::ptr::null(), std::ptr::null(), 0),
                WN_SUCCESS
            );

            let mut alias = wide("T:");
            let _guard_t = CleanupDrive(alias.clone());
            dav_nr.lp_local_name = alias.as_mut_ptr();
            let null = std::ptr::null_mut();
            assert_eq!(NPAddConnection(&dav_nr, null, null), WN_NOT_CONNECTED);
            assert_eq!(
                NPAddConnection(&dav_nr, null, dav_user.as_ptr().cast_mut()),
                WN_SUCCESS
            );
            assert_eq!(
                NPAddConnection3(
                    std::ptr::null_mut(),
                    &dav_nr,
                    null,
                    dav_user.as_ptr().cast_mut(),
                    0
                ),
                crate::misc::mpr::WN_ALREADY_CONNECTED
            );
            assert_eq!(NPCancelConnection(alias.as_mut_ptr(), 0), WN_SUCCESS);
            assert_eq!(
                NPAddConnection3(
                    std::ptr::null_mut(),
                    &dav_nr,
                    null,
                    dav_user.as_ptr().cast_mut(),
                    4
                ),
                WN_SUCCESS
            );
            assert_eq!(
                DavCancelConnectionsToServer(wide("https://dav.example/other").as_mut_ptr(), 0),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                DavCancelConnectionsToServer(wide("https://dav.example/docs").as_mut_ptr(), 0),
                WN_SUCCESS
            );
            assert!(find_webdav_drive_mapping("T:").is_none());
            assert!(find_webdav_drive_mapping("W:").is_none());
            dav_nr.lp_local_name = dav_drive.as_mut_ptr();
            assert_eq!(
                WNetAddConnection2W(&mut dav_nr, std::ptr::null(), dav_user.as_ptr(), 0),
                WN_SUCCESS
            );

            // NPGetConnection sees WebDAV drive W: and ignores SMB drive V:.
            let mut len: DWORD = 0;
            assert_eq!(
                NPGetConnection(dav_drive.as_mut_ptr(), std::ptr::null_mut(), &mut len),
                WN_MORE_DATA
            );
            let mut conn_buf = vec![0u16; len as usize];
            assert_eq!(
                NPGetConnection(dav_drive.as_mut_ptr(), conn_buf.as_mut_ptr(), &mut len),
                WN_SUCCESS
            );
            assert_eq!(
                read_wide_z(conn_buf.as_ptr(), DEFAULT_MAX_STR_LEN),
                r"\\dav.example@SSL\DavWWWRoot\docs"
            );
            assert_eq!(
                NPGetConnection(smb_drive.as_mut_ptr(), conn_buf.as_mut_ptr(), &mut len),
                WN_NOT_CONNECTED
            );

            // NPGetUniversalName resolves level 1 & 2 for W:, rejects V: and non-drive names.
            let mut local_file = wide(r"W:\reports\q1.txt");
            let mut smb_file = wide(r"V:\reports\q1.txt");
            let mut bad_local = wide("not-a-drive");
            let mut u_sz: DWORD = 0;
            assert_eq!(
                NPGetUniversalName(
                    local_file.as_mut_ptr(),
                    UNIVERSAL_NAME_INFO_LEVEL,
                    std::ptr::null_mut(),
                    &mut u_sz,
                ),
                WN_MORE_DATA
            );
            let mut u_buf = vec![0u8; u_sz as usize];
            assert_eq!(
                NPGetUniversalName(
                    local_file.as_mut_ptr(),
                    UNIVERSAL_NAME_INFO_LEVEL,
                    u_buf.as_mut_ptr().cast(),
                    &mut u_sz,
                ),
                WN_SUCCESS
            );
            let u_info = (u_buf.as_ptr() as *const UniversalNameInfoW).read_unaligned();
            assert_eq!(
                read_wide_z(u_info.lp_universal_name, DEFAULT_MAX_STR_LEN),
                r"\\dav.example@SSL\DavWWWRoot\docs\reports\q1.txt"
            );

            let mut r_sz: DWORD = 0;
            assert_eq!(
                NPGetUniversalName(
                    local_file.as_mut_ptr(),
                    REMOTE_NAME_INFO_LEVEL,
                    std::ptr::null_mut(),
                    &mut r_sz,
                ),
                WN_MORE_DATA
            );
            let mut r_buf = vec![0u8; r_sz as usize];
            assert_eq!(
                NPGetUniversalName(
                    local_file.as_mut_ptr(),
                    REMOTE_NAME_INFO_LEVEL,
                    r_buf.as_mut_ptr().cast(),
                    &mut r_sz,
                ),
                WN_SUCCESS
            );
            let r_info = (r_buf.as_ptr() as *const RemoteNameInfoW).read_unaligned();
            assert_eq!(
                read_wide_z(r_info.lp_connection_name, DEFAULT_MAX_STR_LEN),
                r"\\dav.example@SSL\DavWWWRoot\docs"
            );
            assert_eq!(
                read_wide_z(r_info.lp_remaining_path, DEFAULT_MAX_STR_LEN),
                r"\reports\q1.txt"
            );
            assert_eq!(
                NPGetUniversalName(
                    smb_file.as_mut_ptr(),
                    UNIVERSAL_NAME_INFO_LEVEL,
                    r_buf.as_mut_ptr().cast(),
                    &mut r_sz,
                ),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                NPGetUniversalName(
                    bad_local.as_mut_ptr(),
                    UNIVERSAL_NAME_INFO_LEVEL,
                    r_buf.as_mut_ptr().cast(),
                    &mut r_sz,
                ),
                WN_BAD_LOCALNAME
            );
            assert_eq!(
                NPGetUniversalName(
                    local_file.as_mut_ptr(),
                    99,
                    r_buf.as_mut_ptr().cast(),
                    &mut r_sz,
                ),
                WN_BAD_LEVEL
            );

            // NPGetUser returns stored WebDAV user by drive or equivalent HTTPS URL, rejects SMB.
            let mut user_len: DWORD = 0;
            let mut url_alias = wide("https://dav.example/docs");
            assert_eq!(
                NPGetUser(url_alias.as_mut_ptr(), std::ptr::null_mut(), &mut user_len),
                WN_MORE_DATA
            );
            let mut user_buf = vec![0u16; user_len as usize];
            assert_eq!(
                NPGetUser(url_alias.as_mut_ptr(), user_buf.as_mut_ptr(), &mut user_len),
                WN_SUCCESS
            );
            assert_eq!(
                read_wide_z(user_buf.as_ptr(), DEFAULT_MAX_STR_LEN),
                r"CORP\davuser"
            );
            assert_eq!(
                NPGetUser(smb_drive.as_mut_ptr(), user_buf.as_mut_ptr(), &mut user_len),
                WN_NOT_CONNECTED
            );

            // NPGetResourceInformation splits against an active WebDAV connection root.
            let mut active_sub = wide(r"\\dav.example@SSL\DavWWWRoot\docs\reports\q1.txt");
            let mut sub_nr = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: std::ptr::null_mut(),
                lp_remote_name: active_sub.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: std::ptr::null_mut(),
            };
            let mut info_sz: DWORD = 512;
            let mut info_buf = vec![0u8; 512];
            let mut sub_sys: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                NPGetResourceInformation(
                    &mut sub_nr,
                    info_buf.as_mut_ptr().cast(),
                    &mut info_sz,
                    &mut sub_sys,
                ),
                WN_SUCCESS
            );
            let sub_out = (info_buf.as_ptr() as *const NetResourceW).read_unaligned();
            assert_eq!(
                read_wide_z(sub_out.lp_remote_name, DEFAULT_MAX_STR_LEN),
                r"\\dav.example@SSL\DavWWWRoot\docs"
            );
            assert!(!sub_sys.is_null());
            assert_eq!(
                read_wide_z(sub_sys, DEFAULT_MAX_STR_LEN),
                r"\reports\q1.txt"
            );

            // NPGetUser(NULL) returns the current local guest user name.
            let mut def_len: DWORD = 0;
            assert_eq!(
                NPGetUser(std::ptr::null_mut(), std::ptr::null_mut(), &mut def_len),
                WN_MORE_DATA
            );
            assert!(def_len >= 2);
            let mut def_buf = vec![0u16; def_len as usize];
            assert_eq!(
                NPGetUser(std::ptr::null_mut(), def_buf.as_mut_ptr(), &mut def_len),
                WN_SUCCESS
            );
            assert!(!read_wide_z(def_buf.as_ptr(), DEFAULT_MAX_STR_LEN).is_empty());

            // NPOpenEnum / NPEnumResource / NPCloseEnum enumerate only WebDAV connected shares.
            let mut enum_h: HANDLE = std::ptr::null_mut();
            assert_eq!(
                NPOpenEnum(
                    RESOURCE_GLOBALNET,
                    RESOURCETYPE_DISK,
                    0,
                    std::ptr::null_mut(),
                    &mut enum_h,
                ),
                WN_NOT_SUPPORTED
            );
            assert_eq!(
                NPOpenEnum(
                    RESOURCE_CONNECTED,
                    RESOURCETYPE_DISK,
                    0,
                    std::ptr::null_mut(),
                    &mut enum_h,
                ),
                WN_SUCCESS
            );
            assert!(!enum_h.is_null());

            let mut count: DWORD = u32::MAX;
            let mut enum_sz: DWORD = 16;
            let mut enum_buf = vec![0u8; 512];
            assert_eq!(
                NPEnumResource(
                    enum_h,
                    &mut count,
                    enum_buf.as_mut_ptr().cast(),
                    &mut enum_sz
                ),
                WN_MORE_DATA
            );
            assert_eq!(count, 0);
            assert!(enum_sz as usize <= enum_buf.len());

            count = u32::MAX;
            assert_eq!(
                NPEnumResource(
                    enum_h,
                    &mut count,
                    enum_buf.as_mut_ptr().cast(),
                    &mut enum_sz
                ),
                WN_SUCCESS
            );
            assert!(count >= 1);
            let mut saw_w = false;
            for i in 0..count as usize {
                let row = (enum_buf.as_ptr().add(i * size_of::<NetResourceW>())
                    as *const NetResourceW)
                    .read_unaligned();
                assert_eq!(
                    read_wide_z(row.lp_provider, DEFAULT_MAX_STR_LEN),
                    PROVIDER_NAME
                );
                let rem = read_wide_z(row.lp_remote_name, DEFAULT_MAX_STR_LEN);
                assert_ne!(rem, r"\\filesrv\smbshare");
                if !row.lp_local_name.is_null()
                    && read_wide_z(row.lp_local_name, DEFAULT_MAX_STR_LEN) == "W:"
                    && rem == r"\\dav.example@SSL\DavWWWRoot\docs"
                {
                    saw_w = true;
                }
            }
            assert!(saw_w);

            count = u32::MAX;
            assert_eq!(
                NPEnumResource(
                    enum_h,
                    &mut count,
                    enum_buf.as_mut_ptr().cast(),
                    &mut enum_sz
                ),
                WN_NO_MORE_ENTRIES
            );
            assert_eq!(NPCloseEnum(enum_h), WN_SUCCESS);
            assert_eq!(NPCloseEnum(enum_h), WN_BAD_HANDLE);

            // NPCancelConnection refuses SMB drive V:, cancels WebDAV drive W:.
            assert_eq!(
                NPCancelConnection(smb_drive.as_mut_ptr(), 1),
                WN_NOT_CONNECTED
            );
            assert_eq!(NPCancelConnection(dav_drive.as_mut_ptr(), 0), WN_SUCCESS);
            assert_eq!(
                NPCancelConnection(dav_drive.as_mut_ptr(), 0),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                NPGetConnection(dav_drive.as_mut_ptr(), conn_buf.as_mut_ptr(), &mut len),
                WN_NOT_CONNECTED
            );
        }
    }
}
