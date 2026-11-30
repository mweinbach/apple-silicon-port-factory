// Ported from Wine 11.23 dlls/mpr/ (LGPL-2.1-or-later)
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

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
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
pub const WNNC_DLG_GETRESOURCEPARENT: DWORD = 0x0000_0200;
pub const WNNC_DLG_GETRESOURCEINFORMATION: DWORD = 0x0000_0800;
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
pub const WN_NO_NET_OR_BAD_PATH: DWORD = 1203;
pub const WN_BAD_PROVIDER: DWORD = 1204;
pub const WN_NOT_CONTAINER: DWORD = 1207;
pub const WN_NO_MORE_DEVICES: DWORD = 1248;
pub const WN_NO_NETWORK: DWORD = 1222;
pub const WN_CANCEL: DWORD = 1223;
pub const WN_NOT_CONNECTED: DWORD = 2250;

const DEFAULT_PROVIDER_NAME: &str = "Microsoft Windows Network";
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
    local_name: Option<String>,
    remote_name: String,
    comment: String,
    provider: String,
    user_name: Option<String>,
    resource_type: DWORD,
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
    /// Persistent remembered connections (when `CONNECT_UPDATE_PROFILE` is used).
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

fn current_posix_username() -> String {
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

fn is_valid_drive_device(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn is_valid_local_device(name: &str) -> bool {
    if is_valid_drive_device(name) {
        return true;
    }
    let up = name.to_ascii_uppercase();
    if let Some(rest) = up.strip_prefix("LPT") {
        let rest = rest.strip_suffix(':').unwrap_or(rest);
        return rest.len() == 1 && matches!(rest.as_bytes()[0], b'1'..=b'9');
    }
    false
}

fn canonical_key(name: &str) -> String {
    name.to_ascii_uppercase()
}

fn is_known_provider(name: &str) -> bool {
    name.eq_ignore_ascii_case(DEFAULT_PROVIDER_NAME)
}

fn finish_wnet(code: DWORD) -> DWORD {
    if code != WN_SUCCESS {
        set_last_error(code);
    }
    code
}

/// Split a UNC path like `\\server\share\dir\file` into
/// `(connection_name: "\\\\server\\share", remaining: "\\dir\\file")`.
fn split_unc_share(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix("\\\\")?;
    let mut parts = rest.splitn(3, '\\');
    let server = parts.next()?;
    let share = parts.next()?;
    if server.is_empty() || share.is_empty() {
        return None;
    }
    let conn = format!("\\\\{server}\\{share}");
    let rem = match parts.next() {
        Some(tail) if !tail.is_empty() => format!("\\{tail}"),
        _ => String::new(),
    };
    Some((conn, rem))
}

fn resolve_universal_parts(
    local_path: &str,
) -> Result<(String, String, String), DWORD> {
    if local_path.is_empty() {
        return Err(WN_BAD_VALUE);
    }
    if let Some((conn, rem)) = split_unc_share(local_path) {
        let univ = if rem.is_empty() {
            conn.clone()
        } else {
            format!("{conn}{rem}")
        };
        return Ok((univ, conn, rem));
    }
    let bytes = local_path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive_key = format!("{}:", (bytes[0] as char).to_ascii_uppercase());
        let tail = &local_path[2..];
        let state = mpr_state().lock().unwrap();
        if let Some(conn) = state.active.get(&drive_key) {
            let base = conn.remote_name.trim_end_matches('\\').to_string();
            let rem = if tail.is_empty() {
                String::new()
            } else if tail.starts_with('\\') {
                tail.to_string()
            } else {
                format!("\\{tail}")
            };
            let univ = format!("{base}{rem}");
            return Ok((univ, base, rem));
        }
        return Err(WN_NOT_CONNECTED);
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
) -> Result<(Option<String>, String), DWORD> {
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
    let effective_type = match res_type {
        RESOURCETYPE_ANY | RESOURCETYPE_DISK => RESOURCETYPE_DISK,
        RESOURCETYPE_PRINT => RESOURCETYPE_PRINT,
        _ => return Err(WN_BAD_DEV_TYPE),
    };

    let mut state = mpr_state().lock().unwrap();
    let local_clean = local_name.filter(|s| !s.is_empty());

    let assigned_local = if let Some(loc) = local_clean {
        if !is_valid_local_device(&loc) {
            return Err(WN_BAD_LOCALNAME);
        }
        let key = canonical_key(&loc);
        if state.active.contains_key(&key) {
            return Err(WN_ALREADY_CONNECTED);
        }
        Some(key)
    } else if (flags & CONNECT_REDIRECT) != 0 {
        if effective_type != RESOURCETYPE_DISK {
            return Err(WN_BAD_DEV_TYPE);
        }
        let mut chosen = None;
        for letter in (b'D'..=b'Z').rev() {
            let candidate = format!("{}:", letter as char);
            if !state.active.contains_key(&candidate) {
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
        local_name: assigned_local.clone(),
        remote_name: remote.clone(),
        comment: comment.unwrap_or_default(),
        provider: DEFAULT_PROVIDER_NAME.to_string(),
        user_name: user_name.filter(|s| !s.is_empty()),
        resource_type: effective_type,
    };

    state.active.insert(key.clone(), conn.clone());
    if (flags & CONNECT_UPDATE_PROFILE) != 0 {
        state.remembered.insert(key, conn);
    }

    Ok((assigned_local, remote))
}

fn cancel_connection_impl(name: &str, flags: DWORD) -> DWORD {
    if name.is_empty() {
        return WN_NOT_CONNECTED;
    }
    let key = canonical_key(name);
    let mut state = mpr_state().lock().unwrap();
    let removed_active = state.active.remove(&key).is_some();
    let removed_rem = if (flags & CONNECT_UPDATE_PROFILE) != 0 {
        state.remembered.remove(&key).is_some()
    } else {
        false
    };
    if removed_active || removed_rem {
        WN_SUCCESS
    } else {
        WN_NOT_CONNECTED
    }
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

pub unsafe extern "win64" fn WNetUseConnectionA(
    _hwnd_owner: HWND,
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

    // Pre-check output access name buffer size if provided
    if !lp_access_name.is_null() && !lp_buffer_size.is_null() {
        let cap = std::ptr::read_unaligned(lp_buffer_size);
        if cap > 0 {
            let expected_len = if let Some(ref l) = local {
                if !l.is_empty() {
                    l.len() + 1
                } else if (dw_flags & CONNECT_REDIRECT) != 0 {
                    3
                } else {
                    remote.as_ref().map(|r| r.len() + 1).unwrap_or(1)
                }
            } else if (dw_flags & CONNECT_REDIRECT) != 0 {
                3
            } else {
                remote.as_ref().map(|r| r.len() + 1).unwrap_or(1)
            };
            if (cap as usize) < expected_len {
                std::ptr::write_unaligned(lp_buffer_size, expected_len as DWORD);
                return finish_wnet(WN_MORE_DATA);
            }
        }
    }

    match add_connection_impl(nr.dw_type, local, remote, comment, provider, user, dw_flags) {
        Ok((assigned_local, remote_name)) => {
            if !lp_access_name.is_null() && !lp_buffer_size.is_null() {
                let cap = std::ptr::read_unaligned(lp_buffer_size);
                if cap > 0 {
                    let out = assigned_local.as_deref().unwrap_or(remote_name.as_str());
                    let wr = write_ansi_sized(out, lp_access_name, lp_buffer_size);
                    if wr != WN_SUCCESS {
                        return finish_wnet(wr);
                    }
                    if assigned_local.is_some() && !lp_result.is_null() {
                        std::ptr::write_unaligned(lp_result, CONNECT_LOCALDRIVE);
                    }
                }
            }
            WN_SUCCESS
        }
        Err(e) => finish_wnet(e),
    }
}

pub unsafe extern "win64" fn WNetUseConnectionW(
    _hwnd_owner: HWND,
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

    if !lp_access_name.is_null() && !lp_buffer_size.is_null() {
        let cap = std::ptr::read_unaligned(lp_buffer_size);
        if cap > 0 {
            let expected_chars = if let Some(ref l) = local {
                if !l.is_empty() {
                    l.encode_utf16().count() + 1
                } else if (dw_flags & CONNECT_REDIRECT) != 0 {
                    3
                } else {
                    remote.as_ref().map(|r| r.encode_utf16().count() + 1).unwrap_or(1)
                }
            } else if (dw_flags & CONNECT_REDIRECT) != 0 {
                3
            } else {
                remote.as_ref().map(|r| r.encode_utf16().count() + 1).unwrap_or(1)
            };
            if (cap as usize) < expected_chars {
                std::ptr::write_unaligned(lp_buffer_size, expected_chars as DWORD);
                return finish_wnet(WN_MORE_DATA);
            }
        }
    }

    match add_connection_impl(nr.dw_type, local, remote, comment, provider, user, dw_flags) {
        Ok((assigned_local, remote_name)) => {
            if !lp_access_name.is_null() && !lp_buffer_size.is_null() {
                let cap = std::ptr::read_unaligned(lp_buffer_size);
                if cap > 0 {
                    let out = assigned_local.as_deref().unwrap_or(remote_name.as_str());
                    let wr = write_wide_sized(out, lp_access_name, lp_buffer_size);
                    if wr != WN_SUCCESS {
                        return finish_wnet(wr);
                    }
                    if assigned_local.is_some() && !lp_result.is_null() {
                        std::ptr::write_unaligned(lp_result, CONNECT_LOCALDRIVE);
                    }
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
    finish_wnet(cancel_connection_impl(&name, dw_flags))
}

pub unsafe extern "win64" fn WNetCancelConnection2W(
    lp_name: LPCWSTR,
    dw_flags: DWORD,
    _f_force: BOOL,
) -> DWORD {
    let Some(name) = read_wide_opt(lp_name) else {
        return finish_wnet(WN_NOT_CONNECTED);
    };
    finish_wnet(cancel_connection_impl(&name, dw_flags))
}

pub unsafe extern "win64" fn WNetClearConnections(_hwnd_owner: HWND) -> DWORD {
    mpr_state().lock().unwrap().active.clear();
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetRestoreConnectionA(
    _hwnd_owner: HWND,
    lpsz_device: LPCSTR,
) -> DWORD {
    let Some(name) = read_ansi_opt(lpsz_device) else {
        return finish_wnet(WN_BAD_LOCALNAME);
    };
    let key = canonical_key(&name);
    let mut state = mpr_state().lock().unwrap();
    if let Some(conn) = state.remembered.get(&key).cloned() {
        state.active.insert(key, conn);
        return WN_SUCCESS;
    }
    finish_wnet(WN_NOT_CONNECTED)
}

pub unsafe extern "win64" fn WNetRestoreConnectionW(
    _hwnd_owner: HWND,
    lpsz_device: LPCWSTR,
) -> DWORD {
    let Some(name) = read_wide_opt(lpsz_device) else {
        return finish_wnet(WN_BAD_LOCALNAME);
    };
    let key = canonical_key(&name);
    let mut state = mpr_state().lock().unwrap();
    if let Some(conn) = state.remembered.get(&key).cloned() {
        state.active.insert(key, conn);
        return WN_SUCCESS;
    }
    finish_wnet(WN_NOT_CONNECTED)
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
    if !is_valid_local_device(&local) {
        return finish_wnet(WN_BAD_LOCALNAME);
    }
    let key = canonical_key(&local);
    let remote = {
        let state = mpr_state().lock().unwrap();
        state.active.get(&key).map(|c| c.remote_name.clone())
    };
    match remote {
        Some(r) => finish_wnet(write_ansi_sized(&r, lp_remote_name, lpn_length)),
        None => finish_wnet(WN_NOT_CONNECTED),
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
    if !is_valid_local_device(&local) {
        return finish_wnet(WN_BAD_LOCALNAME);
    }
    let key = canonical_key(&local);
    let remote = {
        let state = mpr_state().lock().unwrap();
        state.active.get(&key).map(|c| c.remote_name.clone())
    };
    match remote {
        Some(r) => finish_wnet(write_wide_sized(&r, lp_remote_name, lpn_length)),
        None => finish_wnet(WN_NOT_CONNECTED),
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
        WNNC_DIALOG => WNNC_DLG_GETRESOURCEPARENT | WNNC_DLG_GETRESOURCEINFORMATION,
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
    let Some(remote) = read_ansi_opt(nr.lp_remote_name) else {
        return finish_wnet(WN_NO_NET_OR_BAD_PATH);
    };
    let Some((conn, rem)) = split_unc_share(&remote) else {
        return finish_wnet(WN_NO_NET_OR_BAD_PATH);
    };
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
            dw_scope: RESOURCE_GLOBALNET,
            dw_type: RESOURCETYPE_DISK,
            dw_display_type: RESOURCEDISPLAYTYPE_SHARE,
            dw_usage: RESOURCEUSAGE_CONNECTABLE,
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
    let Some(remote) = read_wide_opt(nr.lp_remote_name) else {
        return finish_wnet(WN_NO_NET_OR_BAD_PATH);
    };
    let Some((conn, rem)) = split_unc_share(&remote) else {
        return finish_wnet(WN_NO_NET_OR_BAD_PATH);
    };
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
            dw_scope: RESOURCE_GLOBALNET,
            dw_type: RESOURCETYPE_DISK,
            dw_display_type: RESOURCEDISPLAYTYPE_SHARE,
            dw_usage: RESOURCEUSAGE_CONNECTABLE,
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
    let Some(remote) = read_ansi_opt(nr.lp_remote_name) else {
        return finish_wnet(WN_NO_NETWORK);
    };
    let (parent_remote, display_type) = if let Some((conn, _)) = split_unc_share(&remote) {
        let server_only = conn
            .strip_prefix("\\\\")
            .and_then(|s| s.split('\\').next())
            .map(|srv| format!("\\\\{srv}"));
        (server_only, RESOURCEDISPLAYTYPE_SERVER)
    } else if remote.starts_with("\\\\") {
        (None, RESOURCEDISPLAYTYPE_NETWORK)
    } else {
        return finish_wnet(WN_NO_NETWORK);
    };

    let item = NetResourceItem {
        scope: RESOURCE_GLOBALNET,
        res_type: RESOURCETYPE_ANY,
        display_type,
        usage: RESOURCEUSAGE_CONTAINER,
        local_name: None,
        remote_name: parent_remote,
        comment: None,
        provider: Some(DEFAULT_PROVIDER_NAME.to_string()),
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
    let Some(remote) = read_wide_opt(nr.lp_remote_name) else {
        return finish_wnet(WN_NO_NETWORK);
    };
    let (parent_remote, display_type) = if let Some((conn, _)) = split_unc_share(&remote) {
        let server_only = conn
            .strip_prefix("\\\\")
            .and_then(|s| s.split('\\').next())
            .map(|srv| format!("\\\\{srv}"));
        (server_only, RESOURCEDISPLAYTYPE_SERVER)
    } else if remote.starts_with("\\\\") {
        (None, RESOURCEDISPLAYTYPE_NETWORK)
    } else {
        return finish_wnet(WN_NO_NETWORK);
    };

    let item = NetResourceItem {
        scope: RESOURCE_GLOBALNET,
        res_type: RESOURCETYPE_ANY,
        display_type,
        usage: RESOURCEUSAGE_CONTAINER,
        local_name: None,
        remote_name: parent_remote,
        comment: None,
        provider: Some(DEFAULT_PROVIDER_NAME.to_string()),
    };
    let (status, _) = pack_enum_items_w(&[item], 1, lp_buffer as *mut u8, lpcb_buffer);
    finish_wnet(status)
}

// ---------------------------------------------------------------------------
// Multinet & interactive dialog entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MultinetGetConnectionPerformanceA(
    lp_net_resource: *mut NetResourceA,
    lp_net_connect_info: *mut NetConnectInfoStruct,
) -> DWORD {
    if lp_net_resource.is_null() || lp_net_connect_info.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let info = std::ptr::read_unaligned(lp_net_connect_info);
    if (info.cb_structure as usize) < size_of::<NetConnectInfoStruct>() {
        return finish_wnet(WN_BAD_VALUE);
    }
    let nr = std::ptr::read_unaligned(lp_net_resource);
    let local = read_ansi_opt(nr.lp_local_name).filter(|s| !s.is_empty());
    let remote = read_ansi_opt(nr.lp_remote_name).filter(|s| !s.is_empty());
    let connected = {
        let state = mpr_state().lock().unwrap();
        local
            .as_deref()
            .is_some_and(|l| state.active.contains_key(&canonical_key(l)))
            || remote
                .as_deref()
                .is_some_and(|r| state.active.contains_key(&canonical_key(r)))
    };
    if !connected {
        return finish_wnet(WN_NOT_CONNECTED);
    }
    std::ptr::write_unaligned(
        lp_net_connect_info,
        NetConnectInfoStruct {
            cb_structure: size_of::<NetConnectInfoStruct>() as DWORD,
            dw_flags: WNCON_FORNETCARD,
            dw_speed: 100_000, // 10 Mbps in 100 bps units
            dw_delay: 0,
            dw_opt_data_size: 4096,
        },
    );
    WN_NO_ERROR
}

pub unsafe extern "win64" fn MultinetGetConnectionPerformanceW(
    lp_net_resource: *mut NetResourceW,
    lp_net_connect_info: *mut NetConnectInfoStruct,
) -> DWORD {
    if lp_net_resource.is_null() || lp_net_connect_info.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let info = std::ptr::read_unaligned(lp_net_connect_info);
    if (info.cb_structure as usize) < size_of::<NetConnectInfoStruct>() {
        return finish_wnet(WN_BAD_VALUE);
    }
    let nr = std::ptr::read_unaligned(lp_net_resource);
    let local = read_wide_opt(nr.lp_local_name).filter(|s| !s.is_empty());
    let remote = read_wide_opt(nr.lp_remote_name).filter(|s| !s.is_empty());
    let connected = {
        let state = mpr_state().lock().unwrap();
        local
            .as_deref()
            .is_some_and(|l| state.active.contains_key(&canonical_key(l)))
            || remote
                .as_deref()
                .is_some_and(|r| state.active.contains_key(&canonical_key(r)))
    };
    if !connected {
        return finish_wnet(WN_NOT_CONNECTED);
    }
    std::ptr::write_unaligned(
        lp_net_connect_info,
        NetConnectInfoStruct {
            cb_structure: size_of::<NetConnectInfoStruct>() as DWORD,
            dw_flags: WNCON_FORNETCARD,
            dw_speed: 100_000,
            dw_delay: 0,
            dw_opt_data_size: 4096,
        },
    );
    WN_NO_ERROR
}

pub extern "win64" fn MultinetGetErrorTextA(_x: DWORD, _y: DWORD, _z: DWORD) -> DWORD {
    0
}

pub extern "win64" fn MultinetGetErrorTextW(_x: DWORD, _y: DWORD, _z: DWORD) -> DWORD {
    0
}

pub extern "win64" fn WNetConnectionDialog(_hwnd: HWND, _dw_type: DWORD) -> DWORD {
    finish_wnet(WN_CANCEL)
}

pub extern "win64" fn WNetConnectionDialog1A(_lp_conn_dlg: LPVOID) -> DWORD {
    finish_wnet(WN_CANCEL)
}

pub extern "win64" fn WNetConnectionDialog1W(_lp_conn_dlg: LPVOID) -> DWORD {
    finish_wnet(WN_CANCEL)
}

pub extern "win64" fn WNetDisconnectDialog(_hwnd: HWND, _dw_type: DWORD) -> DWORD {
    finish_wnet(WN_CANCEL)
}

pub extern "win64" fn WNetDisconnectDialog1A(_lp_disc_dlg: LPVOID) -> DWORD {
    finish_wnet(WN_CANCEL)
}

pub extern "win64" fn WNetDisconnectDialog1W(_lp_disc_dlg: LPVOID) -> DWORD {
    finish_wnet(WN_CANCEL)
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
    fn connection_lifecycle_w_and_a() {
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
            assert!(perf.dw_speed > 0);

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
}
