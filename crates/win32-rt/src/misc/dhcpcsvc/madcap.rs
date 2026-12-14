//! MADCAP client initialization, request identifiers, and guest-local multicast
//! scope/lease management (RFC 2730 / `madcapcl.h`).
//!
//! Wine 12.0-rc2 `dlls/dhcpcsvc/dhcpcsvc.spec` lists only the export names.
//! Signatures, layouts, and contracts follow MinGW-w64 `madcapcl.h` and
//! Microsoft Learn documentation for `McastApiStartup`, `McastApiCleanup`,
//! `McastGenUID`, `McastEnumerateScopes`, `McastRequestAddress`,
//! `McastRenewAddress`, and `McastReleaseAddress`.
//!
//! Scopes are loaded strictly from configured guest registry entries under
//! `HKLM\SYSTEM\CurrentControlSet\Services\Dhcp\Parameters\McastScopes\<name>`.
//! When no guest scopes are configured, no default scopes or leases are
//! fabricated, and host network interfaces/leases are never touched.

use super::{DWORD, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_SUCCESS};
use crate::advapi32::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory::inaccessible;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{BOOL, FALSE, HANDLE, LONG, WORD};
use std::collections::BTreeSet;
use std::mem::size_of;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MCAST_API_CURRENT_VERSION: DWORD = 1;
const MCAST_CLIENT_ID_LEN: usize = 17;
const MCAST_MAX_CLIENT_ID_LEN: usize = 256;

const AF_INET: u16 = 2;
const AF_INET6: u16 = 23;

const ERROR_FILE_NOT_FOUND: DWORD = 2;
const ERROR_NOT_READY: DWORD = 21;
const ERROR_INSUFFICIENT_BUFFER: DWORD = 122;
const ERROR_ALREADY_EXISTS: DWORD = 183;
const ERROR_NO_DATA: DWORD = 232;
const ERROR_MORE_DATA: DWORD = 234;
const ERROR_NO_MORE_ITEMS: DWORD = 259;
const ERROR_NO_SYSTEM_RESOURCES: DWORD = 1450;

const HKEY_LOCAL_MACHINE: usize = 0x8000_0002;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_ENUMERATE_SUB_KEYS: u32 = 0x0008;
const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;

const MCAST_SCOPES_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Services\Dhcp\Parameters\McastScopes";
const DEFAULT_LEASE_DURATION: u32 = 3600;
const DEFAULT_MAX_LEASE_DURATION: u32 = 86_400;
const MAX_SCOPES: usize = 256;
const MAX_LEASES: usize = 4096;

// DHCP has a separate client lifetime. Pair each successful MADCAP startup
// with a cleanup, including when multiple components share the same process.
static USERS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// ABI structures (madcapcl.h on Win64)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IpngAddress {
    pub words: [u32; 4],
}

impl IpngAddress {
    fn from_v4(ip: Ipv4Addr) -> Self {
        Self {
            words: [u32::from_ne_bytes(ip.octets()), 0, 0, 0],
        }
    }

    fn from_v6(ip: Ipv6Addr) -> Self {
        let b = ip.octets();
        Self {
            words: [
                u32::from_ne_bytes([b[0], b[1], b[2], b[3]]),
                u32::from_ne_bytes([b[4], b[5], b[6], b[7]]),
                u32::from_ne_bytes([b[8], b[9], b[10], b[11]]),
                u32::from_ne_bytes([b[12], b[13], b[14], b[15]]),
            ],
        }
    }

    fn to_v6_bytes(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        for (i, w) in self.words.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&w.to_ne_bytes());
        }
        out
    }

    fn as_u128(self, family: u16) -> u128 {
        match family {
            AF_INET => u32::from_be_bytes(self.words[0].to_ne_bytes()) as u128,
            AF_INET6 => u128::from_be_bytes(self.to_v6_bytes()),
            _ => 0,
        }
    }

    fn is_zero(self, family: u16) -> bool {
        match family {
            AF_INET => self.words[0] == 0,
            AF_INET6 => self.words == [0; 4],
            _ => true,
        }
    }
}

