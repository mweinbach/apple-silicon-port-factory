// Ported from Wine 11.23 dlls/mpr/ (LGPL-2.1-or-later)
// Wine 12.0-rc2 dlls/mpr/{mpr.spec,netspi.h,nps.c} supply the NPS ABI.
// Copyright 1999 Ulrich Weigand, 2004 Mike McCormack for CodeWeavers Inc.
// LGPL-2.1-or-later. The provider operations below use the runtime's local
// WNet state. Wine's corresponding nps.c entry points are unsupported.
// WNet path and size behavior adapted from Wine 12.0-rc2
// dlls/user.exe16/network.c (Copyright 1995 Martin von Loewis),
// dlls/mpr/wnet.c (Copyright 1999 Ulrich Weigand, 2004 Juan Lang,
// 2007 Maarten Lankhorst, 2016-2018 Pierre Schweitzer) and
// dlls/mpr/tests/mpr.c (Copyright 2012 Andrew Eikum for CodeWeavers).
// LGPL-2.1-or-later.
//! `mpr.dll`: Multiple Provider Router (WNet) networking APIs, connection table,
//! resource enumeration, universal name resolution, extended error storage, and
//! provider capability queries.

use crate::strings::{read_wide_z, DEFAULT_MAX_STR_LEN};
use crate::teb::set_last_error;
use crate::types::{
    BOOL, DWORD, FALSE, HANDLE, HWND, LPCSTR, LPCWSTR, LPSTR, LPVOID, LPWSTR, TRUE, WORD,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::mem::size_of;
use std::sync::{Mutex, OnceLock};

mod cache;
// @exports WNetCachePassword WNetEnumCachedPasswords WNetGetCachedPassword WNetRemoveCachedPassword
pub use cache::{
    WNetCachePassword, WNetEnumCachedPasswords, WNetGetCachedPassword, WNetRemoveCachedPassword,
};
mod format;
// @exports WNetFormatNetworkNameA WNetFormatNetworkNameW
pub use format::{WNetFormatNetworkNameA, WNetFormatNetworkNameW};
mod metadata;
mod property374;
mod dialog391;
mod broadcast615;
mod reconnect614;
// @exports WNetPropertyDialogA
pub use property374::WNetPropertyDialogA;
// @exports WNetFMXGetPermCaps WNetGetPropertyTextA WNetRestoreConnection
pub use metadata::{WNetFMXGetPermCaps, WNetGetPropertyTextA, WNetRestoreConnection};
mod notify;
// @exports NPSNotifyRegisterA NPSNotifyGetContextA
pub use notify::{NPSNotifyGetContextA, NPSNotifyRegisterA};
mod provider;
mod retail;
mod mr150;
// @exports WNetGetHomeDirectoryW
pub use retail::WNetGetHomeDirectoryW;
pub(super) mod uses;
// @exports NPSAuthenticationDialogA NPSSetCustomTextA PwdGetPasswordStatusA PwdGetPasswordStatusW
// @exports PwdSetPasswordStatusA PwdSetPasswordStatusW PwdChangePasswordA PwdChangePasswordW
// @exports WNetLogonA WNetLogonW WNetLogoffA WNetLogoffW WNetVerifyPasswordA WNetVerifyPasswordW
pub use provider::{
    NPSAuthenticationDialogA, NPSSetCustomTextA, PwdChangePasswordA, PwdChangePasswordW,
    PwdGetPasswordStatusA, PwdGetPasswordStatusW, PwdSetPasswordStatusA, PwdSetPasswordStatusW,
    WNetLogoffA, WNetLogoffW, WNetLogonA, WNetLogonW, WNetVerifyPasswordA, WNetVerifyPasswordW,
};

// Win10 and Win11 x64: WNet[Dis]ConnectionDialog2 tail-call the public pair.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#1", ptr: crate::Ptr(broadcast615::drive as *const ()) },
    crate::Export { name: "#4", ptr: crate::Ptr(reconnect614::profile as *const ()) },
    crate::Export { name: "#5", ptr: crate::Ptr(reconnect614::show as *const ()) },
    crate::Export { name: "#6", ptr: crate::Ptr(reconnect614::end as *const ()) },
    crate::Export { name: "#7", ptr: crate::Ptr(reconnect614::update as *const ()) },
    crate::Export { name: "#8", ptr: crate::Ptr(WNetConnectionDialog as *const ()) },
    crate::Export { name: "#9", ptr: crate::Ptr(WNetDisconnectDialog as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "#1"),
    (4, "#4"),
    (5, "#5"),
    (6, "#6"),
    (7, "#7"),
    (8, "#8"),
    (9, "#9"),
    (12, "MultinetGetConnectionPerformanceW"),
    (13, "MultinetGetErrorTextA"),
    (14, "MultinetGetErrorTextW"),
    (15, "WNetAddConnection2A"),
    (16, "WNetAddConnection2W"),
    (17, "WNetAddConnection3A"),
    (18, "WNetAddConnection3W"),
    (22, "MPR_Alloc"),
    (23, "MPR_ReAlloc"),
    (24, "MPR_Free"),
    (25, "_MPR_25"),
];

// ---------------------------------------------------------------------------
// Constants (winnetwk.h / npapi.h)
// ---------------------------------------------------------------------------

pub const WNNC_NET_NONE: DWORD = 0x0000_0000;
pub const WNNC_NET_MSNET: DWORD = 0x0001_0000;
pub const WNNC_NET_LANMAN: DWORD = 0x0002_0000;

pub const RESOURCE_CONNECTED: DWORD = 0x0000_0001;
pub const RESOURCE_GLOBALNET: DWORD = 0x0000_0002;
pub const RESOURCE_REMEMBERED: DWORD = 0x0000_0003;
pub const RESOURCE_RECENT: DWORD = 0x0000_0004;
pub const RESOURCE_CONTEXT: DWORD = 0x0000_0005;

pub const RESOURCETYPE_ANY: DWORD = 0x0000_0000;
pub const RESOURCETYPE_DISK: DWORD = 0x0000_0001;
pub const RESOURCETYPE_PRINT: DWORD = 0x0000_0002;
pub const RESOURCETYPE_UNKNOWN: DWORD = 0xFFFF_FFFF;

pub const RESOURCEUSAGE_CONNECTABLE: DWORD = 0x0000_0001;
pub const RESOURCEUSAGE_CONTAINER: DWORD = 0x0000_0002;
pub const RESOURCEUSAGE_ATTACHED: DWORD = 0x0000_0010;
pub const RESOURCEUSAGE_ALL: DWORD =
    RESOURCEUSAGE_CONNECTABLE | RESOURCEUSAGE_CONTAINER | RESOURCEUSAGE_ATTACHED;

pub const RESOURCEDISPLAYTYPE_GENERIC: DWORD = 0x0000_0000;
pub const RESOURCEDISPLAYTYPE_DOMAIN: DWORD = 0x0000_0001;
pub const RESOURCEDISPLAYTYPE_SERVER: DWORD = 0x0000_0002;
pub const RESOURCEDISPLAYTYPE_SHARE: DWORD = 0x0000_0003;
pub const RESOURCEDISPLAYTYPE_NETWORK: DWORD = 0x0000_0006;
pub const RESOURCEDISPLAYTYPE_ROOT: DWORD = 0x0000_0007;

pub const CONNECT_UPDATE_PROFILE: DWORD = 0x0000_0001;
pub const CONNECT_TEMPORARY: DWORD = 0x0000_0004;
pub const CONNECT_INTERACTIVE: DWORD = 0x0000_0008;
pub const CONNECT_REDIRECT: DWORD = 0x0000_0080;
pub const CONNECT_LOCALDRIVE: DWORD = 0x0000_0100;

pub const UNIVERSAL_NAME_INFO_LEVEL: DWORD = 0x0000_0001;
pub const REMOTE_NAME_INFO_LEVEL: DWORD = 0x0000_0002;

pub const WNCON_FORNETCARD: DWORD = 0x0000_0001;

// NPGetCaps / WNetGetCapabilities indices (npapi.h)
pub const WNNC_SPEC_VERSION: DWORD = 0x0000_0001;
pub const WNNC_SPEC_VERSION51: DWORD = 0x0005_0001;
pub const WNNC_NET_TYPE: DWORD = 0x0000_0002;
pub const WNNC_DRIVER_VERSION: DWORD = 0x0000_0003;
pub const WNNC_USER: DWORD = 0x0000_0004;
pub const WNNC_USR_GETUSER: DWORD = 0x0000_0001;
pub const WNNC_CONNECTION: DWORD = 0x0000_0006;
pub const WNNC_CON_ADDCONNECTION: DWORD = 0x0000_0001;
pub const WNNC_CON_CANCELCONNECTION: DWORD = 0x0000_0002;
pub const WNNC_CON_GETCONNECTIONS: DWORD = 0x0000_0004;
pub const WNNC_CON_ADDCONNECTION3: DWORD = 0x0000_0008;
pub const WNNC_CON_GETPERFORMANCE: DWORD = 0x0000_0040;
pub const WNNC_DIALOG: DWORD = 0x0000_0008;
pub const WNNC_DLG_PROPERTYDIALOG: DWORD = 0x0000_0020;
pub const WNNC_DLG_GETRESOURCEPARENT: DWORD = 0x0000_0200;
pub const WNNC_DLG_GETRESOURCEINFORMATION: DWORD = 0x0000_0800;
pub const WNNC_ADMIN: DWORD = 0x0000_0009;
pub const WNNC_ADM_GETDIRECTORYTYPE: DWORD = 0x0000_0001;
pub const WNDT_NORMAL: DWORD = 0;
pub const WNDT_NETWORK: DWORD = 1;
pub const WNNC_ENUMERATION: DWORD = 0x0000_000B;
pub const WNNC_ENUM_GLOBAL: DWORD = 0x0000_0001;
pub const WNNC_ENUM_LOCAL: DWORD = 0x0000_0002;
pub const WNNC_ENUM_CONTEXT: DWORD = 0x0000_0004;
pub const WNNC_START: DWORD = 0x0000_000C;
pub const WNNC_WAIT_FOR_START: DWORD = 0x0000_0001;

// WNet status codes (winnetwk.h / winerror.h)
pub const WN_SUCCESS: DWORD = 0;
pub const WN_NO_ERROR: DWORD = 0;
pub const WN_BAD_HANDLE: DWORD = 6;
pub const WN_OUT_OF_MEMORY: DWORD = 8;
pub const WN_NOT_SUPPORTED: DWORD = 50;
pub const WN_BAD_DEV_TYPE: DWORD = 66;
pub const WN_BAD_NETNAME: DWORD = 67;
pub const WN_ALREADY_CONNECTED: DWORD = 85;
pub const WN_BAD_VALUE: DWORD = 87;
pub const WN_BAD_LEVEL: DWORD = 124;
pub const WN_MORE_DATA: DWORD = 234;
pub const WN_NO_MORE_ENTRIES: DWORD = 259;
pub const WN_BAD_POINTER: DWORD = 487;
pub const WN_BAD_LOCALNAME: DWORD = 1200;
pub const WN_CONNECTION_CLOSED: DWORD = 1201;
pub const WN_DEVICE_ALREADY_REMEMBERED: DWORD = 1202;
pub const WN_NO_NET_OR_BAD_PATH: DWORD = 1203;
pub const WN_BAD_PROVIDER: DWORD = 1204;
pub const WN_NOT_CONTAINER: DWORD = 1207;
pub const WN_NO_MORE_DEVICES: DWORD = 1248;
pub const WN_NO_NETWORK: DWORD = 1222;
pub const WN_CANCEL: DWORD = 1223;
pub const WN_NOT_CONNECTED: DWORD = 2250;

struct LocalProvider {
    name: &'static CStr,
    section: &'static CStr,
}

static LANMAN_PROVIDER: LocalProvider = LocalProvider {
    name: c"Microsoft Windows Network",
    section: c"LanmanWorkstation",
};
const DEFAULT_PROVIDER_NAME: &str = match LANMAN_PROVIDER.name.to_str() {
    Ok(name) => name,
    Err(_) => panic!("provider name must be UTF-8"),
};
const ENTIRE_NETWORK_NAME: &str = "Entire Network";
const ENUM_HANDLE_BASE: usize = 0x4D50_0001;

// ---------------------------------------------------------------------------
// ABI structures (winnetwk.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetResourceA {
    pub dw_scope: DWORD,
    pub dw_type: DWORD,
    pub dw_display_type: DWORD,
    pub dw_usage: DWORD,
    pub lp_local_name: LPSTR,
    pub lp_remote_name: LPSTR,
    pub lp_comment: LPSTR,
    pub lp_provider: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetResourceW {
    pub dw_scope: DWORD,
    pub dw_type: DWORD,
    pub dw_display_type: DWORD,
    pub dw_usage: DWORD,
    pub lp_local_name: LPWSTR,
    pub lp_remote_name: LPWSTR,
    pub lp_comment: LPWSTR,
    pub lp_provider: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UniversalNameInfoA {
    pub lp_universal_name: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UniversalNameInfoW {
    pub lp_universal_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemoteNameInfoA {
    pub lp_universal_name: LPSTR,
    pub lp_connection_name: LPSTR,
    pub lp_remaining_path: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RemoteNameInfoW {
    pub lp_universal_name: LPWSTR,
    pub lp_connection_name: LPWSTR,
    pub lp_remaining_path: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetInfoStruct {
    pub cb_structure: DWORD,
    pub dw_provider_version: DWORD,
    pub dw_status: DWORD,
    pub dw_characteristics: DWORD,
    /// `ULONG_PTR` (8 bytes on Win64 per Windows SDK `winnetwk.h`).
    pub dw_handle: usize,
    pub w_net_type: WORD,
    pub dw_printers: DWORD,
    pub dw_drives: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetConnectInfoStruct {
    pub cb_structure: DWORD,
    pub dw_flags: DWORD,
    pub dw_speed: DWORD,
    pub dw_delay: DWORD,
    pub dw_opt_data_size: DWORD,
}

// ---------------------------------------------------------------------------
// Internal connection, enumeration, and extended error state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct NetConnection {
    lifetime: std::sync::Arc<()>,
    local_name: Option<String>,
    remote_name: String,
    comment: String,
    provider: String,
    user_name: Option<String>,
    resource_type: DWORD,
    use_count: DWORD,
}

#[derive(Clone, Debug)]
struct NetResourceItem {
    scope: DWORD,
    res_type: DWORD,
    display_type: DWORD,
    usage: DWORD,
    local_name: Option<String>,
    remote_name: Option<String>,
    comment: Option<String>,
    provider: Option<String>,
}

struct EnumHandleState {
    items: Vec<NetResourceItem>,
    cursor: usize,
}

struct MprState {
    /// Active connections keyed by uppercase canonical name (e.g. `"Z:"` or `"\\\\SERVER\\SHARE"`).
    active: BTreeMap<String, NetConnection>,
    /// Redirected devices remembered for this process, including disconnected ones.
    remembered: BTreeMap<String, NetConnection>,
    /// Live WNet enumeration handles.
    enums: BTreeMap<usize, EnumHandleState>,
    next_enum_handle: usize,
}

impl Default for MprState {
    fn default() -> Self {
        Self {
            active: BTreeMap::new(),
            remembered: BTreeMap::new(),
            enums: BTreeMap::new(),
            next_enum_handle: ENUM_HANDLE_BASE,
        }
    }
}

fn mpr_state() -> &'static Mutex<MprState> {
    static STATE: OnceLock<Mutex<MprState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(MprState::default()))
}

#[derive(Default, Clone)]
struct ExtendedError {
    code: DWORD,
    description: String,
    provider: String,
}

thread_local! {
    static LAST_WNET_ERROR: RefCell<ExtendedError> = RefCell::new(ExtendedError::default());
}

// ---------------------------------------------------------------------------
// Helpers: strings, unaligned I/O, host user lookup, UNC parsing
// ---------------------------------------------------------------------------

unsafe fn read_ansi_opt(p: LPCSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut bytes = Vec::new();
    for i in 0..DEFAULT_MAX_STR_LEN {
        let b = std::ptr::read_unaligned(p.add(i));
        if b == 0 {
            break;
        }
        bytes.push(b);
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

unsafe fn read_wide_opt(p: LPCWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    Some(read_wide_z(p, DEFAULT_MAX_STR_LEN))
}

/// Write a NUL-terminated UTF-16 string to `dst` if `*cap_chars` has room.
/// On insufficient capacity, writes required character count (including NUL) to
/// `*cap_chars` and returns `WN_MORE_DATA`.
unsafe fn write_wide_sized(s: &str, dst: LPWSTR, cap_chars: *mut DWORD) -> DWORD {
    if cap_chars.is_null() {
        return WN_BAD_POINTER;
    }
    let cap = std::ptr::read_unaligned(cap_chars);
    if dst.is_null() && cap > 0 {
        return WN_BAD_POINTER;
    }
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let needed = units.len() as DWORD;
    if cap < needed || dst.is_null() {
        std::ptr::write_unaligned(cap_chars, needed);
        return WN_MORE_DATA;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(dst.add(i), u);
    }
    WN_SUCCESS
}

/// Write a NUL-terminated ANSI/UTF-8 string to `dst` if `*cap_bytes` has room.
/// On insufficient capacity, writes required byte count (including NUL) to
/// `*cap_bytes` and returns `WN_MORE_DATA`.
unsafe fn write_ansi_sized(s: &str, dst: LPSTR, cap_bytes: *mut DWORD) -> DWORD {
    if cap_bytes.is_null() {
        return WN_BAD_POINTER;
    }
    let cap = std::ptr::read_unaligned(cap_bytes);
    if dst.is_null() && cap > 0 {
        return WN_BAD_POINTER;
    }
    let raw = s.as_bytes();
    let needed = (raw.len() + 1) as DWORD;
    if cap < needed || dst.is_null() {
        std::ptr::write_unaligned(cap_bytes, needed);
        return WN_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(raw.as_ptr(), dst, raw.len());
    std::ptr::write_unaligned(dst.add(raw.len()), 0);
    WN_SUCCESS
}

unsafe fn write_wide_trunc(s: &str, dst: LPWSTR, cap_chars: DWORD) {
    if dst.is_null() || cap_chars == 0 {
        return;
    }
    let max_units = (cap_chars as usize).saturating_sub(1);
    let mut written = 0usize;
    for u in s.encode_utf16().take(max_units) {
        std::ptr::write_unaligned(dst.add(written), u);
        written += 1;
    }
    std::ptr::write_unaligned(dst.add(written), 0);
}

unsafe fn write_ansi_trunc(s: &str, dst: LPSTR, cap_bytes: DWORD) {
    if dst.is_null() || cap_bytes == 0 {
        return;
    }
    let max_bytes = (cap_bytes as usize).saturating_sub(1);
    let raw = s.as_bytes();
    let n = raw.len().min(max_bytes);
    std::ptr::copy_nonoverlapping(raw.as_ptr(), dst, n);
    std::ptr::write_unaligned(dst.add(n), 0);
}

pub(super) fn current_posix_username() -> String {
    unsafe {
        let uid = libc::geteuid();
        let mut buf_len: usize = 1024;
        while buf_len <= 65_536 {
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut buf = vec![0 as libc::c_char; buf_len];
            let mut result: *mut libc::passwd = std::ptr::null_mut();
            let rc = libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result);
            if rc == 0 {
                if !result.is_null() && !pwd.pw_name.is_null() {
                    if let Ok(s) = CStr::from_ptr(pwd.pw_name).to_str() {
                        if !s.is_empty() {
                            return s.to_string();
                        }
                    }
                }
                break;
            }
            if rc != libc::ERANGE {
                break;
            }
            buf_len *= 2;
        }
    }
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".to_string())
}

pub(super) fn is_valid_drive_device(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn local_device_number(name: &str) -> Option<(DWORD, DWORD)> {
    if is_valid_drive_device(name) {
        let letter = name.as_bytes()[0].to_ascii_uppercase();
        return Some((DWORD::from(letter - b'A' + 1), RESOURCETYPE_DISK));
    }
    let port = name.strip_suffix(':').unwrap_or(name).as_bytes();
    if port.len() == 4 && port[..3].eq_ignore_ascii_case(b"LPT") && matches!(port[3], b'1'..=b'9') {
        return Some((DWORD::from(port[3] - b'0'), RESOURCETYPE_PRINT));
    }
    None
}

fn device_spelling(name: &str) -> &str {
    if matches!(local_device_number(name), Some((_, RESOURCETYPE_PRINT))) {
        name.trim_end_matches(':')
    } else {
        name
    }
}

fn canonical_key(name: &str) -> String {
    device_spelling(name).to_ascii_uppercase()
}

// An inactive profile entry must remain distinguishable from a device
// which never had a mapping. Both connection and path queries use this rule.
fn remote_for_device(local: &str) -> Result<String, DWORD> {
    if local_device_number(local).is_none() {
        return Err(WN_BAD_LOCALNAME);
    }
    let key = canonical_key(local);
    let state = mpr_state().lock().unwrap();
    match state.active.get(&key) {
        Some(conn) => Ok(conn.remote_name.clone()),
        None if state.remembered.contains_key(&key) => Err(WN_CONNECTION_CLOSED),
        None => Err(WN_NOT_CONNECTED),
    }
}

fn is_known_provider(name: &str) -> bool {
    name.eq_ignore_ascii_case(DEFAULT_PROVIDER_NAME)
}

pub(super) fn finish_wnet(code: DWORD) -> DWORD {
    if code != WN_SUCCESS {
        set_last_error(code);
    }
    code
}

// Keep UNC browsing separate from the DOS device namespaces. In particular,
// neither a named pipe under \\.\ nor a local \\?\C:\ path is a remote share.
struct UncPath<'a> {
    server: &'a str,
    share: Option<&'a str>,
    suffix: &'a str,
}

impl<'a> UncPath<'a> {
    fn parse(path: &'a str) -> Option<Self> {
        let rest = if path
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"\\?\UNC\"))
        {
            &path[8..]
        } else {
            path.strip_prefix(r"\\")?
        };
        let mut parts = rest.splitn(3, '\\');
        let server = parts.next()?;
        if matches!(server, "" | "." | ".." | "?") {
            return None;
        }
        let share = parts.next();
        let suffix = parts.next();
        let share = match share {
            None => None,
            Some("") if suffix.is_none() => None,
            Some("" | "." | "..") => return None,
            Some(name) => Some(name),
        };
        Some(Self {
            server,
            share,
            suffix: suffix.unwrap_or_default(),
        })
    }

    fn share_parts(&self) -> Option<(String, String)> {
        let connection = format!(r"\\{}\{}", self.server, self.share?);
        let remaining = if self.suffix.is_empty() {
            String::new()
        } else {
            format!(r"\{}", self.suffix)
        };
        Some((connection, remaining))
    }
}

fn resolve_universal_parts(
    local_path: &str,
) -> Result<(String, String, String), DWORD> {
    if local_path.is_empty() {
        return Err(WN_BAD_VALUE);
    }
    if let Some((conn, rem)) = UncPath::parse(local_path).and_then(|unc| unc.share_parts()) {
        let univ = if rem.is_empty() {
            conn.clone()
        } else {
            format!("{conn}{rem}")
        };
        return Ok((univ, conn, rem));
    }
    let bytes = local_path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let remote = remote_for_device(&local_path[..2])?;
        let base = remote.trim_end_matches('\\').to_string();
        let tail = &local_path[2..];
        let rem = if tail.is_empty() || tail.starts_with('\\') {
            tail.to_string()
        } else {
            format!("\\{tail}")
        };
        return Ok((format!("{base}{rem}"), base, rem));
    }
    Err(WN_BAD_VALUE)
}

fn connection_to_item(conn: &NetConnection, scope: DWORD) -> NetResourceItem {
    NetResourceItem {
        scope,
        res_type: if conn.resource_type == RESOURCETYPE_ANY {
            RESOURCETYPE_DISK
        } else {
            conn.resource_type
        },
        display_type: RESOURCEDISPLAYTYPE_SHARE,
        usage: RESOURCEUSAGE_CONNECTABLE,
        local_name: conn.local_name.clone(),
        remote_name: Some(conn.remote_name.clone()),
        comment: if conn.comment.is_empty() {
            None
        } else {
            Some(conn.comment.clone())
        },
        provider: Some(conn.provider.clone()),
    }
}

fn align_up(v: usize, align: usize) -> usize {
    (v + (align - 1)) & !(align - 1)
}

unsafe fn pack_enum_items_w(
    items: &[NetResourceItem],
    requested: DWORD,
    buf: *mut u8,
    buf_size_ptr: *mut DWORD,
) -> (DWORD, usize) {
    let cap = std::ptr::read_unaligned(buf_size_ptr) as usize;
    let limit = if requested == u32::MAX {
        items.len()
    } else {
        (requested as usize).min(items.len())
    };
    if limit == 0 {
        return (WN_NO_MORE_ENTRIES, 0);
    }

    let item_str_bytes = |item: &NetResourceItem| -> usize {
        let str_bytes = |o: &Option<String>| -> usize {
            o.as_ref()
                .map(|s| (s.encode_utf16().count() + 1) * size_of::<u16>())
                .unwrap_or(0)
        };
        str_bytes(&item.local_name)
            + str_bytes(&item.remote_name)
            + str_bytes(&item.comment)
            + str_bytes(&item.provider)
    };

    let first_needed = size_of::<NetResourceW>() + item_str_bytes(&items[0]);
    if cap < first_needed {
        std::ptr::write_unaligned(buf_size_ptr, first_needed as DWORD);
        return (WN_MORE_DATA, 0);
    }

    let mut count = 0usize;
    let mut total = 0usize;
    for item in items.iter().take(limit) {
        let add = size_of::<NetResourceW>() + item_str_bytes(item);
        if total + add > cap {
            break;
        }
        total += add;
        count += 1;
    }

    let mut str_off = align_up(count * size_of::<NetResourceW>(), size_of::<u16>());
    for (idx, item) in items.iter().take(count).enumerate() {
        let mut write_opt_w = |opt: &Option<String>| -> LPWSTR {
            let Some(s) = opt else {
                return std::ptr::null_mut();
            };
            let ptr = buf.add(str_off) as LPWSTR;
            let mut n = 0usize;
            for u in s.encode_utf16().chain(std::iter::once(0)) {
                std::ptr::write_unaligned(ptr.add(n), u);
                n += 1;
            }
            str_off += n * size_of::<u16>();
            ptr
        };

        let nr = NetResourceW {
            dw_scope: item.scope,
            dw_type: item.res_type,
            dw_display_type: item.display_type,
            dw_usage: item.usage,
            lp_local_name: write_opt_w(&item.local_name),
            lp_remote_name: write_opt_w(&item.remote_name),
            lp_comment: write_opt_w(&item.comment),
            lp_provider: write_opt_w(&item.provider),
        };
        std::ptr::write_unaligned(
            buf.add(idx * size_of::<NetResourceW>()) as *mut NetResourceW,
            nr,
        );
    }

    (WN_SUCCESS, count)
}

unsafe fn pack_enum_items_a(
    items: &[NetResourceItem],
    requested: DWORD,
    buf: *mut u8,
    buf_size_ptr: *mut DWORD,
) -> (DWORD, usize) {
    let cap = std::ptr::read_unaligned(buf_size_ptr) as usize;
    let limit = if requested == u32::MAX {
        items.len()
    } else {
        (requested as usize).min(items.len())
    };
    if limit == 0 {
        return (WN_NO_MORE_ENTRIES, 0);
    }

    let item_str_bytes = |item: &NetResourceItem| -> usize {
        let str_bytes = |o: &Option<String>| -> usize {
            o.as_ref().map(|s| s.len() + 1).unwrap_or(0)
        };
        str_bytes(&item.local_name)
            + str_bytes(&item.remote_name)
            + str_bytes(&item.comment)
            + str_bytes(&item.provider)
    };

    let first_needed = size_of::<NetResourceA>() + item_str_bytes(&items[0]);
    if cap < first_needed {
        std::ptr::write_unaligned(buf_size_ptr, first_needed as DWORD);
        return (WN_MORE_DATA, 0);
    }

    let mut count = 0usize;
    let mut total = 0usize;
    for item in items.iter().take(limit) {
        let add = size_of::<NetResourceA>() + item_str_bytes(item);
        if total + add > cap {
            break;
        }
        total += add;
        count += 1;
    }

    let mut str_off = count * size_of::<NetResourceA>();
    for (idx, item) in items.iter().take(count).enumerate() {
        let mut write_opt_a = |opt: &Option<String>| -> LPSTR {
            let Some(s) = opt else {
                return std::ptr::null_mut();
            };
            let ptr = buf.add(str_off);
            let raw = s.as_bytes();
            std::ptr::copy_nonoverlapping(raw.as_ptr(), ptr, raw.len());
            std::ptr::write_unaligned(ptr.add(raw.len()), 0);
            str_off += raw.len() + 1;
            ptr
        };

        let nr = NetResourceA {
            dw_scope: item.scope,
            dw_type: item.res_type,
            dw_display_type: item.display_type,
            dw_usage: item.usage,
            lp_local_name: write_opt_a(&item.local_name),
            lp_remote_name: write_opt_a(&item.remote_name),
            lp_comment: write_opt_a(&item.comment),
            lp_provider: write_opt_a(&item.provider),
        };
        std::ptr::write_unaligned(
            buf.add(idx * size_of::<NetResourceA>()) as *mut NetResourceA,
            nr,
        );
    }

    (WN_SUCCESS, count)
}

fn open_enum_impl(
    dw_scope: DWORD,
    dw_type: DWORD,
    dw_usage: DWORD,
    res_remote: Option<String>,
    res_provider: Option<String>,
    res_usage: Option<DWORD>,
) -> Result<HANDLE, DWORD> {
    let type_matches = |item_type: DWORD| -> bool {
        dw_type == RESOURCETYPE_ANY || item_type == RESOURCETYPE_ANY || item_type == dw_type
    };
    let usage_matches = |item_usage: DWORD| -> bool {
        dw_usage == 0 || (item_usage & dw_usage) != 0
    };

    let mut state = mpr_state().lock().unwrap();
    let mut items = Vec::new();

    match dw_scope {
        RESOURCE_CONNECTED => {
            for conn in state.active.values() {
                let item = connection_to_item(conn, RESOURCE_CONNECTED);
                if type_matches(item.res_type) {
                    items.push(item);
                }
            }
        }
        RESOURCE_REMEMBERED => {
            for conn in state.remembered.values() {
                let item = connection_to_item(conn, RESOURCE_REMEMBERED);
                if type_matches(item.res_type) {
                    items.push(item);
                }
            }
        }
        RESOURCE_GLOBALNET => {
            if let Some(ref prov) = res_provider {
                if !prov.is_empty() && !is_known_provider(prov) {
                    return Err(WN_BAD_PROVIDER);
                }
            }
            if let Some(u) = res_usage {
                if u != 0 && (u & RESOURCEUSAGE_CONTAINER) == 0 {
                    return Err(WN_NOT_CONTAINER);
                }
            }
            let has_container = res_remote.as_deref().is_some_and(|s| !s.is_empty())
                || res_provider.as_deref().is_some_and(|s| !s.is_empty());
            if !has_container {
                let provider_item = NetResourceItem {
                    scope: RESOURCE_GLOBALNET,
                    res_type: RESOURCETYPE_ANY,
                    display_type: RESOURCEDISPLAYTYPE_NETWORK,
                    usage: RESOURCEUSAGE_CONTAINER,
                    local_name: None,
                    remote_name: Some(DEFAULT_PROVIDER_NAME.to_string()),
                    comment: None,
                    provider: Some(DEFAULT_PROVIDER_NAME.to_string()),
                };
                if usage_matches(provider_item.usage) {
                    items.push(provider_item);
                }
            } else {
                for conn in state.active.values() {
                    let item = connection_to_item(conn, RESOURCE_GLOBALNET);
                    if type_matches(item.res_type) && usage_matches(item.usage) {
                        items.push(item);
                    }
                }
            }
        }
        RESOURCE_CONTEXT => {
            let root_item = NetResourceItem {
                scope: RESOURCE_GLOBALNET,
                res_type: RESOURCETYPE_ANY,
                display_type: RESOURCEDISPLAYTYPE_ROOT,
                usage: RESOURCEUSAGE_CONTAINER,
                local_name: None,
                remote_name: None,
                comment: Some(ENTIRE_NETWORK_NAME.to_string()),
                provider: None,
            };
            if usage_matches(root_item.usage) {
                items.push(root_item);
            }
            for conn in state.active.values() {
                let item = connection_to_item(conn, RESOURCE_CONTEXT);
                if type_matches(item.res_type) && usage_matches(item.usage) {
                    items.push(item);
                }
            }
        }
        _ => return Err(WN_BAD_VALUE),
    }

    let handle_val = state.next_enum_handle;
    state.next_enum_handle = state.next_enum_handle.wrapping_add(1).max(ENUM_HANDLE_BASE);
    state.enums.insert(handle_val, EnumHandleState { items, cursor: 0 });
    Ok(handle_val as HANDLE)
}

#[allow(clippy::too_many_arguments)]
fn add_connection_impl(
    res_type: DWORD,
    local_name: Option<String>,
    remote_name: Option<String>,
    comment: Option<String>,
    provider: Option<String>,
    user_name: Option<String>,
    flags: DWORD,
    count_uses: bool,
) -> Result<(Option<String>, String, std::sync::Arc<()>), DWORD> {
    if (flags & CONNECT_INTERACTIVE) != 0 {
        return Err(WN_BAD_NETNAME);
    }
    let remote = match remote_name {
        Some(s) if !s.is_empty() => s,
        _ => return Err(WN_BAD_NETNAME),
    };
    if let Some(ref p) = provider {
        if !p.is_empty() && !is_known_provider(p) {
            return Err(WN_BAD_PROVIDER);
        }
    }
    let local = local_name.filter(|s| !s.is_empty());
    let device_type = match local.as_deref() {
        Some(name) => Some(local_device_number(name).ok_or(WN_BAD_LOCALNAME)?.1),
        None => None,
    };
    let auto_redirect = local.is_none() && flags & CONNECT_REDIRECT != 0;
    // The built-in LANMAN provider resolves UNC resources only. In particular,
    // a deviceless request must not insert a bare drive key into the mapping table.
    let unc = UncPath::parse(&remote).ok_or(WN_BAD_NETNAME)?;
    if unc.share.is_none() && (auto_redirect || local.is_some()) {
        return Err(WN_BAD_NETNAME);
    }
    let effective_type = match res_type {
        RESOURCETYPE_ANY if !auto_redirect => device_type.unwrap_or(RESOURCETYPE_DISK),
        RESOURCETYPE_DISK | RESOURCETYPE_PRINT => res_type,
        _ if auto_redirect => return Err(WN_BAD_VALUE),
        _ => return Err(WN_BAD_DEV_TYPE),
    };
    if device_type.is_some_and(|kind| kind != effective_type) {
        return Err(WN_BAD_DEV_TYPE);
    }

    let mut state = mpr_state().lock().unwrap();
    let conflicts_with_profile = |key: &str| {
        state
            .remembered
            .get(key)
            .is_some_and(|saved| !saved.remote_name.eq_ignore_ascii_case(&remote))
    };
    let assigned_local = if let Some(loc) = local {
        let key = canonical_key(&loc);
        if state.active.contains_key(&key) {
            return Err(WN_ALREADY_CONNECTED);
        }
        if conflicts_with_profile(&key) {
            return Err(WN_DEVICE_ALREADY_REMEMBERED);
        }
        Some(key)
    } else if auto_redirect {
        if effective_type != RESOURCETYPE_DISK {
            return Err(WN_BAD_DEV_TYPE);
        }
        let mut chosen = None;
        for letter in (b'D'..=b'Z').rev() {
            let candidate = format!("{}:", letter as char);
            if !state.active.contains_key(&candidate) && !conflicts_with_profile(&candidate) {
                chosen = Some(candidate);
                break;
            }
        }
        match chosen {
            Some(c) => Some(c),
            None => return Err(WN_NO_MORE_DEVICES),
        }
    } else {
        None
    };

    let key = assigned_local
        .clone()
        .unwrap_or_else(|| canonical_key(&remote));
    let conn = NetConnection {
        lifetime: std::sync::Arc::new(()),
        local_name: assigned_local.clone(),
        remote_name: remote.clone(),
        comment: comment.unwrap_or_default(),
        provider: DEFAULT_PROVIDER_NAME.to_string(),
        user_name: user_name.filter(|s| !s.is_empty()),
        resource_type: effective_type,
        use_count: 1,
    };

    // NetUseAdd counts explicit deviceless connections. A second mapping
    // must not replace the existing user or overflow the reference count.
    if count_uses && assigned_local.is_none() {
        if let Some(existing) = state.active.get_mut(&key) {
            if existing.user_name.as_deref().map(str::to_lowercase)
                != conn.user_name.as_deref().map(str::to_lowercase)
            {
                return Err(1219); // ERROR_SESSION_CREDENTIAL_CONFLICT
            }
            if existing.resource_type != effective_type {
                return Err(WN_BAD_DEV_TYPE);
            }
            existing.use_count = existing.use_count.checked_add(1).ok_or(WN_OUT_OF_MEMORY)?;
            return Ok((assigned_local, remote, existing.lifetime.clone()));
        }
    }
    let lifetime = conn.lifetime.clone();
    state.active.insert(key.clone(), conn.clone());
    // A deviceless or explicitly temporary connection is never a profile entry.
    if assigned_local.is_some()
        && flags & (CONNECT_UPDATE_PROFILE | CONNECT_TEMPORARY) == CONNECT_UPDATE_PROFILE
    {
        state.remembered.insert(key, conn);
    }

    Ok((assigned_local, remote, lifetime))
}

fn cancel_connection_impl(name: &str, flags: DWORD) -> DWORD {
    if name.is_empty() {
        return WN_NOT_CONNECTED;
    }
    let key = canonical_key(name);
    let mut state = mpr_state().lock().unwrap();
    cancel_locked(&mut state, &key, flags)
}

fn cancel_locked(state: &mut MprState, key: &str, flags: DWORD) -> DWORD {
    let removed_active = state.active.remove(key).is_some();
    let removed_rem = if (flags & CONNECT_UPDATE_PROFILE) != 0 {
        state.remembered.remove(key).is_some()
    } else {
        false
    };
    if removed_active || removed_rem {
        WN_SUCCESS
    } else {
        WN_NOT_CONNECTED
    }
}

fn dialog_add(
    owner: HWND,
    local: &str,
    remote: &str,
    persist: bool,
    validate: impl FnOnce() -> bool,
) -> Result<std::sync::Arc<()>, DWORD> {
    let flags = if persist { CONNECT_UPDATE_PROFILE } else { CONNECT_TEMPORARY };
    notify::add_checked(
        owner,
        [0, RESOURCETYPE_DISK, 0, 0],
        Some(local.to_owned()),
        Some(remote.to_owned()),
        None, None, None, flags, validate,
    ).map(|(_, _, lifetime)| lifetime)
}

// The popup holds the original Arc for the duration of both NPS callbacks.
// A callback can unmap a letter and reuse it for the same UNC path.
fn dialog_cancel(
    local: &str,
    lifetime: &std::sync::Arc<()>,
    flags: DWORD,
    validate: impl FnOnce() -> bool,
) -> DWORD {
    let key = canonical_key(local);
    notify::cancel_checked(local, flags, FALSE, || {
        if !validate() {
            return WN_BAD_HANDLE;
        }
        let mut state = mpr_state().lock().unwrap();
        if !state.active.get(&key).is_some_and(|conn| {
            conn.resource_type == RESOURCETYPE_DISK
                && conn.use_count == 1
                && std::sync::Arc::ptr_eq(&conn.lifetime, lifetime)
        }) {
            return WN_NOT_CONNECTED;
        }
        cancel_locked(&mut state, &key, flags)
    })
}

// ---------------------------------------------------------------------------
// Exported WNet connection functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WNetAddConnectionA(
    lp_remote_name: LPCSTR,
    lp_password: LPCSTR,
    lp_local_name: LPCSTR,
) -> DWORD {
    let mut nr = NetResourceA {
        dw_scope: 0,
        dw_type: RESOURCETYPE_ANY,
        dw_display_type: 0,
        dw_usage: 0,
        lp_local_name: lp_local_name as LPSTR,
        lp_remote_name: lp_remote_name as LPSTR,
        lp_comment: std::ptr::null_mut(),
        lp_provider: std::ptr::null_mut(),
    };
    WNetUseConnectionA(
        std::ptr::null_mut(),
        &mut nr,
        lp_password,
        std::ptr::null(),
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn WNetAddConnectionW(
    lp_remote_name: LPCWSTR,
    lp_password: LPCWSTR,
    lp_local_name: LPCWSTR,
) -> DWORD {
    let mut nr = NetResourceW {
        dw_scope: 0,
        dw_type: RESOURCETYPE_ANY,
        dw_display_type: 0,
        dw_usage: 0,
        lp_local_name: lp_local_name as LPWSTR,
        lp_remote_name: lp_remote_name as LPWSTR,
        lp_comment: std::ptr::null_mut(),
        lp_provider: std::ptr::null_mut(),
    };
    WNetUseConnectionW(
        std::ptr::null_mut(),
        &mut nr,
        lp_password,
        std::ptr::null(),
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn WNetAddConnection2A(
    lp_net_resource: *mut NetResourceA,
    lp_password: LPCSTR,
    lp_user_name: LPCSTR,
    dw_flags: DWORD,
) -> DWORD {
    WNetUseConnectionA(
        std::ptr::null_mut(),
        lp_net_resource,
        lp_password,
        lp_user_name,
        dw_flags,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn WNetAddConnection2W(
    lp_net_resource: *mut NetResourceW,
    lp_password: LPCWSTR,
    lp_user_name: LPCWSTR,
    dw_flags: DWORD,
) -> DWORD {
    WNetUseConnectionW(
        std::ptr::null_mut(),
        lp_net_resource,
        lp_password,
        lp_user_name,
        dw_flags,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn WNetAddConnection3A(
    hwnd_owner: HWND,
    lp_net_resource: *mut NetResourceA,
    lp_password: LPCSTR,
    lp_user_name: LPCSTR,
    dw_flags: DWORD,
) -> DWORD {
    WNetUseConnectionA(
        hwnd_owner,
        lp_net_resource,
        lp_password,
        lp_user_name,
        dw_flags,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn WNetAddConnection3W(
    hwnd_owner: HWND,
    lp_net_resource: *mut NetResourceW,
    lp_password: LPCWSTR,
    lp_user_name: LPCWSTR,
    dw_flags: DWORD,
) -> DWORD {
    WNetUseConnectionW(
        hwnd_owner,
        lp_net_resource,
        lp_password,
        lp_user_name,
        dw_flags,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

// A missing access-name buffer is allowed. Once supplied it must have a
// nonzero capacity. Reject invalid or short outputs before changing either
// the active mappings or the remembered profile (Wine mpr/tests/mpr.c).
unsafe fn check_access_name(
    local: Option<&str>,
    remote: Option<&str>,
    flags: DWORD,
    buffer_size: *mut DWORD,
    units: fn(&str) -> usize,
) -> Result<(), DWORD> {
    if buffer_size.is_null() {
        return Err(WN_BAD_VALUE);
    }
    let capacity = std::ptr::read_unaligned(buffer_size);
    if capacity == 0 {
        return Err(WN_BAD_VALUE);
    }
    let needed = match local.filter(|s| !s.is_empty()) {
        Some(local) => units(device_spelling(local)) + 1,
        None if flags & CONNECT_REDIRECT != 0 => 3, // drive letter, colon and NUL
        None => units(remote.unwrap_or_default()) + 1,
    };
    if (capacity as usize) < needed {
        std::ptr::write_unaligned(buffer_size, needed as DWORD);
        return Err(WN_MORE_DATA);
    }
    Ok(())
}

pub unsafe extern "win64" fn WNetUseConnectionA(
    hwnd_owner: HWND,
    lp_net_resource: *mut NetResourceA,
    _lp_password: LPCSTR,
    lp_user_id: LPCSTR,
    dw_flags: DWORD,
    lp_access_name: LPSTR,
    lp_buffer_size: *mut DWORD,
    lp_result: *mut DWORD,
) -> DWORD {
    if lp_net_resource.is_null() {
        return finish_wnet(WN_BAD_VALUE);
    }
    let nr = std::ptr::read_unaligned(lp_net_resource);
    let local = read_ansi_opt(nr.lp_local_name);
    let remote = read_ansi_opt(nr.lp_remote_name);
    let comment = read_ansi_opt(nr.lp_comment);
    let provider = read_ansi_opt(nr.lp_provider);
    let user = read_ansi_opt(lp_user_id);

    if !lp_access_name.is_null() {
        if let Err(error) = check_access_name(
            local.as_deref(),
            remote.as_deref(),
            dw_flags,
            lp_buffer_size,
            str::len,
        ) {
            return finish_wnet(error);
        }
    }

    match notify::add(
        hwnd_owner,
        [nr.dw_scope, nr.dw_type, nr.dw_display_type, nr.dw_usage],
        local, remote, comment, provider, user, dw_flags,
    ) {
        Ok((assigned_local, remote_name)) => {
            if !lp_access_name.is_null() {
                let out = assigned_local.as_deref().unwrap_or(&remote_name);
                let status = write_ansi_sized(out, lp_access_name, lp_buffer_size);
                if status != WN_SUCCESS {
                    return finish_wnet(status);
                }
                if assigned_local.is_some() && !lp_result.is_null() {
                    std::ptr::write_unaligned(lp_result, CONNECT_LOCALDRIVE);
                }
            }
            WN_SUCCESS
        }
        Err(e) => finish_wnet(e),
    }
}

pub unsafe extern "win64" fn WNetUseConnectionW(
    hwnd_owner: HWND,
    lp_net_resource: *mut NetResourceW,
    _lp_password: LPCWSTR,
    lp_user_id: LPCWSTR,
    dw_flags: DWORD,
    lp_access_name: LPWSTR,
    lp_buffer_size: *mut DWORD,
    lp_result: *mut DWORD,
) -> DWORD {
    if lp_net_resource.is_null() {
        return finish_wnet(WN_BAD_VALUE);
    }
    let nr = std::ptr::read_unaligned(lp_net_resource);
    let local = read_wide_opt(nr.lp_local_name);
    let remote = read_wide_opt(nr.lp_remote_name);
    let comment = read_wide_opt(nr.lp_comment);
    let provider = read_wide_opt(nr.lp_provider);
    let user = read_wide_opt(lp_user_id);

    if !lp_access_name.is_null() {
        if let Err(error) = check_access_name(
            local.as_deref(),
            remote.as_deref(),
            dw_flags,
            lp_buffer_size,
            |s| s.encode_utf16().count(),
        ) {
            return finish_wnet(error);
        }
    }

    match notify::add(
        hwnd_owner,
        [nr.dw_scope, nr.dw_type, nr.dw_display_type, nr.dw_usage],
        local, remote, comment, provider, user, dw_flags,
    ) {
        Ok((assigned_local, remote_name)) => {
            if !lp_access_name.is_null() {
                let out = assigned_local.as_deref().unwrap_or(&remote_name);
                let status = write_wide_sized(out, lp_access_name, lp_buffer_size);
                if status != WN_SUCCESS {
                    return finish_wnet(status);
                }
                if assigned_local.is_some() && !lp_result.is_null() {
                    std::ptr::write_unaligned(lp_result, CONNECT_LOCALDRIVE);
                }
            }
            WN_SUCCESS
        }
        Err(e) => finish_wnet(e),
    }
}

pub unsafe extern "win64" fn WNetCancelConnectionA(lp_name: LPCSTR, f_force: BOOL) -> DWORD {
    WNetCancelConnection2A(lp_name, 0, f_force)
}

pub unsafe extern "win64" fn WNetCancelConnectionW(lp_name: LPCWSTR, f_force: BOOL) -> DWORD {
    WNetCancelConnection2W(lp_name, 0, f_force)
}

pub unsafe extern "win64" fn WNetCancelConnection2A(
    lp_name: LPCSTR,
    dw_flags: DWORD,
    _f_force: BOOL,
) -> DWORD {
    let Some(name) = read_ansi_opt(lp_name) else {
        return finish_wnet(WN_NOT_CONNECTED);
    };
    finish_wnet(notify::cancel(&name, dw_flags, _f_force))
}

pub unsafe extern "win64" fn WNetCancelConnection2W(
    lp_name: LPCWSTR,
    dw_flags: DWORD,
    _f_force: BOOL,
) -> DWORD {
    let Some(name) = read_wide_opt(lp_name) else {
        return finish_wnet(WN_NOT_CONNECTED);
    };
    finish_wnet(notify::cancel(&name, dw_flags, _f_force))
}

pub unsafe extern "win64" fn WNetClearConnections(_hwnd_owner: HWND) -> DWORD {
    mpr_state().lock().unwrap().active.clear();
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetRestoreConnectionA(
    hwnd_owner: HWND,
    lpsz_device: LPCSTR,
) -> DWORD {
    metadata::restore_connection_ansi(hwnd_owner, lpsz_device)
}

pub unsafe extern "win64" fn WNetRestoreConnectionW(
    hwnd_owner: HWND,
    lpsz_device: LPCWSTR,
) -> DWORD {
    metadata::restore_connection_wide(hwnd_owner, lpsz_device)
}

pub unsafe extern "win64" fn WNetSetConnectionA(
    _lp_name: LPCSTR,
    _dw_property: DWORD,
    _pv_value: LPVOID,
) -> DWORD {
    finish_wnet(WN_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn WNetSetConnectionW(
    _lp_name: LPCWSTR,
    _dw_property: DWORD,
    _pv_value: LPVOID,
) -> DWORD {
    finish_wnet(WN_NOT_SUPPORTED)
}

// ---------------------------------------------------------------------------
// Connection & universal name queries
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WNetGetConnectionA(
    lp_local_name: LPCSTR,
    lp_remote_name: LPSTR,
    lpn_length: *mut DWORD,
) -> DWORD {
    if lp_local_name.is_null() || lpn_length.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = std::ptr::read_unaligned(lpn_length);
    if lp_remote_name.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    let local = read_ansi_opt(lp_local_name).unwrap_or_default();
    match remote_for_device(&local) {
        Ok(remote) => finish_wnet(write_ansi_sized(&remote, lp_remote_name, lpn_length)),
        Err(error) => finish_wnet(error),
    }
}

pub unsafe extern "win64" fn WNetGetConnectionW(
    lp_local_name: LPCWSTR,
    lp_remote_name: LPWSTR,
    lpn_length: *mut DWORD,
) -> DWORD {
    if lp_local_name.is_null() || lpn_length.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = std::ptr::read_unaligned(lpn_length);
    if lp_remote_name.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    let local = read_wide_opt(lp_local_name).unwrap_or_default();
    match remote_for_device(&local) {
        Ok(remote) => finish_wnet(write_wide_sized(&remote, lp_remote_name, lpn_length)),
        Err(error) => finish_wnet(error),
    }
}

// The Win32 A signature comes from microsoft/winfile src/mpr.h. Wine's
// WNetGetDirectoryType16 (dlls/user.exe16/network.c) distinguishes normal
// and remote directories. Consult the current local MPR mappings on each call,
// so there is no cached drive information for bFlushCache to invalidate.
fn directory_type(name: &str) -> Result<DWORD, DWORD> {
    let normalized = name.replace('/', "\\");
    let path = normalized.as_str();
    let drive_path = if let Some(local) = path
        .strip_prefix(r"\\?\")
        .filter(|p| p.get(..2).is_some_and(is_valid_drive_device))
    {
        local
    } else if path.starts_with(r"\\") {
        return UncPath::parse(path)
            .and_then(|unc| unc.share)
            .map(|_| WNDT_NETWORK)
            .ok_or(WN_NO_NET_OR_BAD_PATH);
    } else {
        path
    };
    let Some(drive) = drive_path.get(..2).filter(|s| is_valid_drive_device(s)) else {
        return Err(WN_BAD_LOCALNAME);
    };
    if !drive_path[2..].starts_with('\\') {
        return Err(WN_BAD_LOCALNAME);
    }
    let state = mpr_state().lock().unwrap();
    Ok(match state.active.get(&canonical_key(drive)) {
        Some(conn) if conn.resource_type == RESOURCETYPE_DISK => WNDT_NETWORK,
        _ => WNDT_NORMAL,
    })
}

pub unsafe extern "win64" fn WNetGetDirectoryTypeA(
    name: LPSTR,
    out: *mut DWORD,
    _flush_cache: BOOL,
) -> DWORD {
    if name.is_null() || out.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    match directory_type(&read_ansi_opt(name).unwrap_or_default()) {
        Ok(kind) => {
            std::ptr::write_unaligned(out, kind);
            WN_SUCCESS
        }
        Err(error) => finish_wnet(error),
    }
}

pub unsafe extern "win64" fn WNetGetUniversalNameA(
    lp_local_path: LPCSTR,
    dw_info_level: DWORD,
    lp_buffer: LPVOID,
    lp_buffer_size: *mut DWORD,
) -> DWORD {
    if lp_local_path.is_null() || lp_buffer_size.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = std::ptr::read_unaligned(lp_buffer_size) as usize;
    if lp_buffer.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    if dw_info_level != UNIVERSAL_NAME_INFO_LEVEL && dw_info_level != REMOTE_NAME_INFO_LEVEL {
        return finish_wnet(WN_BAD_LEVEL);
    }
    let local_path = read_ansi_opt(lp_local_path).unwrap_or_default();
    let (univ, conn, rem) = match resolve_universal_parts(&local_path) {
        Ok(parts) => parts,
        Err(e) => return finish_wnet(e),
    };

    let base = lp_buffer as *mut u8;
    match dw_info_level {
        UNIVERSAL_NAME_INFO_LEVEL => {
            let needed = size_of::<UniversalNameInfoA>() + univ.len() + 1;
            if cap < needed || lp_buffer.is_null() {
                std::ptr::write_unaligned(lp_buffer_size, needed as DWORD);
                return finish_wnet(WN_MORE_DATA);
            }
            let str_ptr = base.add(size_of::<UniversalNameInfoA>());
            std::ptr::copy_nonoverlapping(univ.as_ptr(), str_ptr, univ.len());
            std::ptr::write_unaligned(str_ptr.add(univ.len()), 0);
            std::ptr::write_unaligned(
                lp_buffer as *mut UniversalNameInfoA,
                UniversalNameInfoA {
                    lp_universal_name: str_ptr,
                },
            );
            WN_NO_ERROR
        }
        REMOTE_NAME_INFO_LEVEL => {
            let needed =
                size_of::<RemoteNameInfoA>() + univ.len() + 1 + conn.len() + 1 + rem.len() + 1;
            if cap < needed || lp_buffer.is_null() {
                std::ptr::write_unaligned(lp_buffer_size, needed as DWORD);
                return finish_wnet(WN_MORE_DATA);
            }
            let mut off = size_of::<RemoteNameInfoA>();
            let p_univ = base.add(off);
            std::ptr::copy_nonoverlapping(univ.as_ptr(), p_univ, univ.len());
            std::ptr::write_unaligned(p_univ.add(univ.len()), 0);
            off += univ.len() + 1;

            let p_conn = base.add(off);
            std::ptr::copy_nonoverlapping(conn.as_ptr(), p_conn, conn.len());
            std::ptr::write_unaligned(p_conn.add(conn.len()), 0);
            off += conn.len() + 1;

            let p_rem = base.add(off);
            std::ptr::copy_nonoverlapping(rem.as_ptr(), p_rem, rem.len());
            std::ptr::write_unaligned(p_rem.add(rem.len()), 0);

            std::ptr::write_unaligned(
                lp_buffer as *mut RemoteNameInfoA,
                RemoteNameInfoA {
                    lp_universal_name: p_univ,
                    lp_connection_name: p_conn,
                    lp_remaining_path: p_rem,
                },
            );
            WN_NO_ERROR
        }
        _ => finish_wnet(WN_BAD_LEVEL),
    }
}

pub unsafe extern "win64" fn WNetGetUniversalNameW(
    lp_local_path: LPCWSTR,
    dw_info_level: DWORD,
    lp_buffer: LPVOID,
    lp_buffer_size: *mut DWORD,
) -> DWORD {
    if lp_local_path.is_null() || lp_buffer_size.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cap = std::ptr::read_unaligned(lp_buffer_size) as usize;
    if lp_buffer.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    if dw_info_level != UNIVERSAL_NAME_INFO_LEVEL && dw_info_level != REMOTE_NAME_INFO_LEVEL {
        return finish_wnet(WN_BAD_LEVEL);
    }
    let local_path = read_wide_opt(lp_local_path).unwrap_or_default();
    let (univ, conn, rem) = match resolve_universal_parts(&local_path) {
        Ok(parts) => parts,
        Err(e) => return finish_wnet(e),
    };

    let univ_u16: Vec<u16> = univ.encode_utf16().chain(std::iter::once(0)).collect();
    let conn_u16: Vec<u16> = conn.encode_utf16().chain(std::iter::once(0)).collect();
    let rem_u16: Vec<u16> = rem.encode_utf16().chain(std::iter::once(0)).collect();
    let base = lp_buffer as *mut u8;

    match dw_info_level {
        UNIVERSAL_NAME_INFO_LEVEL => {
            let needed = size_of::<UniversalNameInfoW>() + univ_u16.len() * size_of::<u16>();
            if cap < needed || lp_buffer.is_null() {
                std::ptr::write_unaligned(lp_buffer_size, needed as DWORD);
                return finish_wnet(WN_MORE_DATA);
            }
            let str_ptr = base.add(size_of::<UniversalNameInfoW>()) as LPWSTR;
            for (i, &u) in univ_u16.iter().enumerate() {
                std::ptr::write_unaligned(str_ptr.add(i), u);
            }
            std::ptr::write_unaligned(
                lp_buffer as *mut UniversalNameInfoW,
                UniversalNameInfoW {
                    lp_universal_name: str_ptr,
                },
            );
            WN_NO_ERROR
        }
        REMOTE_NAME_INFO_LEVEL => {
            let needed = size_of::<RemoteNameInfoW>()
                + (univ_u16.len() + conn_u16.len() + rem_u16.len()) * size_of::<u16>();
            if cap < needed || lp_buffer.is_null() {
                std::ptr::write_unaligned(lp_buffer_size, needed as DWORD);
                return finish_wnet(WN_MORE_DATA);
            }
            let mut off = size_of::<RemoteNameInfoW>();
            let p_univ = base.add(off) as LPWSTR;
            for (i, &u) in univ_u16.iter().enumerate() {
                std::ptr::write_unaligned(p_univ.add(i), u);
            }
            off += univ_u16.len() * size_of::<u16>();

            let p_conn = base.add(off) as LPWSTR;
            for (i, &u) in conn_u16.iter().enumerate() {
                std::ptr::write_unaligned(p_conn.add(i), u);
            }
            off += conn_u16.len() * size_of::<u16>();

            let p_rem = base.add(off) as LPWSTR;
            for (i, &u) in rem_u16.iter().enumerate() {
                std::ptr::write_unaligned(p_rem.add(i), u);
            }

            std::ptr::write_unaligned(
                lp_buffer as *mut RemoteNameInfoW,
                RemoteNameInfoW {
                    lp_universal_name: p_univ,
                    lp_connection_name: p_conn,
                    lp_remaining_path: p_rem,
                },
            );
            WN_NO_ERROR
        }
        _ => finish_wnet(WN_BAD_LEVEL),
    }
}

// ---------------------------------------------------------------------------
// Network enumeration
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WNetOpenEnumA(
    dw_scope: DWORD,
    dw_type: DWORD,
    dw_usage: DWORD,
    lp_net_resource: *mut NetResourceA,
    lph_enum: *mut HANDLE,
) -> DWORD {
    if lph_enum.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    std::ptr::write_unaligned(lph_enum, std::ptr::null_mut());
    let (remote, provider, usage) = if lp_net_resource.is_null() {
        (None, None, None)
    } else {
        let nr = std::ptr::read_unaligned(lp_net_resource);
        (
            read_ansi_opt(nr.lp_remote_name),
            read_ansi_opt(nr.lp_provider),
            Some(nr.dw_usage),
        )
    };
    match open_enum_impl(dw_scope, dw_type, dw_usage, remote, provider, usage) {
        Ok(h) => {
            std::ptr::write_unaligned(lph_enum, h);
            WN_SUCCESS
        }
        Err(e) => finish_wnet(e),
    }
}

pub unsafe extern "win64" fn WNetOpenEnumW(
    dw_scope: DWORD,
    dw_type: DWORD,
    dw_usage: DWORD,
    lp_net_resource: *mut NetResourceW,
    lph_enum: *mut HANDLE,
) -> DWORD {
    if lph_enum.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    std::ptr::write_unaligned(lph_enum, std::ptr::null_mut());
    let (remote, provider, usage) = if lp_net_resource.is_null() {
        (None, None, None)
    } else {
        let nr = std::ptr::read_unaligned(lp_net_resource);
        (
            read_wide_opt(nr.lp_remote_name),
            read_wide_opt(nr.lp_provider),
            Some(nr.dw_usage),
        )
    };
    match open_enum_impl(dw_scope, dw_type, dw_usage, remote, provider, usage) {
        Ok(h) => {
            std::ptr::write_unaligned(lph_enum, h);
            WN_SUCCESS
        }
        Err(e) => finish_wnet(e),
    }
}

pub unsafe extern "win64" fn WNetEnumResourceA(
    h_enum: HANDLE,
    lpc_count: *mut DWORD,
    lp_buffer: LPVOID,
    lp_buffer_size: *mut DWORD,
) -> DWORD {
    if h_enum.is_null() {
        return finish_wnet(WN_BAD_HANDLE);
    }
    if lpc_count.is_null() || lp_buffer_size.is_null() || lp_buffer.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let requested = std::ptr::read_unaligned(lpc_count);
    let mut state = mpr_state().lock().unwrap();
    let Some(en) = state.enums.get_mut(&(h_enum as usize)) else {
        return finish_wnet(WN_BAD_HANDLE);
    };
    if en.cursor >= en.items.len() {
        std::ptr::write_unaligned(lpc_count, 0);
        return finish_wnet(WN_NO_MORE_ENTRIES);
    }
    let (status, emitted) = pack_enum_items_a(
        &en.items[en.cursor..],
        requested,
        lp_buffer as *mut u8,
        lp_buffer_size,
    );
    if status == WN_SUCCESS {
        en.cursor += emitted;
        std::ptr::write_unaligned(lpc_count, emitted as DWORD);
    } else {
        std::ptr::write_unaligned(lpc_count, 0);
    }
    finish_wnet(status)
}

pub unsafe extern "win64" fn WNetEnumResourceW(
    h_enum: HANDLE,
    lpc_count: *mut DWORD,
    lp_buffer: LPVOID,
    lp_buffer_size: *mut DWORD,
) -> DWORD {
    if h_enum.is_null() {
        return finish_wnet(WN_BAD_HANDLE);
    }
    if lpc_count.is_null() || lp_buffer_size.is_null() || lp_buffer.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let requested = std::ptr::read_unaligned(lpc_count);
    let mut state = mpr_state().lock().unwrap();
    let Some(en) = state.enums.get_mut(&(h_enum as usize)) else {
        return finish_wnet(WN_BAD_HANDLE);
    };
    if en.cursor >= en.items.len() {
        std::ptr::write_unaligned(lpc_count, 0);
        return finish_wnet(WN_NO_MORE_ENTRIES);
    }
    let (status, emitted) = pack_enum_items_w(
        &en.items[en.cursor..],
        requested,
        lp_buffer as *mut u8,
        lp_buffer_size,
    );
    if status == WN_SUCCESS {
        en.cursor += emitted;
        std::ptr::write_unaligned(lpc_count, emitted as DWORD);
    } else {
        std::ptr::write_unaligned(lpc_count, 0);
    }
    finish_wnet(status)
}

pub unsafe extern "win64" fn WNetCloseEnum(h_enum: HANDLE) -> DWORD {
    if h_enum.is_null() {
        return finish_wnet(WN_BAD_HANDLE);
    }
    let removed = mpr_state().lock().unwrap().enums.remove(&(h_enum as usize)).is_some();
    if removed {
        WN_SUCCESS
    } else {
        finish_wnet(WN_BAD_HANDLE)
    }
}

// ---------------------------------------------------------------------------
// User, error, provider, capabilities, and resource info
// ---------------------------------------------------------------------------

fn resolve_user_for_name(name: Option<&str>) -> String {
    if let Some(n) = name {
        if !n.is_empty() {
            let key = canonical_key(n);
            let state = mpr_state().lock().unwrap();
            if let Some(conn) = state.active.get(&key) {
                if let Some(ref u) = conn.user_name {
                    return u.clone();
                }
            }
        }
    }
    current_posix_username()
}

pub unsafe extern "win64" fn WNetGetUserA(
    lp_name: LPCSTR,
    lp_user_name: LPSTR,
    lpn_length: *mut DWORD,
) -> DWORD {
    if lpn_length.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let name = read_ansi_opt(lp_name);
    let user = resolve_user_for_name(name.as_deref());
    finish_wnet(write_ansi_sized(&user, lp_user_name, lpn_length))
}

pub unsafe extern "win64" fn WNetGetUserW(
    lp_name: LPCWSTR,
    lp_user_name: LPWSTR,
    lpn_length: *mut DWORD,
) -> DWORD {
    if lpn_length.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let name = read_wide_opt(lp_name);
    let user = resolve_user_for_name(name.as_deref());
    finish_wnet(write_wide_sized(&user, lp_user_name, lpn_length))
}

pub unsafe extern "win64" fn WNetSetLastErrorA(
    err: DWORD,
    lp_error: LPCSTR,
    lp_providers: LPCSTR,
) {
    let desc = read_ansi_opt(lp_error).unwrap_or_default();
    let prov = read_ansi_opt(lp_providers).unwrap_or_default();
    LAST_WNET_ERROR.with(|slot| {
        *slot.borrow_mut() = ExtendedError {
            code: err,
            description: desc,
            provider: prov,
        };
    });
}

pub unsafe extern "win64" fn WNetSetLastErrorW(
    err: DWORD,
    lp_error: LPCWSTR,
    lp_providers: LPCWSTR,
) {
    let desc = read_wide_opt(lp_error).unwrap_or_default();
    let prov = read_wide_opt(lp_providers).unwrap_or_default();
    LAST_WNET_ERROR.with(|slot| {
        *slot.borrow_mut() = ExtendedError {
            code: err,
            description: desc,
            provider: prov,
        };
    });
}

pub unsafe extern "win64" fn WNetGetLastErrorA(
    lp_error: *mut DWORD,
    lp_error_buf: LPSTR,
    n_error_buf_size: DWORD,
    lp_name_buf: LPSTR,
    n_name_buf_size: DWORD,
) -> DWORD {
    if lp_error.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    if (lp_error_buf.is_null() && n_error_buf_size > 0)
        || (lp_name_buf.is_null() && n_name_buf_size > 0)
    {
        return finish_wnet(WN_BAD_POINTER);
    }
    let err = LAST_WNET_ERROR.with(|slot| slot.borrow().clone());
    std::ptr::write_unaligned(lp_error, err.code);
    write_ansi_trunc(&err.description, lp_error_buf, n_error_buf_size);
    write_ansi_trunc(&err.provider, lp_name_buf, n_name_buf_size);
    WN_NO_ERROR
}

pub unsafe extern "win64" fn WNetGetLastErrorW(
    lp_error: *mut DWORD,
    lp_error_buf: LPWSTR,
    n_error_buf_size: DWORD,
    lp_name_buf: LPWSTR,
    n_name_buf_size: DWORD,
) -> DWORD {
    if lp_error.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    if (lp_error_buf.is_null() && n_error_buf_size > 0)
        || (lp_name_buf.is_null() && n_name_buf_size > 0)
    {
        return finish_wnet(WN_BAD_POINTER);
    }
    let err = LAST_WNET_ERROR.with(|slot| slot.borrow().clone());
    std::ptr::write_unaligned(lp_error, err.code);
    write_wide_trunc(&err.description, lp_error_buf, n_error_buf_size);
    write_wide_trunc(&err.provider, lp_name_buf, n_name_buf_size);
    WN_NO_ERROR
}

pub extern "win64" fn WNetGetCapabilities(n_index: DWORD) -> DWORD {
    match n_index {
        WNNC_SPEC_VERSION => WNNC_SPEC_VERSION51,
        WNNC_NET_TYPE => WNNC_NET_LANMAN,
        WNNC_DRIVER_VERSION => 0x0001_0000,
        WNNC_USER => WNNC_USR_GETUSER,
        WNNC_CONNECTION => {
            WNNC_CON_ADDCONNECTION
                | WNNC_CON_CANCELCONNECTION
                | WNNC_CON_GETCONNECTIONS
                | WNNC_CON_ADDCONNECTION3
                | WNNC_CON_GETPERFORMANCE
        }
        WNNC_DIALOG => WNNC_DLG_PROPERTYDIALOG | WNNC_DLG_GETRESOURCEPARENT | WNNC_DLG_GETRESOURCEINFORMATION,
        WNNC_ADMIN => WNNC_ADM_GETDIRECTORYTYPE,
        WNNC_ENUMERATION => WNNC_ENUM_GLOBAL | WNNC_ENUM_LOCAL | WNNC_ENUM_CONTEXT,
        WNNC_START => WNNC_WAIT_FOR_START,
        _ => 0,
    }
}

pub extern "win64" fn WNetGetCaps(n_index: DWORD) -> DWORD {
    WNetGetCapabilities(n_index)
}

pub unsafe extern "win64" fn WNetGetProviderNameA(
    dw_net_type: DWORD,
    lp_provider_name: LPSTR,
    lp_buffer_size: *mut DWORD,
) -> DWORD {
    if lp_provider_name.is_null() || lp_buffer_size.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    if (dw_net_type >> 16) != (WNNC_NET_LANMAN >> 16) {
        return finish_wnet(WN_NO_NETWORK);
    }
    finish_wnet(write_ansi_sized(
        DEFAULT_PROVIDER_NAME,
        lp_provider_name,
        lp_buffer_size,
    ))
}

pub unsafe extern "win64" fn WNetGetProviderNameW(
    dw_net_type: DWORD,
    lp_provider_name: LPWSTR,
    lp_buffer_size: *mut DWORD,
) -> DWORD {
    if lp_provider_name.is_null() || lp_buffer_size.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    if (dw_net_type >> 16) != (WNNC_NET_LANMAN >> 16) {
        return finish_wnet(WN_NO_NETWORK);
    }
    finish_wnet(write_wide_sized(
        DEFAULT_PROVIDER_NAME,
        lp_provider_name,
        lp_buffer_size,
    ))
}

pub unsafe extern "win64" fn WNetGetNetworkInformationA(
    lp_provider: LPCSTR,
    lp_net_info_struct: *mut NetInfoStruct,
) -> DWORD {
    if lp_provider.is_null() || lp_net_info_struct.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cb = std::ptr::read_unaligned(lp_net_info_struct as *const DWORD);
    if (cb as usize) < size_of::<NetInfoStruct>() {
        return finish_wnet(WN_BAD_VALUE);
    }
    let provider = read_ansi_opt(lp_provider).unwrap_or_default();
    if !is_known_provider(&provider) {
        return finish_wnet(WN_BAD_PROVIDER);
    }
    std::ptr::write_unaligned(
        lp_net_info_struct,
        NetInfoStruct {
            cb_structure: size_of::<NetInfoStruct>() as DWORD,
            dw_provider_version: WNNC_SPEC_VERSION51,
            dw_status: WN_NO_ERROR,
            dw_characteristics: 0,
            dw_handle: 0,
            w_net_type: (WNNC_NET_LANMAN >> 16) as WORD,
            dw_printers: u32::MAX,
            dw_drives: u32::MAX,
        },
    );
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetGetNetworkInformationW(
    lp_provider: LPCWSTR,
    lp_net_info_struct: *mut NetInfoStruct,
) -> DWORD {
    if lp_provider.is_null() || lp_net_info_struct.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let cb = std::ptr::read_unaligned(lp_net_info_struct as *const DWORD);
    if (cb as usize) < size_of::<NetInfoStruct>() {
        return finish_wnet(WN_BAD_VALUE);
    }
    let provider = read_wide_opt(lp_provider).unwrap_or_default();
    if !is_known_provider(&provider) {
        return finish_wnet(WN_BAD_PROVIDER);
    }
    std::ptr::write_unaligned(
        lp_net_info_struct,
        NetInfoStruct {
            cb_structure: size_of::<NetInfoStruct>() as DWORD,
            dw_provider_version: WNNC_SPEC_VERSION51,
            dw_status: WN_NO_ERROR,
            dw_characteristics: 0,
            dw_handle: 0,
            w_net_type: (WNNC_NET_LANMAN >> 16) as WORD,
            dw_printers: u32::MAX,
            dw_drives: u32::MAX,
        },
    );
    WN_SUCCESS
}

// WNetGetResourceInformation splits a remote path at the share. The virtual
// provider already recognizes UNC disk names. Prefer the exact spelling and
// resource type of an active mapping, including a mapped printer.
struct ResourceDescription {
    name: String,
    system: String,
    resource_type: DWORD,
    display_type: DWORD,
    usage: DWORD,
}

fn describe_resource(
    remote: Option<String>,
    provider: Option<String>,
    requested_type: DWORD,
) -> Result<ResourceDescription, DWORD> {
    if provider
        .as_deref()
        .is_some_and(|p| !p.is_empty() && !is_known_provider(p))
    {
        return Err(WN_BAD_PROVIDER);
    }
    if !matches!(
        requested_type,
        RESOURCETYPE_ANY | RESOURCETYPE_DISK | RESOURCETYPE_PRINT
    ) {
        return Err(WN_BAD_DEV_TYPE);
    }
    let unc = remote
        .as_deref()
        .and_then(UncPath::parse)
        .ok_or(WN_BAD_NETNAME)?;
    let Some((mut name, system)) = unc.share_parts() else {
        return Ok(ResourceDescription {
            name: format!(r"\\{}", unc.server),
            system: String::new(),
            resource_type: RESOURCETYPE_ANY,
            display_type: RESOURCEDISPLAYTYPE_SERVER,
            usage: RESOURCEUSAGE_CONTAINER,
        });
    };
    let mut resource_type = RESOURCETYPE_DISK;
    {
        let state = mpr_state().lock().unwrap();
        if let Some(mapped) = state
            .active
            .values()
            .find(|c| c.remote_name.eq_ignore_ascii_case(&name))
        {
            name.clone_from(&mapped.remote_name);
            resource_type = mapped.resource_type;
        }
    }
    if requested_type != RESOURCETYPE_ANY && requested_type != resource_type {
        return Err(WN_BAD_DEV_TYPE);
    }
    Ok(ResourceDescription {
        name,
        system,
        resource_type,
        display_type: RESOURCEDISPLAYTYPE_SHARE,
        usage: RESOURCEUSAGE_CONNECTABLE,
    })
}

fn resource_parent(
    remote: Option<String>,
    provider: Option<String>,
    resource_type: DWORD,
) -> Result<NetResourceItem, DWORD> {
    if !provider.as_deref().is_some_and(is_known_provider) {
        return Err(WN_BAD_PROVIDER);
    }
    let info = describe_resource(remote, provider, resource_type)?;
    let (remote_name, display_type) = if info.display_type == RESOURCEDISPLAYTYPE_SERVER {
        (None, RESOURCEDISPLAYTYPE_NETWORK)
    } else {
        let (server, _) = info.name.rsplit_once('\\').ok_or(WN_BAD_NETNAME)?;
        (Some(server.to_string()), RESOURCEDISPLAYTYPE_SERVER)
    };
    Ok(NetResourceItem {
        scope: 0,
        res_type: RESOURCETYPE_ANY,
        display_type,
        usage: RESOURCEUSAGE_CONTAINER,
        local_name: None,
        remote_name,
        comment: None,
        provider: Some(DEFAULT_PROVIDER_NAME.to_string()),
    })
}

pub unsafe extern "win64" fn WNetGetResourceInformationA(
    lp_net_resource: *mut NetResourceA,
    lp_buffer: LPVOID,
    lpcb_buffer: *mut DWORD,
    lplp_system: *mut LPSTR,
) -> DWORD {
    if lp_net_resource.is_null() || lp_buffer.is_null() || lpcb_buffer.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let nr = std::ptr::read_unaligned(lp_net_resource);
    let info = match describe_resource(
        read_ansi_opt(nr.lp_remote_name),
        read_ansi_opt(nr.lp_provider),
        nr.dw_type,
    ) {
        Ok(info) => info,
        Err(error) => return finish_wnet(error),
    };
    let conn = info.name;
    let rem = info.system;
    let needed = size_of::<NetResourceA>()
        + conn.len()
        + 1
        + DEFAULT_PROVIDER_NAME.len()
        + 1
        + if rem.is_empty() { 0 } else { rem.len() + 1 };
    let cap = std::ptr::read_unaligned(lpcb_buffer) as usize;
    if cap < needed {
        std::ptr::write_unaligned(lpcb_buffer, needed as DWORD);
        return finish_wnet(WN_MORE_DATA);
    }
    let base = lp_buffer as *mut u8;
    let mut off = size_of::<NetResourceA>();
    let p_remote = base.add(off);
    std::ptr::copy_nonoverlapping(conn.as_ptr(), p_remote, conn.len());
    std::ptr::write_unaligned(p_remote.add(conn.len()), 0);
    off += conn.len() + 1;

    let p_prov = base.add(off);
    std::ptr::copy_nonoverlapping(
        DEFAULT_PROVIDER_NAME.as_ptr(),
        p_prov,
        DEFAULT_PROVIDER_NAME.len(),
    );
    std::ptr::write_unaligned(p_prov.add(DEFAULT_PROVIDER_NAME.len()), 0);
    off += DEFAULT_PROVIDER_NAME.len() + 1;

    if !lplp_system.is_null() {
        if rem.is_empty() {
            std::ptr::write_unaligned(lplp_system, std::ptr::null_mut());
        } else {
            let p_sys = base.add(off);
            std::ptr::copy_nonoverlapping(rem.as_ptr(), p_sys, rem.len());
            std::ptr::write_unaligned(p_sys.add(rem.len()), 0);
            std::ptr::write_unaligned(lplp_system, p_sys);
        }
    }

    std::ptr::write_unaligned(
        lp_buffer as *mut NetResourceA,
        NetResourceA {
            dw_scope: 0,
            dw_type: info.resource_type,
            dw_display_type: info.display_type,
            dw_usage: info.usage,
            lp_local_name: std::ptr::null_mut(),
            lp_remote_name: p_remote,
            lp_comment: std::ptr::null_mut(),
            lp_provider: p_prov,
        },
    );
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetGetResourceInformationW(
    lp_net_resource: *mut NetResourceW,
    lp_buffer: LPVOID,
    lpcb_buffer: *mut DWORD,
    lplp_system: *mut LPWSTR,
) -> DWORD {
    if lp_net_resource.is_null() || lp_buffer.is_null() || lpcb_buffer.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let nr = std::ptr::read_unaligned(lp_net_resource);
    let info = match describe_resource(
        read_wide_opt(nr.lp_remote_name),
        read_wide_opt(nr.lp_provider),
        nr.dw_type,
    ) {
        Ok(info) => info,
        Err(error) => return finish_wnet(error),
    };
    let conn = info.name;
    let rem = info.system;
    let conn_u16: Vec<u16> = conn.encode_utf16().chain(std::iter::once(0)).collect();
    let prov_u16: Vec<u16> = DEFAULT_PROVIDER_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let rem_u16: Vec<u16> = if rem.is_empty() {
        Vec::new()
    } else {
        rem.encode_utf16().chain(std::iter::once(0)).collect()
    };
    let needed = size_of::<NetResourceW>()
        + (conn_u16.len() + prov_u16.len() + rem_u16.len()) * size_of::<u16>();
    let cap = std::ptr::read_unaligned(lpcb_buffer) as usize;
    if cap < needed {
        std::ptr::write_unaligned(lpcb_buffer, needed as DWORD);
        return finish_wnet(WN_MORE_DATA);
    }
    let base = lp_buffer as *mut u8;
    let mut off = size_of::<NetResourceW>();
    let p_remote = base.add(off) as LPWSTR;
    for (i, &u) in conn_u16.iter().enumerate() {
        std::ptr::write_unaligned(p_remote.add(i), u);
    }
    off += conn_u16.len() * size_of::<u16>();

    let p_prov = base.add(off) as LPWSTR;
    for (i, &u) in prov_u16.iter().enumerate() {
        std::ptr::write_unaligned(p_prov.add(i), u);
    }
    off += prov_u16.len() * size_of::<u16>();

    if !lplp_system.is_null() {
        if rem_u16.is_empty() {
            std::ptr::write_unaligned(lplp_system, std::ptr::null_mut());
        } else {
            let p_sys = base.add(off) as LPWSTR;
            for (i, &u) in rem_u16.iter().enumerate() {
                std::ptr::write_unaligned(p_sys.add(i), u);
            }
            std::ptr::write_unaligned(lplp_system, p_sys);
        }
    }

    std::ptr::write_unaligned(
        lp_buffer as *mut NetResourceW,
        NetResourceW {
            dw_scope: 0,
            dw_type: info.resource_type,
            dw_display_type: info.display_type,
            dw_usage: info.usage,
            lp_local_name: std::ptr::null_mut(),
            lp_remote_name: p_remote,
            lp_comment: std::ptr::null_mut(),
            lp_provider: p_prov,
        },
    );
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetGetResourceParentA(
    lp_net_resource: *mut NetResourceA,
    lp_buffer: LPVOID,
    lpcb_buffer: *mut DWORD,
) -> DWORD {
    if lp_net_resource.is_null() || lp_buffer.is_null() || lpcb_buffer.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let nr = std::ptr::read_unaligned(lp_net_resource);
    let item = match resource_parent(
        read_ansi_opt(nr.lp_remote_name),
        read_ansi_opt(nr.lp_provider),
        nr.dw_type,
    ) {
        Ok(item) => item,
        Err(error) => return finish_wnet(error),
    };
    let (status, _) = pack_enum_items_a(&[item], 1, lp_buffer as *mut u8, lpcb_buffer);
    finish_wnet(status)
}

pub unsafe extern "win64" fn WNetGetResourceParentW(
    lp_net_resource: *mut NetResourceW,
    lp_buffer: LPVOID,
    lpcb_buffer: *mut DWORD,
) -> DWORD {
    if lp_net_resource.is_null() || lp_buffer.is_null() || lpcb_buffer.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let nr = std::ptr::read_unaligned(lp_net_resource);
    let item = match resource_parent(
        read_wide_opt(nr.lp_remote_name),
        read_wide_opt(nr.lp_provider),
        nr.dw_type,
    ) {
        Ok(item) => item,
        Err(error) => return finish_wnet(error),
    };
    let (status, _) = pack_enum_items_w(&[item], 1, lp_buffer as *mut u8, lpcb_buffer);
    finish_wnet(status)
}

// ---------------------------------------------------------------------------
// Network Provider Services (the legacy ANSI-only netspi.h interface)
// ---------------------------------------------------------------------------

// The runtime has one process-lifetime provider. Its identity is opaque to the
// caller. Never dereference a handle supplied by the guest. The returned names
// are borrowed, immutable and valid even after the caller closes an enumeration.
fn provider_handle() -> HANDLE {
    std::ptr::addr_of!(LANMAN_PROVIDER).cast_mut().cast()
}

pub unsafe extern "win64" fn NPSGetProviderHandleA(provider: *mut HANDLE) -> DWORD {
    if provider.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    std::ptr::write_unaligned(provider, provider_handle());
    WN_SUCCESS
}

unsafe fn nps_provider_string(provider: HANDLE, out: *mut LPCSTR, value: &'static CStr) -> DWORD {
    if out.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    if provider != provider_handle() {
        return finish_wnet(WN_BAD_HANDLE);
    }
    std::ptr::write_unaligned(out, value.as_ptr().cast());
    WN_SUCCESS
}

pub unsafe extern "win64" fn NPSGetProviderNameA(provider: HANDLE, name: *mut LPCSTR) -> DWORD {
    nps_provider_string(provider, name, LANMAN_PROVIDER.name)
}

pub unsafe extern "win64" fn NPSGetSectionNameA(provider: HANDLE, section: *mut LPCSTR) -> DWORD {
    nps_provider_string(provider, section, LANMAN_PROVIDER.section)
}

pub unsafe extern "win64" fn NPSSetExtendedErrorA(code: DWORD, description: LPSTR) -> DWORD {
    if description.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    WNetSetLastErrorA(code, description, LANMAN_PROVIDER.name.as_ptr().cast());
    WN_SUCCESS
}

// This provider uses CONNECTDLGSTRUCT.dwDevNum's one-based disk numbers
// (A: = 1), the existing WNet LPT1..LPT9 device names, and NETRESOURCE
// resource types. The legacy NPS calls only convert names and numbers.
// They do not open devices or require an active mapping.
pub unsafe extern "win64" fn NPSDeviceGetNumberA(
    local_name: LPSTR,
    number: *mut DWORD,
    resource_type: *mut DWORD,
) -> DWORD {
    if local_name.is_null() || number.is_null() || resource_type.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let local = read_ansi_opt(local_name).unwrap_or_default();
    let Some((index, kind)) = local_device_number(&local) else {
        return finish_wnet(WN_BAD_LOCALNAME);
    };
    std::ptr::write_unaligned(number, index);
    std::ptr::write_unaligned(resource_type, kind);
    WN_SUCCESS
}

pub unsafe extern "win64" fn NPSDeviceGetStringA(
    number: DWORD,
    resource_type: DWORD,
    local_name: LPSTR,
    buffer_size: *mut DWORD,
) -> DWORD {
    let name = match resource_type {
        RESOURCETYPE_DISK if (1..=26).contains(&number) => {
            format!("{}:", char::from(b'A' + (number - 1) as u8))
        }
        RESOURCETYPE_PRINT if (1..=9).contains(&number) => format!("LPT{number}"),
        RESOURCETYPE_DISK | RESOURCETYPE_PRINT => return finish_wnet(WN_BAD_LOCALNAME),
        _ => return finish_wnet(WN_BAD_DEV_TYPE),
    };
    finish_wnet(write_ansi_sized(&name, local_name, buffer_size))
}

pub unsafe extern "win64" fn NPSCopyStringA(
    source: LPCSTR,
    buffer: LPVOID,
    buffer_size: *mut DWORD,
) -> DWORD {
    if source.is_null() || buffer_size.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let capacity = std::ptr::read_unaligned(buffer_size);
    if buffer.is_null() && capacity != 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    // A provider string is a sequence of bytes. Do not round-trip it through
    // the runtime's UTF-8 decoder or silently truncate an unterminated string.
    let Some(len) =
        (0..DEFAULT_MAX_STR_LEN).find(|&i| std::ptr::read_unaligned(source.add(i)) == 0)
    else {
        return finish_wnet(WN_BAD_VALUE);
    };
    let needed = len + 1;
    if (capacity as usize) < needed {
        std::ptr::write_unaligned(buffer_size, needed as DWORD);
        return finish_wnet(WN_MORE_DATA);
    }
    std::ptr::copy(source, buffer.cast::<u8>(), needed);
    WN_SUCCESS
}

// ---------------------------------------------------------------------------
// Multinet & interactive dialog entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MultinetGetConnectionPerformanceA(
    lp_net_resource: *mut NetResourceA,
    lp_net_connect_info: *mut NetConnectInfoStruct,
) -> DWORD {
    mr150::performance(lp_net_resource.cast(), lp_net_connect_info, false)
}

pub unsafe extern "win64" fn MultinetGetConnectionPerformanceW(
    lp_net_resource: *mut NetResourceW,
    lp_net_connect_info: *mut NetConnectInfoStruct,
) -> DWORD {
    mr150::multinet_get_connection_performance_w(lp_net_resource, lp_net_connect_info)
}

pub unsafe extern "win64" fn MultinetGetErrorTextA(
    text: LPSTR, text_size: *mut DWORD, provider: LPSTR, provider_size: *mut DWORD,
) -> DWORD {
    retail::multinet_get_error_text_a(text, text_size, provider, provider_size)
}

pub unsafe extern "win64" fn MultinetGetErrorTextW(
    text: LPWSTR, text_size: *mut DWORD, provider: LPWSTR, provider_size: *mut DWORD,
) -> DWORD {
    retail::multinet_get_error_text_w(text, text_size, provider, provider_size)
}

pub unsafe extern "win64" fn WNetConnectionDialog(hwnd: HWND, dw_type: DWORD) -> DWORD {
    dialog391::connect(hwnd, dw_type)
}

pub unsafe extern "win64" fn WNetConnectionDialog1A(packet: LPVOID) -> DWORD {
    dialog391::connect1(packet, false)
}

pub unsafe extern "win64" fn WNetConnectionDialog1W(packet: LPVOID) -> DWORD {
    dialog391::connect1(packet, true)
}

pub unsafe extern "win64" fn WNetDisconnectDialog(hwnd: HWND, dw_type: DWORD) -> DWORD {
    dialog391::disconnect(hwnd, dw_type)
}

pub unsafe extern "win64" fn WNetDisconnectDialog1A(packet: LPVOID) -> DWORD {
    dialog391::disconnect1(packet, false)
}

pub unsafe extern "win64" fn WNetDisconnectDialog1W(packet: LPVOID) -> DWORD {
    dialog391::disconnect1(packet, true)
}

// ---------------------------------------------------------------------------
// MPR ordinal memory helpers (mpr.spec ordinals 22..25)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MPR_Alloc(dw_size: DWORD) -> LPVOID {
    crate::heap::alloc(dw_size as usize, true)
}

pub unsafe extern "win64" fn MPR_ReAlloc(lp_src: LPVOID, dw_size: DWORD) -> LPVOID {
    crate::heap::realloc(lp_src, dw_size as usize, true, false)
}

pub unsafe extern "win64" fn MPR_Free(lp_mem: LPVOID) -> BOOL {
    if lp_mem.is_null() {
        return FALSE;
    }
    if crate::heap::free(lp_mem) {
        TRUE
    } else {
        FALSE
    }
}

pub extern "win64" fn _MPR_25(_lp_mem: *mut u8, _len: i32) -> BOOL {
    FALSE
}

// ---------------------------------------------------------------------------
// Unit tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    static CONNECTION_TEST: Mutex<()> = Mutex::new(());

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn from_ansi(buf: &[u8]) -> String {
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..len]).into_owned()
    }

    #[test]
    fn struct_layouts_match_win64() {
        use std::mem::offset_of;
        assert_eq!(size_of::<NetResourceA>(), 48);
        assert_eq!(size_of::<NetResourceW>(), 48);
        assert_eq!(size_of::<UniversalNameInfoA>(), 8);
        assert_eq!(size_of::<UniversalNameInfoW>(), 8);
        assert_eq!(size_of::<RemoteNameInfoA>(), 24);
        assert_eq!(size_of::<RemoteNameInfoW>(), 24);
        assert_eq!(size_of::<NetInfoStruct>(), 40);
        assert_eq!(offset_of!(NetInfoStruct, dw_handle), 16);
        assert_eq!(offset_of!(NetInfoStruct, w_net_type), 24);
        assert_eq!(offset_of!(NetInfoStruct, dw_printers), 28);
        assert_eq!(offset_of!(NetInfoStruct, dw_drives), 32);
        assert_eq!(size_of::<NetConnectInfoStruct>(), 20);
    }

    #[test]
    fn dialog_disconnect_rejects_a_replacement_during_notification() {
        let _guard = CONNECTION_TEST.lock().unwrap();
        let drive = "R:";
        let share = r"\\server\dialog-replacement";
        let new_mapping = || dialog_add(std::ptr::null_mut(), drive, share, true, || true).unwrap();
        let original = new_mapping();
        let result = dialog_cancel(drive, &original, CONNECT_UPDATE_PROFILE, || {
            assert_eq!(cancel_connection_impl(drive, CONNECT_UPDATE_PROFILE), WN_SUCCESS);
            new_mapping();
            true
        });
        assert_eq!(result, WN_NOT_CONNECTED);
        let replacement = mpr_state().lock().unwrap().active[drive].lifetime.clone();
        assert!(!std::sync::Arc::ptr_eq(&replacement, &original));
        assert_eq!(dialog_cancel(drive, &replacement, 0, || true), WN_SUCCESS);
        assert!(mpr_state().lock().unwrap().remembered.contains_key(drive));
        assert_eq!(cancel_connection_impl(drive, CONNECT_UPDATE_PROFILE), WN_SUCCESS);
    }

    #[test]
    fn connection_lifecycle_w_and_a() {
        let _guard = CONNECTION_TEST.lock().unwrap();
        unsafe {
            WNetClearConnections(std::ptr::null_mut());

            let mut local_w = to_wide("X:");
            let mut remote_w = to_wide("\\\\filesrv\\assets");
            let mut comment_w = to_wide("Game assets share");
            let mut nr = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: local_w.as_mut_ptr(),
                lp_remote_name: remote_w.as_mut_ptr(),
                lp_comment: comment_w.as_mut_ptr(),
                lp_provider: std::ptr::null_mut(),
            };
            let user_w = to_wide("alice");
            assert_eq!(
                WNetAddConnection2W(&mut nr, std::ptr::null(), user_w.as_ptr(), CONNECT_UPDATE_PROFILE),
                WN_SUCCESS
            );
            // Duplicate drive fails with WN_ALREADY_CONNECTED
            assert_eq!(
                WNetAddConnection2W(&mut nr, std::ptr::null(), std::ptr::null(), 0),
                WN_ALREADY_CONNECTED
            );

            // WNetGetConnectionW: too-small buffer -> WN_MORE_DATA
            let mut small = [0u16; 4];
            let mut len: DWORD = small.len() as DWORD;
            assert_eq!(WNetGetConnectionW(local_w.as_ptr(), small.as_mut_ptr(), &mut len), WN_MORE_DATA);
            assert_eq!(len as usize, "\\\\filesrv\\assets".len() + 1);

            let mut out_w = vec![0u16; len as usize];
            assert_eq!(WNetGetConnectionW(local_w.as_ptr(), out_w.as_mut_ptr(), &mut len), WN_SUCCESS);
            assert_eq!(from_wide(&out_w), "\\\\filesrv\\assets");

            // WNetGetConnectionA matches
            let mut out_a = [0u8; 64];
            let mut len_a: DWORD = out_a.len() as DWORD;
            assert_eq!(
                WNetGetConnectionA(b"x:\0".as_ptr(), out_a.as_mut_ptr(), &mut len_a),
                WN_SUCCESS
            );
            assert_eq!(from_ansi(&out_a), "\\\\filesrv\\assets");

            // WNetGetUserW for connected drive returns explicit connection user
            let mut ubuf = [0u16; 64];
            let mut ulen: DWORD = ubuf.len() as DWORD;
            assert_eq!(WNetGetUserW(local_w.as_ptr(), ubuf.as_mut_ptr(), &mut ulen), WN_SUCCESS);
            assert_eq!(from_wide(&ubuf), "alice");

            // WNetGetUniversalNameW level 1 & level 2
            let path_w = to_wide("X:\\levels\\intro.pak");
            let mut buf = [0u8; 512];
            let mut bsz: DWORD = 4;
            assert_eq!(
                WNetGetUniversalNameW(
                    path_w.as_ptr(),
                    UNIVERSAL_NAME_INFO_LEVEL,
                    buf.as_mut_ptr() as LPVOID,
                    &mut bsz
                ),
                WN_MORE_DATA
            );
            assert!(bsz as usize <= buf.len());
            assert_eq!(
                WNetGetUniversalNameW(
                    path_w.as_ptr(),
                    UNIVERSAL_NAME_INFO_LEVEL,
                    buf.as_mut_ptr() as LPVOID,
                    &mut bsz
                ),
                WN_NO_ERROR
            );
            let uni = std::ptr::read_unaligned(buf.as_ptr() as *const UniversalNameInfoW);
            assert_eq!(read_wide_z(uni.lp_universal_name, 256), "\\\\filesrv\\assets\\levels\\intro.pak");

            let mut rsz: DWORD = buf.len() as DWORD;
            assert_eq!(
                WNetGetUniversalNameW(
                    path_w.as_ptr(),
                    REMOTE_NAME_INFO_LEVEL,
                    buf.as_mut_ptr() as LPVOID,
                    &mut rsz
                ),
                WN_NO_ERROR
            );
            let rni = std::ptr::read_unaligned(buf.as_ptr() as *const RemoteNameInfoW);
            assert_eq!(read_wide_z(rni.lp_universal_name, 256), "\\\\filesrv\\assets\\levels\\intro.pak");
            assert_eq!(read_wide_z(rni.lp_connection_name, 256), "\\\\filesrv\\assets");
            assert_eq!(read_wide_z(rni.lp_remaining_path, 256), "\\levels\\intro.pak");

            // WNetGetUniversalNameA on local unmapped drive returns WN_NOT_CONNECTED
            let mut asz: DWORD = buf.len() as DWORD;
            assert_eq!(
                WNetGetUniversalNameA(
                    b"C:\\Windows\\notepad.exe\0".as_ptr(),
                    UNIVERSAL_NAME_INFO_LEVEL,
                    buf.as_mut_ptr() as LPVOID,
                    &mut asz
                ),
                WN_NOT_CONNECTED
            );

            // Performance query succeeds for connected drive
            let mut perf = NetConnectInfoStruct {
                cb_structure: size_of::<NetConnectInfoStruct>() as DWORD,
                dw_flags: 0,
                dw_speed: 0,
                dw_delay: 0,
                dw_opt_data_size: 0,
            };
            assert_eq!(MultinetGetConnectionPerformanceW(&mut nr, &mut perf), WN_NO_ERROR);
            assert_eq!(perf.dw_flags, WNCON_FORNETCARD);
            assert!(perf.dw_opt_data_size > 0);

            // Enumerate connected resources
            let mut h_enum: HANDLE = std::ptr::null_mut();
            assert_eq!(
                WNetOpenEnumW(RESOURCE_CONNECTED, RESOURCETYPE_DISK, 0, std::ptr::null_mut(), &mut h_enum),
                WN_SUCCESS
            );
            assert!(!h_enum.is_null());

            let mut enum_buf = [0u8; 1024];
            let mut ecount: DWORD = u32::MAX;
            let mut esize: DWORD = enum_buf.len() as DWORD;
            assert_eq!(
                WNetEnumResourceW(h_enum, &mut ecount, enum_buf.as_mut_ptr() as LPVOID, &mut esize),
                WN_SUCCESS
            );
            assert_eq!(ecount, 1);
            let item = std::ptr::read_unaligned(enum_buf.as_ptr() as *const NetResourceW);
            assert_eq!(read_wide_z(item.lp_local_name, 64), "X:");
            assert_eq!(read_wide_z(item.lp_remote_name, 256), "\\\\filesrv\\assets");

            // Next call yields WN_NO_MORE_ENTRIES
            ecount = u32::MAX;
            assert_eq!(
                WNetEnumResourceW(h_enum, &mut ecount, enum_buf.as_mut_ptr() as LPVOID, &mut esize),
                WN_NO_MORE_ENTRIES
            );
            assert_eq!(ecount, 0);
            assert_eq!(WNetCloseEnum(h_enum), WN_SUCCESS);
            assert_eq!(WNetCloseEnum(h_enum), WN_BAD_HANDLE);

            // Cancel connection and confirm disconnected
            assert_eq!(WNetCancelConnection2W(local_w.as_ptr(), CONNECT_UPDATE_PROFILE, TRUE), WN_SUCCESS);
            assert_eq!(WNetCancelConnection2W(local_w.as_ptr(), 0, TRUE), WN_NOT_CONNECTED);
        }
    }

    #[test]
    fn provider_caps_user_and_extended_error() {
        unsafe {
            assert_eq!(WNetGetCapabilities(WNNC_SPEC_VERSION), WNNC_SPEC_VERSION51);
            assert_eq!(WNetGetCapabilities(WNNC_NET_TYPE), WNNC_NET_LANMAN);
            assert_ne!(WNetGetCapabilities(WNNC_CONNECTION), 0);
            assert_eq!(WNetGetCaps(WNNC_ENUMERATION), WNetGetCapabilities(WNNC_ENUMERATION));

            // Provider name A & W
            let mut pbuf_w = [0u16; 64];
            let mut plen_w: DWORD = pbuf_w.len() as DWORD;
            assert_eq!(
                WNetGetProviderNameW(WNNC_NET_LANMAN, pbuf_w.as_mut_ptr(), &mut plen_w),
                WN_SUCCESS
            );
            assert_eq!(from_wide(&pbuf_w), DEFAULT_PROVIDER_NAME);

            let mut pbuf_a = [0u8; 8];
            let mut plen_a: DWORD = pbuf_a.len() as DWORD;
            assert_eq!(
                WNetGetProviderNameA(WNNC_NET_LANMAN, pbuf_a.as_mut_ptr(), &mut plen_a),
                WN_MORE_DATA
            );
            assert_eq!(plen_a as usize, DEFAULT_PROVIDER_NAME.len() + 1);

            // Unknown net type
            assert_eq!(
                WNetGetProviderNameW(0x00FF_0000, pbuf_w.as_mut_ptr(), &mut plen_w),
                WN_NO_NETWORK
            );

            // Network information
            let prov_w = to_wide(DEFAULT_PROVIDER_NAME);
            let mut ninfo = NetInfoStruct {
                cb_structure: size_of::<NetInfoStruct>() as DWORD,
                dw_provider_version: 0,
                dw_status: 1,
                dw_characteristics: 0,
                dw_handle: 0,
                w_net_type: 0,
                dw_printers: 0,
                dw_drives: 0,
            };
            assert_eq!(WNetGetNetworkInformationW(prov_w.as_ptr(), &mut ninfo), WN_SUCCESS);
            assert_eq!(ninfo.dw_provider_version, WNNC_SPEC_VERSION51);
            assert_eq!(ninfo.w_net_type, (WNNC_NET_LANMAN >> 16) as WORD);

            // Real current POSIX user via WNetGetUserA/W
            let mut user_a = [0u8; 128];
            let mut ulen_a: DWORD = user_a.len() as DWORD;
            assert_eq!(WNetGetUserA(std::ptr::null(), user_a.as_mut_ptr(), &mut ulen_a), WN_SUCCESS);
            assert!(!from_ansi(&user_a).is_empty());

            // Thread-local WNetSetLastError / WNetGetLastError roundtrip
            WNetSetLastErrorA(
                42,
                b"Share offline\0".as_ptr(),
                b"Microsoft Windows Network\0".as_ptr(),
            );
            let mut code: DWORD = 0;
            let mut ebuf = [0u8; 64];
            let mut nbuf = [0u8; 64];
            assert_eq!(
                WNetGetLastErrorA(
                    &mut code,
                    ebuf.as_mut_ptr(),
                    ebuf.len() as DWORD,
                    nbuf.as_mut_ptr(),
                    nbuf.len() as DWORD
                ),
                WN_NO_ERROR
            );
            assert_eq!(code, 42);
            assert_eq!(from_ansi(&ebuf), "Share offline");
            assert_eq!(from_ansi(&nbuf), DEFAULT_PROVIDER_NAME);

            // MPR ordinal heap helpers
            let p = MPR_Alloc(64);
            assert!(!p.is_null());
            let p2 = MPR_ReAlloc(p, 128);
            assert!(!p2.is_null());
            assert_eq!(MPR_Free(p2), TRUE);
            assert_eq!(MPR_Free(std::ptr::null_mut()), FALSE);
        }
    }

    #[test]
    fn globalnet_enum_and_resource_info() {
        unsafe {
            let mut h_enum: HANDLE = std::ptr::null_mut();
            assert_eq!(
                WNetOpenEnumA(
                    RESOURCE_GLOBALNET,
                    RESOURCETYPE_ANY,
                    0,
                    std::ptr::null_mut(),
                    &mut h_enum
                ),
                WN_SUCCESS
            );
            let mut buf = [0u8; 512];
            let mut count: DWORD = 8;
            let mut sz: DWORD = buf.len() as DWORD;
            assert_eq!(
                WNetEnumResourceA(h_enum, &mut count, buf.as_mut_ptr() as LPVOID, &mut sz),
                WN_SUCCESS
            );
            assert_eq!(count, 1);
            let nr = std::ptr::read_unaligned(buf.as_ptr() as *const NetResourceA);
            assert_eq!(nr.dw_display_type, RESOURCEDISPLAYTYPE_NETWORK);
            assert_eq!(read_ansi_opt(nr.lp_provider).as_deref(), Some(DEFAULT_PROVIDER_NAME));
            assert_eq!(WNetCloseEnum(h_enum), WN_SUCCESS);

            // WNetGetResourceInformationA parses UNC path and returns system remainder
            let mut unc = b"\\\\srv1\\share1\\sub\\file.bin\0".to_vec();
            let mut query = NetResourceA {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: std::ptr::null_mut(),
                lp_remote_name: unc.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: std::ptr::null_mut(),
            };
            let mut out = [0u8; 512];
            let mut out_sz: DWORD = out.len() as DWORD;
            let mut sys_ptr: LPSTR = std::ptr::null_mut();
            assert_eq!(
                WNetGetResourceInformationA(
                    &mut query,
                    out.as_mut_ptr() as LPVOID,
                    &mut out_sz,
                    &mut sys_ptr
                ),
                WN_SUCCESS
            );
            let res = std::ptr::read_unaligned(out.as_ptr() as *const NetResourceA);
            assert_eq!(read_ansi_opt(res.lp_remote_name).as_deref(), Some("\\\\srv1\\share1"));
            assert_eq!(read_ansi_opt(sys_ptr).as_deref(), Some("\\sub\\file.bin"));
        }
    }

    #[test]
    fn legacy_exports_have_typed_ansi_signatures() {
        macro_rules! check {
            ($export:ident ($($arg:ty),*)) => {{
                let f: unsafe extern "win64" fn($($arg),*) -> DWORD = $export;
                assert_eq!(crate::lookup("mpr.dll", stringify!($export)), Some(f as *const ()));
            }};
        }
        check!(WNetGetDirectoryTypeA(LPSTR, *mut DWORD, BOOL));
        check!(NPSGetProviderHandleA(*mut HANDLE));
        check!(NPSGetProviderNameA(HANDLE, *mut LPCSTR));
        check!(NPSGetSectionNameA(HANDLE, *mut LPCSTR));
        check!(NPSSetExtendedErrorA(DWORD, LPSTR));
        check!(NPSDeviceGetNumberA(LPSTR, *mut DWORD, *mut DWORD));
        check!(NPSDeviceGetStringA(DWORD, DWORD, LPSTR, *mut DWORD));
        check!(NPSCopyStringA(LPCSTR, LPVOID, *mut DWORD));
        assert!(crate::lookup("mpr.dll", "NPSCopyStringW").is_none());
        for &(ordinal, name) in ORDINALS {
            let target = match name {
                "#1" => broadcast615::drive as *const (),
                "#4" => reconnect614::profile as *const (),
                "#5" => reconnect614::show as *const (),
                "#6" => reconnect614::end as *const (),
                "#7" => reconnect614::update as *const (),
                "#8" => WNetConnectionDialog as *const (),
                "#9" => WNetDisconnectDialog as *const (),
                _ => crate::lookup("mpr.dll", name).expect("ordinal implementation"),
            };
            if name.starts_with('#') {
                assert!(crate::lookup("mpr.dll", name).is_none());
            }
            assert_eq!(crate::lookup_ordinal("mpr.dll", ordinal), Some(target));
        }
    }

    #[test]
    fn nps_returns_borrowed_names_only_for_the_registered_provider() {
        unsafe {
            let mut storage = [0u64; 3];
            let out = storage.as_mut_ptr().cast::<u8>().add(1);
            let handle_out = out.cast::<HANDLE>();
            let name_out = out.add(size_of::<HANDLE>()).cast::<LPCSTR>();
            assert_eq!(NPSGetProviderHandleA(std::ptr::null_mut()), WN_BAD_POINTER);
            assert_eq!(NPSGetProviderHandleA(handle_out), WN_SUCCESS);
            let provider = handle_out.read_unaligned();
            assert!(!provider.is_null());
            assert_eq!(NPSGetProviderNameA(provider, name_out), WN_SUCCESS);
            let name = name_out.read_unaligned();
            assert_eq!(read_ansi_opt(name).as_deref(), Some(DEFAULT_PROVIDER_NAME));
            assert_eq!(NPSGetSectionNameA(provider, name_out), WN_SUCCESS);
            let section = name_out.read_unaligned();
            assert_eq!(read_ansi_opt(section).as_deref(), Some("LanmanWorkstation"));
            assert_eq!(NPSGetProviderHandleA(handle_out), WN_SUCCESS);
            assert_eq!(handle_out.read_unaligned(), provider);
            assert_eq!(
                NPSGetProviderNameA(std::ptr::null_mut(), name_out),
                WN_BAD_HANDLE
            );
            assert_eq!(
                NPSGetSectionNameA(ENUM_HANDLE_BASE as HANDLE, name_out),
                WN_BAD_HANDLE
            );
            assert_eq!(name_out.read_unaligned(), section);
            assert_eq!(
                NPSGetProviderNameA(provider, std::ptr::null_mut()),
                WN_BAD_POINTER
            );
            assert_eq!(
                NPSGetSectionNameA(provider, std::ptr::null_mut()),
                WN_BAD_POINTER
            );
            assert_eq!(read_ansi_opt(name).as_deref(), Some(DEFAULT_PROVIDER_NAME));
        }
    }

    #[test]
    fn nps_copy_preserves_ansi_bytes_and_checks_capacity_before_writing() {
        unsafe {
            let source = [0x80, 0xff, b'A', 0];
            let mut bytes = [0xcc; 6];
            let out = bytes.as_mut_ptr().add(1).cast();
            let mut size_storage = [0u32; 2];
            let size = size_storage
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<DWORD>();
            assert_eq!(
                NPSCopyStringA(source.as_ptr(), std::ptr::null_mut(), size),
                WN_MORE_DATA
            );
            assert_eq!(size.read_unaligned(), 4);
            assert_eq!(
                NPSCopyStringA(source.as_ptr(), std::ptr::null_mut(), size),
                WN_BAD_POINTER
            );
            assert_eq!(NPSCopyStringA(std::ptr::null(), out, size), WN_BAD_POINTER);
            assert_eq!(
                NPSCopyStringA(source.as_ptr(), out, std::ptr::null_mut()),
                WN_BAD_POINTER
            );
            size.write_unaligned(3);
            assert_eq!(NPSCopyStringA(source.as_ptr(), out, size), WN_MORE_DATA);
            assert_eq!(crate::teb::last_error(), WN_MORE_DATA);
            assert_eq!(bytes, [0xcc; 6]);
            assert_eq!(size.read_unaligned(), 4);
            assert_eq!(NPSCopyStringA(source.as_ptr(), out, size), WN_SUCCESS);
            assert_eq!(bytes, [0xcc, 0x80, 0xff, b'A', 0, 0xcc]);

            let mut overlap = *b"abc\0xx";
            let start = overlap.as_mut_ptr();
            assert_eq!(NPSCopyStringA(start, start.add(1).cast(), size), WN_SUCCESS);
            assert_eq!(&overlap, b"aabc\0x");
            size.write_unaligned(1);
            assert_eq!(NPSCopyStringA(c"".as_ptr().cast(), out, size), WN_SUCCESS);
            assert_eq!(bytes[1], 0);
            assert_eq!(bytes[2], 0xff);
            let missing_nul = vec![b'X'; DEFAULT_MAX_STR_LEN];
            assert_eq!(
                NPSCopyStringA(missing_nul.as_ptr(), out, size),
                WN_BAD_VALUE
            );
            assert_eq!(size.read_unaligned(), 1);
            assert_eq!(bytes[1], 0);
        }
    }

    #[test]
    fn nps_extended_error_is_copied_into_the_calling_threads_wnet_slot() {
        unsafe {
            let mut message = "opération locale\0".as_bytes().to_vec();
            assert_eq!(NPSSetExtendedErrorA(707, message.as_mut_ptr()), WN_SUCCESS);
            message.fill(0);
            assert_eq!(
                NPSSetExtendedErrorA(909, std::ptr::null_mut()),
                WN_BAD_POINTER
            );

            std::thread::spawn(|| {
                let mut code = DWORD::MAX;
                let null = std::ptr::null_mut();
                assert_eq!(WNetGetLastErrorA(&mut code, null, 0, null, 0), WN_SUCCESS);
                assert_eq!(code, 0);
                let mut other = *b"other\0";
                assert_eq!(NPSSetExtendedErrorA(808, other.as_mut_ptr()), WN_SUCCESS);
                assert_eq!(WNetGetLastErrorA(&mut code, null, 0, null, 0), WN_SUCCESS);
                assert_eq!(code, 808);
            })
            .join()
            .unwrap();

            let mut code = 0;
            let mut description = [0u16; 32];
            let mut provider = [0u16; 32];
            assert_eq!(
                WNetGetLastErrorW(
                    &mut code,
                    description.as_mut_ptr(),
                    description.len() as DWORD,
                    provider.as_mut_ptr(),
                    provider.len() as DWORD,
                ),
                WN_SUCCESS
            );
            assert_eq!(code, 707);
            assert_eq!(from_wide(&description), "opération locale");
            assert_eq!(from_wide(&provider), DEFAULT_PROVIDER_NAME);
        }
    }

    fn directory_probe(path: &str, flush_cache: BOOL) -> (DWORD, DWORD) {
        let mut input = path.as_bytes().to_vec();
        input.push(0);
        let mut storage = [u32::MAX; 2];
        unsafe {
            let out = storage.as_mut_ptr().cast::<u8>().add(1).cast::<DWORD>();
            let status = WNetGetDirectoryTypeA(input.as_mut_ptr(), out, flush_cache);
            let value = out.read_unaligned();
            assert_eq!(storage[0] & 0xff, 0xff);
            assert_eq!(storage[1] >> 8, 0xffffff);
            (status, value)
        }
    }

    #[test]
    fn directory_type_recognizes_drive_roots_and_unc_shares_without_io() {
        assert_eq!(WNetGetCapabilities(WNNC_ADMIN), WNNC_ADM_GETDIRECTORYTYPE);
        for local in [r"C:\", "c:/windows", r"\\?\C:\folder"] {
            assert_eq!(directory_probe(local, FALSE), (WN_SUCCESS, WNDT_NORMAL));
        }
        for network in [
            r"\\files\volume",
            r"\\files\volume\projects",
            r"\\?\unc\files\volume\folder",
            "//files/volume/folder",
        ] {
            assert_eq!(directory_probe(network, TRUE), (WN_SUCCESS, WNDT_NETWORK));
        }
        for invalid in [r"\\", r"\\files", r"\\.\pipe\test", r"\\?\UNC\files\"] {
            assert_eq!(
                directory_probe(invalid, TRUE),
                (WN_NO_NET_OR_BAD_PATH, DWORD::MAX)
            );
        }
        for invalid in ["", "relative", "D:local", "é:root"] {
            assert_eq!(
                directory_probe(invalid, FALSE),
                (WN_BAD_LOCALNAME, DWORD::MAX)
            );
        }
        unsafe {
            let mut out = DWORD::MAX;
            let mut name = *b"C:\\\0";
            assert_eq!(
                WNetGetDirectoryTypeA(std::ptr::null_mut(), &mut out, TRUE),
                WN_BAD_POINTER
            );
            assert_eq!(out, DWORD::MAX);
            assert_eq!(
                WNetGetDirectoryTypeA(name.as_mut_ptr(), std::ptr::null_mut(), FALSE),
                WN_BAD_POINTER
            );
        }
    }

    #[test]
    fn invalid_remote_names_cannot_turn_a_local_device_into_a_network_drive() {
        let _guard = CONNECTION_TEST.lock().unwrap();
        unsafe {
            let local = c"S:".as_ptr().cast();
            for (remote, device) in [
                (local, std::ptr::null()),
                (c"\\\\files".as_ptr().cast(), local),
                (c"\\\\.\\pipe\\name".as_ptr().cast(), local),
                (c"\\\\?\\C:\\local".as_ptr().cast(), local),
            ] {
                assert_eq!(
                    WNetAddConnectionA(remote, std::ptr::null(), device),
                    WN_BAD_NETNAME
                );
            }
            let mut size = 0;
            assert_eq!(
                WNetGetConnectionA(local, std::ptr::null_mut(), &mut size),
                WN_NOT_CONNECTED
            );
            assert_eq!(size, 0);
        }
    }

    #[test]
    fn use_connection_validates_access_name_before_changing_drive_or_profile() {
        let _guard = CONNECTION_TEST.lock().unwrap();
        unsafe {
            let mut local = *b"y:\0";
            let mut remote = *b"\\\\files\\shared\0";
            let mut nr = NetResourceA {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: local.as_mut_ptr(),
                lp_remote_name: remote.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: std::ptr::null_mut(),
            };
            let mut bytes = [0xcc; 5];
            let mut result = DWORD::MAX;
            let mut size_storage = [0u32; 2];
            let size = size_storage
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<DWORD>();
            let mut connect = |capacity| {
                WNetUseConnectionA(
                    std::ptr::null_mut(),
                    &mut nr,
                    std::ptr::null(),
                    std::ptr::null(),
                    CONNECT_UPDATE_PROFILE,
                    bytes.as_mut_ptr().add(1),
                    capacity,
                    &mut result,
                )
            };
            assert_eq!(connect(size), WN_BAD_VALUE);
            assert_eq!(connect(std::ptr::null_mut()), WN_BAD_VALUE);
            assert_eq!(size.read_unaligned(), 0);
            size.write_unaligned(1);
            assert_eq!(connect(size), WN_MORE_DATA);
            assert_eq!(size.read_unaligned(), 3);
            assert_eq!(bytes, [0xcc; 5]);
            assert_eq!(result, DWORD::MAX);
            assert_eq!(
                directory_probe(r"y:\test", FALSE),
                (WN_SUCCESS, WNDT_NORMAL)
            );
            assert_eq!(
                WNetRestoreConnectionA(std::ptr::null_mut(), local.as_ptr()),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                WNetUseConnectionA(
                    std::ptr::null_mut(),
                    &mut nr,
                    std::ptr::null(),
                    std::ptr::null(),
                    CONNECT_UPDATE_PROFILE,
                    bytes.as_mut_ptr().add(1),
                    size,
                    &mut result,
                ),
                WN_SUCCESS
            );
            assert_eq!(&bytes, b"\xccY:\0\xcc");
            assert_eq!(result, CONNECT_LOCALDRIVE);
            assert_eq!(
                directory_probe(r"y:\test", FALSE),
                (WN_SUCCESS, WNDT_NETWORK)
            );
            assert_eq!(WNetCancelConnectionA(local.as_ptr(), TRUE), WN_SUCCESS);
            assert_eq!(directory_probe(r"Y:\test", TRUE), (WN_SUCCESS, WNDT_NORMAL));
            let mut name = [0xcc; 64];
            let mut cap = name.len() as DWORD;
            let path = to_wide(r"Y:\test");
            assert_eq!(
                WNetGetConnectionA(local.as_ptr(), name.as_mut_ptr(), &mut cap),
                WN_CONNECTION_CLOSED
            );
            assert_eq!(
                WNetGetUniversalNameW(
                    path.as_ptr(),
                    REMOTE_NAME_INFO_LEVEL,
                    name.as_mut_ptr().cast(),
                    &mut cap
                ),
                WN_CONNECTION_CLOSED
            );
            assert_eq!(name, [0xcc; 64]);
            assert_eq!(cap, name.len() as DWORD);
            assert_eq!(
                WNetAddConnectionA(
                    c"\\\\files\\different".as_ptr().cast(),
                    std::ptr::null(),
                    local.as_ptr()
                ),
                WN_DEVICE_ALREADY_REMEMBERED
            );
            assert_eq!(
                WNetRestoreConnectionA(std::ptr::null_mut(), local.as_ptr()),
                WN_SUCCESS
            );
            assert_eq!(
                directory_probe(r"\\?\Y:\test", FALSE),
                (WN_SUCCESS, WNDT_NETWORK)
            );
            assert_eq!(
                WNetCancelConnection2A(local.as_ptr(), CONNECT_UPDATE_PROFILE, TRUE),
                WN_SUCCESS
            );
        }
    }

    #[test]
    fn use_connection_w_checks_utf16_capacity_and_automatic_device_type() {
        let _guard = CONNECTION_TEST.lock().unwrap();
        unsafe {
            let mut remote = to_wide(r"\\files\📦");
            let mut nr = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_ANY,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: std::ptr::null_mut(),
                lp_remote_name: remote.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: std::ptr::null_mut(),
            };
            let connect = |nr: &mut NetResourceW, flags, output, size| {
                WNetUseConnectionW(
                    std::ptr::null_mut(),
                    nr,
                    std::ptr::null(),
                    std::ptr::null(),
                    flags,
                    output,
                    size,
                    std::ptr::null_mut(),
                )
            };
            let mut bytes = [0xccccu16; 33];
            let out = bytes.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            let mut size = 32;
            assert_eq!(
                connect(&mut nr, CONNECT_REDIRECT, out, &mut size),
                WN_BAD_VALUE
            );
            size = 0;
            assert_eq!(connect(&mut nr, 0, out, &mut size), WN_BAD_VALUE);
            size = remote.len() as DWORD - 1;
            assert_eq!(connect(&mut nr, 0, out, &mut size), WN_MORE_DATA);
            assert_eq!(size as usize, remote.len());
            assert_eq!(bytes, [0xcccc; 33]);
            assert_eq!(
                WNetCancelConnectionW(remote.as_ptr(), TRUE),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                connect(&mut nr, CONNECT_UPDATE_PROFILE, out, &mut size),
                WN_SUCCESS
            );
            assert_eq!(read_wide_z(out, size as usize), r"\\files\📦");
            assert_eq!(WNetCancelConnectionW(remote.as_ptr(), TRUE), WN_SUCCESS);
            assert_eq!(
                WNetRestoreConnectionW(std::ptr::null_mut(), remote.as_ptr()),
                WN_NOT_CONNECTED
            );
        }
    }

    #[test]
    fn nps_device_numbers_roundtrip_all_local_device_names() {
        unsafe {
            let mut storage = [0u32; 4];
            let odd = storage.as_mut_ptr().cast::<u8>().add(1).cast::<DWORD>();
            let kind = odd.add(1);
            let size = odd.add(2);
            for (resource_type, last) in [(RESOURCETYPE_DISK, 26), (RESOURCETYPE_PRINT, 9)] {
                for number in 1..=last {
                    let expected = if resource_type == RESOURCETYPE_DISK {
                        format!("{}:", char::from(b'A' - 1 + number as u8))
                    } else {
                        format!("LPT{number}")
                    };
                    let mut local = expected.to_ascii_lowercase().into_bytes();
                    if resource_type == RESOURCETYPE_PRINT {
                        local.push(b':');
                    }
                    local.push(0);
                    assert_eq!(
                        NPSDeviceGetNumberA(local.as_mut_ptr(), odd, kind),
                        WN_SUCCESS
                    );
                    assert_eq!(odd.read_unaligned(), number);
                    assert_eq!(kind.read_unaligned(), resource_type);

                    let mut bytes = [0xcc; 7];
                    let out = bytes.as_mut_ptr().add(1);
                    size.write_unaligned(expected.len() as DWORD);
                    assert_eq!(
                        NPSDeviceGetStringA(number, resource_type, out, size),
                        WN_MORE_DATA
                    );
                    assert_eq!(size.read_unaligned() as usize, expected.len() + 1);
                    assert_eq!(bytes, [0xcc; 7]);
                    assert_eq!(
                        NPSDeviceGetStringA(number, resource_type, out, size),
                        WN_SUCCESS
                    );
                    assert_eq!(from_ansi(&bytes[1..]), expected);
                    assert_eq!(bytes[0], 0xcc);
                    assert_eq!(bytes[expected.len() + 2], 0xcc);
                }
            }
        }
    }

    #[test]
    fn nps_bad_device_inputs_leave_outputs_alone() {
        unsafe {
            let mut number = 999;
            let mut kind = 888;
            for invalid in [
                "",
                "a",
                "1:",
                "a:\\",
                "LPT0",
                "LPT10",
                "COM1",
                r"\\files\share",
            ] {
                let mut name = invalid.as_bytes().to_vec();
                name.push(0);
                assert_eq!(
                    NPSDeviceGetNumberA(name.as_mut_ptr(), &mut number, &mut kind),
                    WN_BAD_LOCALNAME
                );
            }
            let mut local = *b"Z:\0";
            let null = std::ptr::null_mut();
            assert_eq!(
                NPSDeviceGetNumberA(null, &mut number, &mut kind),
                WN_BAD_POINTER
            );
            assert_eq!(
                NPSDeviceGetNumberA(local.as_mut_ptr(), &mut number, null.cast()),
                WN_BAD_POINTER
            );
            assert_eq!((number, kind), (999, 888));
            let mut size = 3;
            for (index, ty, error) in [
                (0, RESOURCETYPE_DISK, WN_BAD_LOCALNAME),
                (27, RESOURCETYPE_DISK, WN_BAD_LOCALNAME),
                (10, RESOURCETYPE_PRINT, WN_BAD_LOCALNAME),
                (DWORD::MAX, RESOURCETYPE_PRINT, WN_BAD_LOCALNAME),
                (1, RESOURCETYPE_ANY, WN_BAD_DEV_TYPE),
            ] {
                assert_eq!(
                    NPSDeviceGetStringA(index, ty, local.as_mut_ptr(), &mut size),
                    error
                );
            }
            assert_eq!(size, 3);
            assert_eq!(
                NPSDeviceGetStringA(1, RESOURCETYPE_DISK, null, &mut size),
                WN_BAD_POINTER
            );
            assert_eq!(
                NPSDeviceGetStringA(1, RESOURCETYPE_DISK, local.as_mut_ptr(), null.cast()),
                WN_BAD_POINTER
            );
            assert_eq!(&local, b"Z:\0");
        }
    }

    #[test]
    fn printer_ports_share_nps_spelling_and_require_a_matching_resource_type() {
        let _guard = CONNECTION_TEST.lock().unwrap();
        unsafe {
            let mut local = *b"lpt7:\0";
            let mut remote = *b"\\\\files\\print\0";
            let mut nr = NetResourceA {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: local.as_mut_ptr(),
                lp_remote_name: remote.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: std::ptr::null_mut(),
            };
            let mut output = [0u8; 5];
            let mut size = output.len() as DWORD;
            let mut connect = |resource| {
                WNetUseConnectionA(
                    std::ptr::null_mut(),
                    resource,
                    std::ptr::null(),
                    std::ptr::null(),
                    CONNECT_UPDATE_PROFILE | CONNECT_TEMPORARY,
                    output.as_mut_ptr(),
                    &mut size,
                    std::ptr::null_mut(),
                )
            };
            assert_eq!(connect(&mut nr), WN_BAD_DEV_TYPE);
            nr.dw_type = RESOURCETYPE_ANY;
            assert_eq!(connect(&mut nr), WN_SUCCESS);
            assert_eq!(&output, b"LPT7\0");
            let mut by_number = [0u8; 5];
            assert_eq!(
                NPSDeviceGetStringA(7, RESOURCETYPE_PRINT, by_number.as_mut_ptr(), &mut size),
                WN_SUCCESS
            );
            assert_eq!(by_number, output);
            let mut share = [0u8; 32];
            size = share.len() as DWORD;
            assert_eq!(
                WNetGetConnectionA(by_number.as_ptr(), share.as_mut_ptr(), &mut size),
                WN_SUCCESS
            );
            assert_eq!(from_ansi(&share), r"\\files\print");
            let mut info_buf = [0u8; 256];
            let mut cap = info_buf.len() as DWORD;
            assert_eq!(
                WNetGetResourceInformationA(
                    &mut nr,
                    info_buf.as_mut_ptr().cast(),
                    &mut cap,
                    std::ptr::null_mut()
                ),
                WN_SUCCESS
            );
            let info = info_buf.as_ptr().cast::<NetResourceA>().read_unaligned();
            assert_eq!(info.dw_type, RESOURCETYPE_PRINT);
            assert_eq!(WNetCancelConnectionA(local.as_ptr(), TRUE), WN_SUCCESS);
            assert_eq!(
                WNetRestoreConnectionA(std::ptr::null_mut(), by_number.as_ptr()),
                WN_NOT_CONNECTED
            );
        }
    }

    #[test]
    fn resource_queries_pack_unaligned_utf16_paths_and_follow_the_provider_hierarchy() {
        unsafe {
            let mut path = to_wide(r"\\?\UNC\files\δ\data\📦");
            let mut provider = to_wide("microsoft windows network");
            let mut request = NetResourceW {
                dw_scope: RESOURCE_GLOBALNET,
                dw_type: RESOURCETYPE_ANY,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: std::ptr::null_mut(),
                lp_remote_name: path.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: provider.as_mut_ptr(),
            };
            let mut storage = [u64::MAX; 64];
            let base = storage.as_mut_ptr().cast::<u8>().add(1);
            let mut system = path.as_mut_ptr();
            let mut size = 1;
            assert_eq!(
                WNetGetResourceInformationW(&mut request, base.cast(), &mut size, &mut system),
                WN_MORE_DATA
            );
            let units = to_wide(r"\\files\δ").len()
                + to_wide(DEFAULT_PROVIDER_NAME).len()
                + to_wide(r"\data\📦").len();
            assert_eq!(size as usize, size_of::<NetResourceW>() + 2 * units);
            assert_eq!(storage, [u64::MAX; 64]);
            assert_eq!(system, path.as_mut_ptr());
            assert_eq!(
                WNetGetResourceInformationW(&mut request, base.cast(), &mut size, &mut system),
                WN_SUCCESS
            );
            let result = base.cast::<NetResourceW>().read_unaligned();
            assert_eq!(result.dw_scope, 0);
            assert_eq!(result.dw_type, RESOURCETYPE_DISK);
            assert_eq!(result.dw_display_type, RESOURCEDISPLAYTYPE_SHARE);
            assert_eq!(
                read_wide_opt(result.lp_remote_name).as_deref(),
                Some(r"\\files\δ")
            );
            assert_eq!(
                read_wide_opt(result.lp_provider).as_deref(),
                Some(DEFAULT_PROVIDER_NAME)
            );
            assert_eq!(read_wide_opt(system).as_deref(), Some(r"\data\📦"));
            assert_eq!(base.add(size as usize).read(), 0xff);

            // The complete input must be captured before replacing it in place.
            for (display, expected) in [
                (RESOURCEDISPLAYTYPE_SERVER, Some(r"\\files")),
                (RESOURCEDISPLAYTYPE_NETWORK, None),
            ] {
                size = 511;
                assert_eq!(
                    WNetGetResourceParentW(base.cast(), base.cast(), &mut size),
                    WN_SUCCESS
                );
                let parent = base.cast::<NetResourceW>().read_unaligned();
                assert_eq!(parent.dw_scope, 0);
                assert_eq!(parent.dw_display_type, display);
                assert_eq!(parent.dw_usage, RESOURCEUSAGE_CONTAINER);
                assert_eq!(read_wide_opt(parent.lp_remote_name).as_deref(), expected);
            }
        }
    }

    #[test]
    fn resource_queries_reject_unknown_providers_types_and_device_names() {
        unsafe {
            let mut remote = *b"\\\\files\\data\0";
            let mut unknown = *b"unknown\0";
            let mut nr = NetResourceA {
                dw_scope: 0,
                dw_type: RESOURCETYPE_ANY,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: std::ptr::null_mut(),
                lp_remote_name: remote.as_mut_ptr(),
                lp_comment: std::ptr::null_mut(),
                lp_provider: unknown.as_mut_ptr(),
            };
            let mut output = [0xccu8; 256];
            let mut cap = output.len() as DWORD;
            let mut suffix = remote.as_mut_ptr();
            let dst = output.as_mut_ptr().cast();
            assert_eq!(
                WNetGetResourceParentA(&mut nr, dst, &mut cap),
                WN_BAD_PROVIDER
            );
            assert_eq!(
                WNetGetResourceInformationA(&mut nr, dst, &mut cap, &mut suffix),
                WN_BAD_PROVIDER
            );
            nr.lp_provider = std::ptr::null_mut();
            nr.dw_type = RESOURCETYPE_PRINT;
            assert_eq!(
                WNetGetResourceInformationA(&mut nr, dst, &mut cap, &mut suffix),
                WN_BAD_DEV_TYPE
            );
            nr.dw_type = RESOURCETYPE_DISK;
            let mut pipe = *b"\\\\.\\pipe\\name\0";
            nr.lp_remote_name = pipe.as_mut_ptr();
            assert_eq!(
                WNetGetResourceInformationA(&mut nr, dst, &mut cap, &mut suffix),
                WN_BAD_NETNAME
            );
            assert_eq!(output, [0xcc; 256]);
            assert_eq!(cap, 256);
            assert_eq!(suffix, remote.as_mut_ptr());

            let mut server = *b"\\\\files\0";
            nr.lp_remote_name = server.as_mut_ptr();
            nr.dw_type = RESOURCETYPE_ANY;
            assert_eq!(
                WNetGetResourceInformationA(&mut nr, dst, &mut cap, &mut suffix),
                WN_SUCCESS
            );
            let info = dst.cast::<NetResourceA>().read_unaligned();
            assert_eq!(info.dw_display_type, RESOURCEDISPLAYTYPE_SERVER);
            assert_eq!(info.dw_usage, RESOURCEUSAGE_CONTAINER);
            assert!(suffix.is_null());
        }
    }
}