#[repr(C)]
pub struct McastClientUid {
    pub client_uid: *mut u8,
    pub client_uid_length: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct McastScopeCtx {
    pub scope_id: IpngAddress,
    pub interface: IpngAddress,
    pub server_id: IpngAddress,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct McastUnicodeString {
    pub length: WORD,
    pub maximum_length: WORD,
    pub buffer: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct McastScopeEntry {
    pub scope_ctx: McastScopeCtx,
    pub last_addr: IpngAddress,
    pub ttl: DWORD,
    pub scope_desc: McastUnicodeString,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct McastLeaseRequest {
    pub lease_start_time: LONG,
    pub max_lease_start_time: LONG,
    pub lease_duration: DWORD,
    pub min_lease_duration: DWORD,
    pub server_address: IpngAddress,
    pub min_addr_count: WORD,
    pub addr_count: WORD,
    pub p_addr_buf: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct McastLeaseResponse {
    pub lease_start_time: LONG,
    pub lease_end_time: LONG,
    pub server_address: IpngAddress,
    pub addr_count: WORD,
    pub p_addr_buf: *mut u8,
}

// ---------------------------------------------------------------------------
// Process-local MADCAP scope cache and lease table
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ConfiguredScope {
    family: u16,
    scope_id: IpngAddress,
    last_addr: IpngAddress,
    interface: IpngAddress,
    server_id: IpngAddress,
    first_num: u128,
    last_num: u128,
    ttl: DWORD,
    desc: String,
    default_lease_duration: u32,
    max_lease_duration: u32,
}

impl ConfiguredScope {
    fn matches_ctx(&self, ctx: &McastScopeCtx) -> bool {
        self.scope_id.as_u128(self.family) == ctx.scope_id.as_u128(self.family)
            && self.server_id.as_u128(self.family) == ctx.server_id.as_u128(self.family)
            && (ctx.interface.is_zero(self.family)
                || self.interface.as_u128(self.family) == ctx.interface.as_u128(self.family))
    }

    fn same_identity(&self, other: &ConfiguredScope) -> bool {
        self.family == other.family
            && self.scope_id.as_u128(self.family) == other.scope_id.as_u128(self.family)
            && self.server_id.as_u128(self.family) == other.server_id.as_u128(self.family)
            && self.interface.as_u128(self.family) == other.interface.as_u128(self.family)
    }
}

#[derive(Clone, Debug)]
struct ActiveLease {
    family: u16,
    client_uid: Vec<u8>,
    scope_id: IpngAddress,
    interface: IpngAddress,
    server_id: IpngAddress,
    addresses: Vec<u128>,
    end_time: i64,
}

#[derive(Default)]
struct MadcapState {
    cached_v4: Option<Vec<ConfiguredScope>>,
    cached_v6: Option<Vec<ConfiguredScope>>,
    leases: Vec<ActiveLease>,
}

impl MadcapState {
    fn purge_expired(&mut self, now: i64) {
        self.leases.retain(|l| l.end_time > now);
    }

    fn cached_mut(&mut self, family: u16) -> &mut Option<Vec<ConfiguredScope>> {
        if family == AF_INET {
            &mut self.cached_v4
        } else {
            &mut self.cached_v6
        }
    }

    fn clear_caches(&mut self) {
        self.cached_v4 = None;
        self.cached_v6 = None;
    }
}

fn scopes_for_enum(family: u16, requery: bool) -> Vec<ConfiguredScope> {
    if !requery {
        let st = madcap_state().lock().unwrap_or_else(|e| e.into_inner());
        let cached = if family == AF_INET {
            &st.cached_v4
        } else {
            &st.cached_v6
        };
        if let Some(list) = cached {
            return list.clone();
        }
    }
    let loaded = load_configured_scopes(family);
    let mut st = madcap_state().lock().unwrap_or_else(|e| e.into_inner());
    *st.cached_mut(family) = Some(loaded.clone());
    loaded
}

fn madcap_state() -> &'static Mutex<MadcapState> {
    static STATE: OnceLock<Mutex<MadcapState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(MadcapState::default()))
}

// ---------------------------------------------------------------------------
// RAII helpers and guest registry scope loader
// ---------------------------------------------------------------------------

struct RestoreLastError(u32);

impl RestoreLastError {
    fn capture() -> Self {
        Self(last_error())
    }
}

impl Drop for RestoreLastError {
    fn drop(&mut self) {
        set_last_error(self.0);
    }
}

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

fn query_reg_string(key: HANDLE, value_name: &str) -> Option<String> {
    let name_w = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    let rc = unsafe { RegQueryValueExW(key, name_w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut len) };
    if rc != ERROR_SUCCESS || ty != REG_SZ || len < 2 || len > 65536 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let rc = unsafe {
        RegQueryValueExW(
            key,
            name_w.as_ptr(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    if rc != ERROR_SUCCESS || ty != REG_SZ {
        return None;
    }
    buf.truncate(len as usize);
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16(&units[..end]).ok()
}

fn query_reg_dword(key: HANDLE, value_name: &str) -> Option<u32> {
    let name_w = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut buf = [0u8; 4];
    let mut len: u32 = 4;
    let rc = unsafe {
        RegQueryValueExW(
            key,
            name_w.as_ptr(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    if rc != ERROR_SUCCESS || ty != REG_DWORD || len != 4 {
        return None;
    }
    Some(u32::from_le_bytes(buf))
}

fn parse_scope_from_key(family: u16, subkey_name: &str, hkey: HANDLE) -> Option<ConfiguredScope> {
    let scope_id_str = query_reg_string(hkey, "ScopeID")?;
    let last_addr_str = query_reg_string(hkey, "LastAddr")?;
    let server_id_str = query_reg_string(hkey, "ServerID")?;
    let iface_str = query_reg_string(hkey, "Interface");

    let (scope_id, last_addr, server_id, interface, first_num, last_num) = match family {
        AF_INET => {
            let first: Ipv4Addr = scope_id_str.trim().parse().ok()?;
            let last: Ipv4Addr = last_addr_str.trim().parse().ok()?;
            let server: Ipv4Addr = server_id_str.trim().parse().ok()?;
            if !first.is_multicast() || !last.is_multicast() || server.is_unspecified() {
                return None;
            }
            let first_u = u32::from(first) as u128;
            let last_u = u32::from(last) as u128;
            if last_u < first_u {
                return None;
            }
            let iface = match iface_str {
                Some(ref s) if !s.trim().is_empty() => s.trim().parse::<Ipv4Addr>().ok()?,
                _ => Ipv4Addr::LOCALHOST,
            };
            (
                IpngAddress::from_v4(first),
                IpngAddress::from_v4(last),
                IpngAddress::from_v4(server),
                IpngAddress::from_v4(iface),
                first_u,
                last_u,
            )
        }
        AF_INET6 => {
            let first: Ipv6Addr = scope_id_str.trim().parse().ok()?;
            let last: Ipv6Addr = last_addr_str.trim().parse().ok()?;
            let server: Ipv6Addr = server_id_str.trim().parse().ok()?;
            if !first.is_multicast() || !last.is_multicast() || server.is_unspecified() {
                return None;
            }
            let first_u = u128::from(first);
            let last_u = u128::from(last);
            if last_u < first_u {
                return None;
            }
            let iface = match iface_str {
                Some(ref s) if !s.trim().is_empty() => s.trim().parse::<Ipv6Addr>().ok()?,
                _ => Ipv6Addr::LOCALHOST,
            };
            (
                IpngAddress::from_v6(first),
                IpngAddress::from_v6(last),
                IpngAddress::from_v6(server),
                IpngAddress::from_v6(iface),
                first_u,
                last_u,
            )
        }
        _ => return None,
    };

    let ttl = query_reg_dword(hkey, "TTL").unwrap_or(1);
    if ttl > 255 {
        return None;
    }

    let default_lease_duration = query_reg_dword(hkey, "DefaultLeaseDuration")
        .unwrap_or(DEFAULT_LEASE_DURATION);
    if default_lease_duration == 0 {
        return None;
    }
    let max_lease_duration = query_reg_dword(hkey, "MaxLeaseDuration")
        .unwrap_or_else(|| DEFAULT_MAX_LEASE_DURATION.max(default_lease_duration));
    if max_lease_duration < default_lease_duration {
        return None;
    }

    let desc = query_reg_string(hkey, "ScopeDesc").unwrap_or_else(|| subkey_name.to_owned());
    if desc.encode_utf16().count() > 32766 {
        return None;
    }

    Some(ConfiguredScope {
        family,
        scope_id,
        last_addr,
        interface,
        server_id,
        first_num,
        last_num,
        ttl,
        desc,
        default_lease_duration,
        max_lease_duration,
    })
}

fn load_configured_scopes(family: u16) -> Vec<ConfiguredScope> {
    let _teb = RestoreLastError::capture();
    let root_w = to_wide_z(MCAST_SCOPES_SUBKEY);
    let mut root: HANDLE = null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE as HANDLE,
            root_w.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS,
            &mut root,
        )
    };
    if rc != ERROR_SUCCESS || root.is_null() {
        return Vec::new();
    }
    let _root_guard = RegKeyGuard(root);

    let mut subkeys = Vec::new();
    let mut idx = 0u32;
    while subkeys.len() < MAX_SCOPES {
        let mut cap = 256u32;
        let mut name_buf = vec![0u16; cap as usize];
        let mut enum_rc = unsafe {
            RegEnumKeyExW(
                root,
                idx,
                name_buf.as_mut_ptr(),
                &mut cap,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if enum_rc == ERROR_MORE_DATA {
            cap = 4096;
            name_buf.resize(cap as usize, 0);
            enum_rc = unsafe {
                RegEnumKeyExW(
                    root,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut cap,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
        }
        if enum_rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if enum_rc != ERROR_SUCCESS {
            break;
        }
        let len = (cap as usize).min(name_buf.len());
        if let Ok(name) = String::from_utf16(&name_buf[..len]) {
            subkeys.push(name);
        }
        idx = idx.saturating_add(1);
    }

    subkeys.sort();

    let mut scopes = Vec::new();
    for name in subkeys {
        let name_w = to_wide_z(&name);
        let mut hsub: HANDLE = null_mut();
        let open_rc = unsafe { RegOpenKeyExW(root, name_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut hsub) };
        if open_rc != ERROR_SUCCESS || hsub.is_null() {
            continue;
        }
        let _sub_guard = RegKeyGuard(hsub);
        if let Some(scope) = parse_scope_from_key(family, &name, hsub) {
            if !scopes.iter().any(|s: &ConfiguredScope| s.same_identity(&scope)) {
                scopes.push(scope);
            }
        }
    }
    scopes
}

// ---------------------------------------------------------------------------
// Validation & address packing helpers
// ---------------------------------------------------------------------------

fn family_addr_len(family: u16) -> Option<usize> {
    match family {
        AF_INET => Some(4),
        AF_INET6 => Some(16),
        _ => None,
    }
}

fn current_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().min(i32::MAX as u64) as i64)
        .unwrap_or(1)
}

unsafe fn read_client_uid(request: *mut McastClientUid) -> Result<Vec<u8>, DWORD> {
    if request.is_null() || inaccessible(request as usize, 12, false).is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let ptr = addr_of!((*request).client_uid).read_unaligned();
    let len = addr_of!((*request).client_uid_length).read_unaligned() as usize;
    if ptr.is_null()
        || len < MCAST_CLIENT_ID_LEN
        || len > MCAST_MAX_CLIENT_ID_LEN
        || inaccessible(ptr as usize, len, false).is_some()
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut uid = vec![0u8; len];
    std::ptr::copy_nonoverlapping(ptr, uid.as_mut_ptr(), len);
    Ok(uid)
}

unsafe fn read_addr_list(
    family: u16,
    buf: *const u8,
    count: usize,
) -> Result<Vec<u128>, DWORD> {
    let elem = family_addr_len(family).ok_or(ERROR_INVALID_PARAMETER)?;
    let total = count.checked_mul(elem).ok_or(ERROR_INVALID_PARAMETER)?;
    if count == 0 || buf.is_null() || inaccessible(buf as usize, total, false).is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut raw = vec![0u8; total];
    std::ptr::copy_nonoverlapping(buf, raw.as_mut_ptr(), total);
    let mut out = Vec::with_capacity(count);
    for chunk in raw.chunks_exact(elem) {
        let v = if family == AF_INET {
            u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u128
        } else {
            let mut b = [0u8; 16];
            b.copy_from_slice(chunk);
            u128::from_be_bytes(b)
        };
        out.push(v);
    }
    Ok(out)
}

unsafe fn write_addr_list(family: u16, buf: *mut u8, addrs: &[u128]) -> Result<(), DWORD> {
    let elem = family_addr_len(family).ok_or(ERROR_INVALID_PARAMETER)?;
    let total = addrs.len().checked_mul(elem).ok_or(ERROR_INVALID_PARAMETER)?;
    if buf.is_null() || inaccessible(buf as usize, total, true).is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut raw = Vec::with_capacity(total);
    for &addr in addrs {
        if family == AF_INET {
            raw.extend_from_slice(&(addr as u32).to_be_bytes());
        } else {
            raw.extend_from_slice(&addr.to_be_bytes());
        }
    }
    std::ptr::copy_nonoverlapping(raw.as_ptr(), buf, raw.len());
    Ok(())
}

fn resolve_lease_window(
    now: i64,
    req: &McastLeaseRequest,
    scope: &ConfiguredScope,
) -> Result<(i64, i64), DWORD> {
    let start = if req.lease_start_time == 0 {
        now
    } else if req.lease_start_time < 0 {
        return Err(ERROR_INVALID_PARAMETER);
    } else {
        req.lease_start_time as i64
    };

    if req.max_lease_start_time != 0 {
        if req.max_lease_start_time < 0 || (req.max_lease_start_time as i64) < start {
            return Err(ERROR_INVALID_PARAMETER);
        }
    }

    if req.lease_duration != 0 && req.min_lease_duration > req.lease_duration {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if req.min_lease_duration > scope.max_lease_duration {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let desired = if req.lease_duration == 0 {
        scope.default_lease_duration
    } else {
        req.lease_duration
    };
    let granted_dur = desired.min(scope.max_lease_duration).max(req.min_lease_duration).max(1);
    let end = start
        .saturating_add(granted_dur as i64)
        .min(i32::MAX as i64);
    if end <= start {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok((start, end))
}

fn allocate_from_scope(
    scope: &ConfiguredScope,
    leased: &BTreeSet<u128>,
    requested: Option<&[u128]>,
    min_count: usize,
    max_count: usize,
) -> Result<Vec<u128>, DWORD> {
    if let Some(req_addrs) = requested {
        let mut seen = BTreeSet::new();
        for &a in req_addrs {
            if a < scope.first_num || a > scope.last_num || !seen.insert(a) {
                return Err(ERROR_INVALID_PARAMETER);
            }
        }
        let available: Vec<u128> = req_addrs
            .iter()
            .copied()
            .filter(|a| !leased.contains(a))
            .collect();
        if available.len() < min_count {
            return Err(ERROR_NO_DATA);
        }
        return Ok(available.into_iter().take(max_count).collect());
    }

    // Prefer a contiguous block of `max_count` addresses inside [first_num..=last_num].
    let mut cur = scope.first_num;
    while cur <= scope.last_num {
        let Some(run_end) = cur.checked_add((max_count - 1) as u128) else {
            break;
        };
        if run_end > scope.last_num {
            break;
        }
        if let Some(&blocker) = leased.range(cur..=run_end).next_back() {
            let Some(next) = blocker.checked_add(1) else {
                break;
            };
            cur = next;
        } else {
            return Ok((0..max_count).map(|i| cur + i as u128).collect());
        }
    }

    // Fallback: gather up to `max_count` available addresses in ascending order.
    let mut picked = Vec::with_capacity(max_count);
    let mut scan = scope.first_num;
    while scan <= scope.last_num && picked.len() < max_count {
        if !leased.contains(&scan) {
            picked.push(scan);
        }
        let Some(next) = scan.checked_add(1) else {
            break;
        };
        scan = next;
    }
    if picked.len() < min_count {
        return Err(ERROR_NO_DATA);
    }
    Ok(picked)
}

// ---------------------------------------------------------------------------
// Exported MADCAP APIs (dhcpcsvc.dll / madcapcl.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn McastApiStartup(version: *mut DWORD) -> DWORD {
    if version.is_null() || inaccessible(version as usize, 4, true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    let requested = version.read_unaligned();
    version.write_unaligned(MCAST_API_CURRENT_VERSION);
    if requested != 0 && requested != MCAST_API_CURRENT_VERSION {
        return ERROR_NOT_SUPPORTED;
    }
    match USERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1)) {
        Ok(_) => ERROR_SUCCESS,
        Err(_) => ERROR_NO_SYSTEM_RESOURCES,
    }
}

pub extern "win64" fn McastApiCleanup() {
    if let Ok(prev) = USERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
    {
        if prev == 1 {
            let mut st = madcap_state().lock().unwrap_or_else(|e| e.into_inner());
            st.clear_caches();
        }
    }
}

pub unsafe extern "win64" fn McastGenUID(request: *mut McastClientUid) -> DWORD {
    if USERS.load(Ordering::Acquire) == 0 {
        return ERROR_NOT_READY;
    }
    if request.is_null() || inaccessible(request as usize, 12, true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    let destination = addr_of!((*request).client_uid).read_unaligned();
    let length = addr_of_mut!((*request).client_uid_length);
    // The SDK requires preallocated storage. There is no size-query mode.
    if length.read_unaligned() < MCAST_CLIENT_ID_LEN as DWORD
        || destination.is_null()
        || inaccessible(destination as usize, MCAST_CLIENT_ID_LEN, true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }
    // RFC 2730 §2.4.1 random lease ID. Its initial type octet is zero, the
    // remaining 16 octets are fresh random bytes for this specific request.
    let mut id = [0; MCAST_CLIENT_ID_LEN];
    libc::arc4random_buf(id.as_mut_ptr().add(1).cast(), id.len() - 1);
    std::ptr::copy_nonoverlapping(id.as_ptr(), destination, id.len());
    length.write_unaligned(id.len() as DWORD);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn McastEnumerateScopes(
    addr_family: WORD,
    re_query: BOOL,
    p_scope_list: *mut McastScopeEntry,
    p_scope_len: *mut DWORD,
    p_scope_count: *mut DWORD,
) -> DWORD {
    if USERS.load(Ordering::Acquire) == 0 {
        return ERROR_NOT_READY;
    }
    if family_addr_len(addr_family).is_none()
        || p_scope_len.is_null()
        || inaccessible(p_scope_len as usize, 4, true).is_some()
        || p_scope_count.is_null()
        || inaccessible(p_scope_count as usize, 4, true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }

    let scopes = scopes_for_enum(addr_family, re_query != FALSE);

    if scopes.is_empty() {
        p_scope_len.write_unaligned(0);
        p_scope_count.write_unaligned(0);
        return ERROR_NO_DATA;
    }

    let count = scopes.len();
    let entry_array_bytes = match count.checked_mul(size_of::<McastScopeEntry>()) {
        Some(n) => n,
        None => return ERROR_NO_SYSTEM_RESOURCES,
    };

    let mut desc_utf16: Vec<Vec<u16>> = Vec::with_capacity(count);
    let mut total_bytes = entry_array_bytes;
    for s in &scopes {
        let wide: Vec<u16> = s.desc.encode_utf16().collect();
        let str_bytes = match wide.len().checked_add(1).and_then(|n| n.checked_mul(2)) {
            Some(n) => n,
            None => return ERROR_NO_SYSTEM_RESOURCES,
        };
        total_bytes = match total_bytes.checked_add(str_bytes) {
            Some(n) => n,
            None => return ERROR_NO_SYSTEM_RESOURCES,
        };
        desc_utf16.push(wide);
    }

    let Ok(required_dword) = DWORD::try_from(total_bytes) else {
        return ERROR_NO_SYSTEM_RESOURCES;
    };
    let count_dword = count as DWORD;
    let avail = p_scope_len.read_unaligned() as usize;

    if p_scope_list.is_null() || avail < total_bytes {
        p_scope_len.write_unaligned(required_dword);
        p_scope_count.write_unaligned(count_dword);
        return ERROR_MORE_DATA;
    }

    if inaccessible(p_scope_list as usize, total_bytes, true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }

    let base = p_scope_list as *mut u8;
    let mut str_off = entry_array_bytes;
    for (i, (scope, wide)) in scopes.iter().zip(desc_utf16.iter()).enumerate() {
        let str_ptr = base.add(str_off);
        let mut raw_str = Vec::with_capacity((wide.len() + 1) * 2);
        for &u in wide {
            raw_str.extend_from_slice(&u.to_le_bytes());
        }
        raw_str.extend_from_slice(&0u16.to_le_bytes());
        std::ptr::copy_nonoverlapping(raw_str.as_ptr(), str_ptr, raw_str.len());

        let mut entry: McastScopeEntry = std::mem::zeroed();
        entry.scope_ctx = McastScopeCtx {
            scope_id: scope.scope_id,
            interface: scope.interface,
            server_id: scope.server_id,
        };
        entry.last_addr = scope.last_addr;
        entry.ttl = scope.ttl;
        entry.scope_desc = McastUnicodeString {
            length: (wide.len() * 2) as WORD,
            maximum_length: raw_str.len() as WORD,
            buffer: str_ptr.cast(),
        };
        p_scope_list.add(i).write_unaligned(entry);
        str_off += raw_str.len();
    }

    p_scope_len.write_unaligned(required_dword);
    p_scope_count.write_unaligned(count_dword);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn McastRequestAddress(
    addr_family: WORD,
    p_request_id: *mut McastClientUid,
    p_scope_ctx: *mut McastScopeCtx,
    p_addr_request: *mut McastLeaseRequest,
    p_addr_response: *mut McastLeaseResponse,
) -> DWORD {
    if USERS.load(Ordering::Acquire) == 0 {
        return ERROR_NOT_READY;
    }
    if family_addr_len(addr_family).is_none() {
        return ERROR_INVALID_PARAMETER;
    }
    let uid = match read_client_uid(p_request_id) {
        Ok(u) => u,
        Err(e) => return e,
    };
    if p_scope_ctx.is_null()
        || inaccessible(p_scope_ctx as usize, size_of::<McastScopeCtx>(), false).is_some()
        || p_addr_request.is_null()
        || inaccessible(p_addr_request as usize, size_of::<McastLeaseRequest>(), false).is_some()
        || p_addr_response.is_null()
        || inaccessible(p_addr_response as usize, size_of::<McastLeaseResponse>(), true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }

    let scope_ctx = p_scope_ctx.read_unaligned();
    let req = p_addr_request.read_unaligned();
    let resp = p_addr_response.read_unaligned();

    if req.addr_count == 0 || req.min_addr_count > req.addr_count {
        return ERROR_INVALID_PARAMETER;
    }
    let min_count = if req.min_addr_count == 0 {
        req.addr_count as usize
    } else {
        req.min_addr_count as usize
    };
    let mut max_count = req.addr_count as usize;

    if resp.p_addr_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if resp.addr_count != 0 {
        if (resp.addr_count as usize) < min_count {
            return ERROR_INSUFFICIENT_BUFFER;
        }
        max_count = max_count.min(resp.addr_count as usize);
    }

    let requested_specific = if !req.p_addr_buf.is_null() {
        let list = match read_addr_list(addr_family, req.p_addr_buf, req.addr_count as usize) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if list.iter().all(|&a| a == 0) {
            None
        } else {
            Some(list)
        }
    } else {
        None
    };

    let scopes = load_configured_scopes(addr_family);
    let now = current_unix_seconds();
    let mut st = madcap_state().lock().unwrap_or_else(|e| e.into_inner());
    st.purge_expired(now);

    if st.leases.len() >= MAX_LEASES {
        return ERROR_NO_SYSTEM_RESOURCES;
    }
    if st
        .leases
        .iter()
        .any(|l| l.family == addr_family && l.client_uid == uid)
    {
        return ERROR_ALREADY_EXISTS;
    }

    let Some(scope) = scopes.into_iter().find(|s| s.matches_ctx(&scope_ctx)) else {
        return ERROR_NO_DATA;
    };
    if !req.server_address.is_zero(addr_family)
        && req.server_address.as_u128(addr_family) != scope.server_id.as_u128(addr_family)
    {
        return ERROR_FILE_NOT_FOUND;
    }

    let (start_time, end_time) = match resolve_lease_window(now, &req, &scope) {
        Ok(window) => window,
        Err(e) => return e,
    };

    let leased: BTreeSet<u128> = st
        .leases
        .iter()
        .filter(|l| l.family == addr_family)
        .flat_map(|l| l.addresses.iter().copied())
        .collect();

    let granted = match allocate_from_scope(
        &scope,
        &leased,
        requested_specific.as_deref(),
        min_count,
        max_count,
    ) {
        Ok(addrs) => addrs,
        Err(e) => return e,
    };

    // Validate response address buffer accessibility before committing the lease.
    if let Err(e) = write_addr_list(addr_family, resp.p_addr_buf, &granted) {
        return e;
    }

    st.leases.push(ActiveLease {
        family: addr_family,
        client_uid: uid,
        scope_id: scope.scope_id,
        interface: scope.interface,
        server_id: scope.server_id,
        addresses: granted.clone(),
        end_time,
    });

    let mut out_resp: McastLeaseResponse = std::mem::zeroed();
    out_resp.lease_start_time = start_time as LONG;
    out_resp.lease_end_time = end_time as LONG;
    out_resp.server_address = scope.server_id;
    out_resp.addr_count = granted.len() as WORD;
    out_resp.p_addr_buf = resp.p_addr_buf;
    p_addr_response.write_unaligned(out_resp);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn McastRenewAddress(
    addr_family: WORD,
    p_request_id: *mut McastClientUid,
    p_renew_request: *mut McastLeaseRequest,
    p_renew_response: *mut McastLeaseResponse,
) -> DWORD {
    if USERS.load(Ordering::Acquire) == 0 {
        return ERROR_NOT_READY;
    }
    if family_addr_len(addr_family).is_none() {
        return ERROR_INVALID_PARAMETER;
    }
    let uid = match read_client_uid(p_request_id) {
        Ok(u) => u,
        Err(e) => return e,
    };
    if p_renew_request.is_null()
        || inaccessible(p_renew_request as usize, size_of::<McastLeaseRequest>(), false).is_some()
        || p_renew_response.is_null()
        || inaccessible(p_renew_response as usize, size_of::<McastLeaseResponse>(), true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }

    let req = p_renew_request.read_unaligned();
    let resp = p_renew_response.read_unaligned();

    if req.addr_count == 0 || resp.p_addr_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if resp.addr_count != 0 && resp.addr_count < req.addr_count {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    let req_addrs = match read_addr_list(addr_family, req.p_addr_buf, req.addr_count as usize) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let scopes = load_configured_scopes(addr_family);
    let now = current_unix_seconds();
    let mut st = madcap_state().lock().unwrap_or_else(|e| e.into_inner());
    st.purge_expired(now);

    let Some(pos) = st
        .leases
        .iter()
        .position(|l| l.family == addr_family && l.client_uid == uid)
    else {
        return ERROR_FILE_NOT_FOUND;
    };

    let lease_snapshot = st.leases[pos].clone();
    if !req.server_address.is_zero(addr_family)
        && req.server_address.as_u128(addr_family) != lease_snapshot.server_id.as_u128(addr_family)
    {
        return ERROR_FILE_NOT_FOUND;
    }
    if lease_snapshot.addresses != req_addrs {
        return ERROR_INVALID_PARAMETER;
    }

    let ctx = McastScopeCtx {
        scope_id: lease_snapshot.scope_id,
        interface: lease_snapshot.interface,
        server_id: lease_snapshot.server_id,
    };
    let Some(scope) = scopes.into_iter().find(|s| s.matches_ctx(&ctx)) else {
        return ERROR_NO_DATA;
    };

    let (start_time, end_time) = match resolve_lease_window(now, &req, &scope) {
        Ok(window) => window,
        Err(e) => return e,
    };

    if let Err(e) = write_addr_list(addr_family, resp.p_addr_buf, &lease_snapshot.addresses) {
        return e;
    }

    st.leases[pos].end_time = end_time;

    let mut out_resp: McastLeaseResponse = std::mem::zeroed();
    out_resp.lease_start_time = start_time as LONG;
    out_resp.lease_end_time = end_time as LONG;
    out_resp.server_address = lease_snapshot.server_id;
    out_resp.addr_count = lease_snapshot.addresses.len() as WORD;
    out_resp.p_addr_buf = resp.p_addr_buf;
    p_renew_response.write_unaligned(out_resp);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn McastReleaseAddress(
    addr_family: WORD,
    p_request_id: *mut McastClientUid,
    p_release_request: *mut McastLeaseRequest,
) -> DWORD {
    if USERS.load(Ordering::Acquire) == 0 {
        return ERROR_NOT_READY;
    }
    if family_addr_len(addr_family).is_none() {
        return ERROR_INVALID_PARAMETER;
    }
    let uid = match read_client_uid(p_request_id) {
        Ok(u) => u,
        Err(e) => return e,
    };
    if p_release_request.is_null()
        || inaccessible(
            p_release_request as usize,
            size_of::<McastLeaseRequest>(),
            false,
        )
        .is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }

    let req = p_release_request.read_unaligned();
    if req.addr_count == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let req_addrs = match read_addr_list(addr_family, req.p_addr_buf, req.addr_count as usize) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let now = current_unix_seconds();
    let mut st = madcap_state().lock().unwrap_or_else(|e| e.into_inner());
    st.purge_expired(now);

    let Some(pos) = st
        .leases
        .iter()
        .position(|l| l.family == addr_family && l.client_uid == uid)
    else {
        return ERROR_FILE_NOT_FOUND;
    };

    if !req.server_address.is_zero(addr_family)
        && req.server_address.as_u128(addr_family) != st.leases[pos].server_id.as_u128(addr_family)
    {
        return ERROR_FILE_NOT_FOUND;
    }
    if st.leases[pos].addresses != req_addrs {
        return ERROR_INVALID_PARAMETER;
    }

    st.leases.remove(pos);
    ERROR_SUCCESS
}

// Keep struct layout assertions in unit tests at the bottom of the file.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
    use std::mem::offset_of;

    const KEY_WRITE: u32 = 0x20006;

    fn reset_madcap_for_test() {
        while USERS.load(Ordering::Acquire) > 0 {
            McastApiCleanup();
        }
        let mut st = madcap_state().lock().unwrap_or_else(|e| e.into_inner());
        st.clear_caches();
        st.leases.clear();
        drop(st);
        let root_w = to_wide_z(MCAST_SCOPES_SUBKEY);
        unsafe {
            RegDeleteTreeW(HKEY_LOCAL_MACHINE as HANDLE, root_w.as_ptr());
        }
    }

    fn set_reg_sz(hkey: HANDLE, name: &str, value: &str) {
        let name_w = to_wide_z(name);
        let val_w = to_wide_z(value);
        let bytes: Vec<u8> = val_w.iter().flat_map(|u| u.to_le_bytes()).collect();
        unsafe {
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    name_w.as_ptr(),
                    0,
                    REG_SZ,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                ),
                ERROR_SUCCESS
            );
        }
    }

    fn set_reg_dword(hkey: HANDLE, name: &str, value: u32) {
        let name_w = to_wide_z(name);
        let bytes = value.to_le_bytes();
        unsafe {
            assert_eq!(
                RegSetValueExW(hkey, name_w.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
                ERROR_SUCCESS
            );
        }
    }

    fn add_test_scope(
        key_name: &str,
        scope_id: &str,
        last_addr: &str,
        server_id: &str,
        interface: Option<&str>,
        ttl: u32,
        desc: &str,
    ) {
        let path = format!(r"{MCAST_SCOPES_SUBKEY}\{key_name}");
        let path_w = to_wide_z(&path);
        let mut hkey: HANDLE = null_mut();
        unsafe {
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE as HANDLE,
                    path_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let _guard = RegKeyGuard(hkey);
            set_reg_sz(hkey, "ScopeID", scope_id);
            set_reg_sz(hkey, "LastAddr", last_addr);
            set_reg_sz(hkey, "ServerID", server_id);
            if let Some(iface) = interface {
                set_reg_sz(hkey, "Interface", iface);
            }
            set_reg_dword(hkey, "TTL", ttl);
            set_reg_sz(hkey, "ScopeDesc", desc);
        }
    }

    #[test]
    fn madcap_struct_layouts_match_win64() {
        assert_eq!(size_of::<IpngAddress>(), 16);
        assert_eq!(size_of::<McastClientUid>(), 16);
        assert_eq!(offset_of!(McastClientUid, client_uid_length), 8);
        assert_eq!(size_of::<McastScopeCtx>(), 48);
        assert_eq!(offset_of!(McastScopeCtx, interface), 16);
        assert_eq!(offset_of!(McastScopeCtx, server_id), 32);
        assert_eq!(size_of::<McastUnicodeString>(), 16);
        assert_eq!(offset_of!(McastUnicodeString, buffer), 8);
        assert_eq!(size_of::<McastScopeEntry>(), 88);
        assert_eq!(offset_of!(McastScopeEntry, last_addr), 48);
        assert_eq!(offset_of!(McastScopeEntry, ttl), 64);
        assert_eq!(offset_of!(McastScopeEntry, scope_desc), 72);
        assert_eq!(size_of::<McastLeaseRequest>(), 48);
        assert_eq!(offset_of!(McastLeaseRequest, server_address), 16);
        assert_eq!(offset_of!(McastLeaseRequest, min_addr_count), 32);
        assert_eq!(offset_of!(McastLeaseRequest, addr_count), 34);
        assert_eq!(offset_of!(McastLeaseRequest, p_addr_buf), 40);
        assert_eq!(size_of::<McastLeaseResponse>(), 40);
        assert_eq!(offset_of!(McastLeaseResponse, server_address), 8);
        assert_eq!(offset_of!(McastLeaseResponse, addr_count), 24);
        assert_eq!(offset_of!(McastLeaseResponse, p_addr_buf), 32);
    }

    #[test]
    fn negotiate_version_and_generate_request_ids_through_registered_exports() {
        const DLL: &str = "dhcpcsvc.dll";
        assert_eq!(size_of::<McastClientUid>(), 16);
        assert_eq!(offset_of!(McastClientUid, client_uid_length), 8);
        unsafe {
            let startup: unsafe extern "win64" fn(*mut DWORD) -> DWORD =
                std::mem::transmute(crate::lookup(DLL, "McastApiStartup").unwrap());
            let cleanup: extern "win64" fn() =
                std::mem::transmute(crate::lookup(DLL, "McastApiCleanup").unwrap());
            let generate: unsafe extern "win64" fn(*mut McastClientUid) -> DWORD =
                std::mem::transmute(crate::lookup(DLL, "McastGenUID").unwrap());

            let mut raw = [0xa5u8; 18];
            let request: *mut McastClientUid = raw.as_mut_ptr().add(1).cast();
            let mut data = [0xccu8; 21];
            let target = data.as_mut_ptr().add(1);
            let output = addr_of_mut!((*request).client_uid);
            let size = addr_of_mut!((*request).client_uid_length);
            let mut word = [0xf1u8; 6];
            let version: *mut DWORD = word.as_mut_ptr().add(1).cast();

            cleanup();
            assert_eq!(startup(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(startup(version), ERROR_NOT_SUPPORTED);
            assert_eq!(word, [0xf1, 1, 0, 0, 0, 0xf1]);
            assert_eq!(generate(request), ERROR_NOT_READY);
            assert_eq!(startup(version), ERROR_SUCCESS);
            version.write_unaligned(0);
            assert_eq!(startup(version), ERROR_SUCCESS);
            assert_eq!(version.read_unaligned(), 1);
            cleanup();
            assert_eq!(generate(null_mut()), ERROR_INVALID_PARAMETER);
            output.write_unaligned(null_mut());
            size.write_unaligned(17);
            assert_eq!(generate(request), ERROR_INVALID_PARAMETER);
            output.write_unaligned(target);
            size.write_unaligned(16);
            assert_eq!(generate(request), ERROR_INVALID_PARAMETER);
            assert_eq!(size.read_unaligned(), 16);
            assert_eq!(data, [0xccu8; 21]);
            size.write_unaligned(19);
            assert_eq!(generate(request), ERROR_SUCCESS);
            assert_eq!(size.read_unaligned(), 17);
            assert_eq!(output.read_unaligned(), target);
            assert_eq!(raw[0], 0xa5);
            assert_eq!(raw[13..], [0xa5; 5]);
            assert_eq!(&data[..2], &[0xcc, 0]);
            assert_eq!(&data[18..], &[0xcc; 3]);
            let first = data;
            assert_eq!(generate(request), ERROR_SUCCESS);
            assert_eq!(data[1], 0);
            assert_ne!(data, first);
            cleanup();
            assert_eq!(generate(request), ERROR_NOT_READY);
        }
    }

    #[test]
    fn guest_configured_scopes_and_lease_lifecycle_v4_and_v6() {
        const DLL: &str = "dhcpcsvc.dll";
        reset_madcap_for_test();

        for sym in [
            "McastEnumerateScopes",
            "McastRequestAddress",
            "McastRenewAddress",
            "McastReleaseAddress",
        ] {
            assert!(crate::lookup(DLL, sym).is_some(), "missing {DLL}!{sym}");
        }

        unsafe {
            let mut len: DWORD = 0;
            let mut count: DWORD = 0;
            // Uninitialized -> ERROR_NOT_READY.
            assert_eq!(
                McastEnumerateScopes(AF_INET, 1, null_mut(), &mut len, &mut count),
                ERROR_NOT_READY
            );

            let mut ver: DWORD = MCAST_API_CURRENT_VERSION;
            assert_eq!(McastApiStartup(&mut ver), ERROR_SUCCESS);

            // No configured scopes -> ERROR_NO_DATA (never fabricated).
            assert_eq!(
                McastEnumerateScopes(AF_INET, 1, null_mut(), &mut len, &mut count),
                ERROR_NO_DATA
            );
            assert_eq!(len, 0);
            assert_eq!(count, 0);

            // Invalid scope (unicast ScopeID) is ignored.
            add_test_scope(
                "BadUnicast",
                "10.0.0.1",
                "10.0.0.10",
                "192.0.2.1",
                None,
                16,
                "Invalid",
            );
            assert_eq!(
                McastEnumerateScopes(AF_INET, 1, null_mut(), &mut len, &mut count),
                ERROR_NO_DATA
            );

            // Configure a 3-address IPv4 multicast scope and a 2-address IPv6 scope.
            add_test_scope(
                "ScopeV4A",
                "239.255.10.1",
                "239.255.10.3",
                "192.0.2.10",
                Some("127.0.0.1"),
                32,
                "Guest V4",
            );
            add_test_scope(
                "ScopeV6A",
                "ff1e::100",
                "ff1e::101",
                "2001:db8::10",
                Some("::1"),
                8,
                "Guest V6",
            );

            // Two-call enumeration with ReQuery=TRUE then odd-aligned buffer.
            assert_eq!(
                McastEnumerateScopes(AF_INET, 1, null_mut(), &mut len, &mut count),
                ERROR_MORE_DATA
            );
            assert_eq!(count, 1);
            assert_eq!(len as usize, size_of::<McastScopeEntry>() + 9 * 2);

            let mut raw_buf = vec![0x5Au8; len as usize + 2];
            let odd_ptr = raw_buf.as_mut_ptr().add(1).cast::<McastScopeEntry>();
            assert_eq!(
                McastEnumerateScopes(AF_INET, 0, odd_ptr, &mut len, &mut count),
                ERROR_SUCCESS
            );
            assert_eq!(raw_buf[0], 0x5A);
            assert_eq!(*raw_buf.last().unwrap(), 0x5A);
            let entry = odd_ptr.read_unaligned();
            assert_eq!(entry.ttl, 32);
            assert_eq!(entry.scope_desc.length, 16);
            assert_eq!(entry.scope_desc.maximum_length, 18);

            // Request 2 addresses from ScopeV4A, then request remaining 1 with MinAddrCount=1.
            let mut uid1_buf = [0u8; 17];
            let mut uid1 = McastClientUid {
                client_uid: uid1_buf.as_mut_ptr(),
                client_uid_length: 17,
            };
            assert_eq!(McastGenUID(&mut uid1), ERROR_SUCCESS);

            let mut scope_ctx = entry.scope_ctx;
            let mut req1: McastLeaseRequest = std::mem::zeroed();
            req1.lease_duration = 1200;
            req1.min_lease_duration = 300;
            req1.addr_count = 2;
            req1.min_addr_count = 2;

            let mut leased1 = [0u8; 8];
            let mut resp1: McastLeaseResponse = std::mem::zeroed();
            resp1.addr_count = 2;
            resp1.p_addr_buf = leased1.as_mut_ptr();

            assert_eq!(
                McastRequestAddress(AF_INET, &mut uid1, &mut scope_ctx, &mut req1, &mut resp1),
                ERROR_SUCCESS
            );
            assert_eq!(resp1.addr_count, 2);
            assert_eq!(resp1.lease_end_time - resp1.lease_start_time, 1200);
            assert_eq!(&leased1[0..4], &[239, 255, 10, 1]);
            assert_eq!(&leased1[4..8], &[239, 255, 10, 2]);

            // Duplicate UID rejected.
            assert_eq!(
                McastRequestAddress(AF_INET, &mut uid1, &mut scope_ctx, &mut req1, &mut resp1),
                ERROR_ALREADY_EXISTS
            );

            // Second client asks for 2 addresses (min 1) -> gets the 1 remaining address.
            let mut uid2_buf = [0u8; 17];
            let mut uid2 = McastClientUid {
                client_uid: uid2_buf.as_mut_ptr(),
                client_uid_length: 17,
            };
            assert_eq!(McastGenUID(&mut uid2), ERROR_SUCCESS);
            let mut req2: McastLeaseRequest = std::mem::zeroed();
            req2.lease_duration = 600;
            req2.addr_count = 2;
            req2.min_addr_count = 1;
            let mut leased2 = [0u8; 8];
            let mut resp2: McastLeaseResponse = std::mem::zeroed();
            resp2.addr_count = 2;
            resp2.p_addr_buf = leased2.as_mut_ptr();
            assert_eq!(
                McastRequestAddress(AF_INET, &mut uid2, &mut scope_ctx, &mut req2, &mut resp2),
                ERROR_SUCCESS
            );
            assert_eq!(resp2.addr_count, 1);
            assert_eq!(&leased2[0..4], &[239, 255, 10, 3]);

            // Scope now exhausted -> third client gets ERROR_NO_DATA.
            let mut uid3_buf = [0u8; 17];
            let mut uid3 = McastClientUid {
                client_uid: uid3_buf.as_mut_ptr(),
                client_uid_length: 17,
            };
            assert_eq!(McastGenUID(&mut uid3), ERROR_SUCCESS);
            let mut req3: McastLeaseRequest = std::mem::zeroed();
            req3.addr_count = 1;
            let mut leased3 = [0u8; 4];
            let mut resp3: McastLeaseResponse = std::mem::zeroed();
            resp3.addr_count = 1;
            resp3.p_addr_buf = leased3.as_mut_ptr();
            assert_eq!(
                McastRequestAddress(AF_INET, &mut uid3, &mut scope_ctx, &mut req3, &mut resp3),
                ERROR_NO_DATA
            );

            // Renew lease 1 with longer duration.
            let mut renew_req: McastLeaseRequest = std::mem::zeroed();
            renew_req.lease_duration = 2400;
            renew_req.server_address = resp1.server_address;
            renew_req.addr_count = 2;
            renew_req.p_addr_buf = leased1.as_mut_ptr();
            let mut renewed_out = [0u8; 8];
            let mut renew_resp: McastLeaseResponse = std::mem::zeroed();
            renew_resp.addr_count = 2;
            renew_resp.p_addr_buf = renewed_out.as_mut_ptr();
            assert_eq!(
                McastRenewAddress(AF_INET, &mut uid1, &mut renew_req, &mut renew_resp),
                ERROR_SUCCESS
            );
            assert_eq!(renew_resp.lease_end_time - renew_resp.lease_start_time, 2400);
            assert_eq!(renewed_out, leased1);

            // Release lease 2, then third client can allocate 239.255.10.3.
            let mut rel2: McastLeaseRequest = std::mem::zeroed();
            rel2.server_address = resp2.server_address;
            rel2.addr_count = 1;
            rel2.p_addr_buf = leased2.as_mut_ptr();
            assert_eq!(McastReleaseAddress(AF_INET, &mut uid2, &mut rel2), ERROR_SUCCESS);
            assert_eq!(
                McastReleaseAddress(AF_INET, &mut uid2, &mut rel2),
                ERROR_FILE_NOT_FOUND
            );

            assert_eq!(
                McastRequestAddress(AF_INET, &mut uid3, &mut scope_ctx, &mut req3, &mut resp3),
                ERROR_SUCCESS
            );
            assert_eq!(&leased3, &[239, 255, 10, 3]);

            // IPv6 enumeration + lease + release.
            let mut len6: DWORD = 0;
            let mut count6: DWORD = 0;
            assert_eq!(
                McastEnumerateScopes(AF_INET6, 1, null_mut(), &mut len6, &mut count6),
                ERROR_MORE_DATA
            );
            assert_eq!(count6, 1);
            let mut buf6 = vec![0u8; len6 as usize];
            assert_eq!(
                McastEnumerateScopes(
                    AF_INET6,
                    0,
                    buf6.as_mut_ptr().cast(),
                    &mut len6,
                    &mut count6,
                ),
                ERROR_SUCCESS
            );
            let entry6 = buf6.as_ptr().cast::<McastScopeEntry>().read_unaligned();
            let mut ctx6 = entry6.scope_ctx;
            let mut uid6_buf = [0u8; 17];
            let mut uid6 = McastClientUid {
                client_uid: uid6_buf.as_mut_ptr(),
                client_uid_length: 17,
            };
            assert_eq!(McastGenUID(&mut uid6), ERROR_SUCCESS);
            let mut req6: McastLeaseRequest = std::mem::zeroed();
            req6.addr_count = 1;
            req6.lease_duration = 900;
            let mut leased6 = [0u8; 16];
            let mut resp6: McastLeaseResponse = std::mem::zeroed();
            resp6.addr_count = 1;
            resp6.p_addr_buf = leased6.as_mut_ptr();
            assert_eq!(
                McastRequestAddress(AF_INET6, &mut uid6, &mut ctx6, &mut req6, &mut resp6),
                ERROR_SUCCESS
            );
            assert_eq!(
                leased6,
                "ff1e::100".parse::<Ipv6Addr>().unwrap().octets()
            );
            let mut rel6: McastLeaseRequest = std::mem::zeroed();
            rel6.addr_count = 1;
            rel6.server_address = resp6.server_address;
            rel6.p_addr_buf = leased6.as_mut_ptr();
            assert_eq!(
                McastReleaseAddress(AF_INET6, &mut uid6, &mut rel6),
                ERROR_SUCCESS
            );
        }

        reset_madcap_for_test();
    }
}
