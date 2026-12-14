//! Process-local Application Compatibility (Shim) Cache providers.
//!
//! Primary references:
//! - ReactOS NDK `sdk/include/ndk/pstypes.h` & `sdk/include/ndk/psfuncs.h`
//!   (`APPHELPCACHESERVICECLASS`, `APPHELP_CACHE_SERVICE_LOOKUP`, `NtApphelpCacheControl`)
//! - ReactOS `ntoskrnl/ps/apphelp.c` & `dll/win32/kernel32/client/appcache.c`
//!   (`BaseCheckAppcompatCache`, `BaseDumpAppcompatCache`)
//! - Wine 12 `dlls/ntdll/signal_arm64ec.c` (`NtApphelpCacheControl(ULONG, void *)`)
//!
//! Unverified or legacy-stub exports (`BaseUpdateAppcompatCache`, `BaseInitAppcompatCache`,
//! `BaseCleanupAppcompatCache`, `BaseInitAppcompatCacheSupport`,
//! `BaseCleanupAppcompatCacheSupport`) are intentionally omitted here.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use super::guest;
use super::legacy::{appcompat_epoch, BaseFlushAppcompatCache};
use super::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::misc::apphelp::SdbGetPermLayerKeys;
use crate::ntdll::{
    NtQueryInformationFile, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER,
    STATUS_NOT_IMPLEMENTED, STATUS_SUCCESS,
};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, NTSTATUS, NULL, TRUE};

// NT 5.2 / ReactOS NDK `APPHELPCACHESERVICECLASS`.
const APPHELP_CACHE_SERVICE_LOOKUP: u32 = 0;
const APPHELP_CACHE_SERVICE_REMOVE: u32 = 1;
const APPHELP_CACHE_SERVICE_UPDATE: u32 = 2;
const APPHELP_CACHE_SERVICE_FLUSH: u32 = 3;
const APPHELP_CACHE_SERVICE_DUMP: u32 = 4;
const APPHELP_DBG_READ_REGISTRY: u32 = 0x100;
const APPHELP_DBG_WRITE_REGISTRY: u32 = 0x101;

const STATUS_NOT_FOUND: NTSTATUS = 0xC000_0225u32 as i32;

// Matches NT 5.2 / ReactOS `SHIM_CACHE_MAX_ENTRIES`.
const SHIM_CACHE_MAX_ENTRIES: usize = 512;
const MAX_IMAGE_NAME_BYTES: usize = 65_534;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const LAYERS_SUBKEY: &str =
    r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";

const FILE_BASIC_INFORMATION_CLASS: u32 = 4;
const FILE_STANDARD_INFORMATION_CLASS: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    last_write_time: u64,
    file_size: u64,
}

#[derive(Clone, Debug)]
struct CacheEntry {
    key: String,
    display_path: String,
    stamp: Option<FileStamp>,
}

struct AppcompatCacheState {
    last_epoch: u64,
    entries: Vec<CacheEntry>,
    dump_count: u64,
}

impl AppcompatCacheState {
    fn new() -> Self {
        Self {
            last_epoch: appcompat_epoch(),
            entries: Vec::new(),
            dump_count: 0,
        }
    }

    fn sync_epoch(&mut self) {
        let cur = appcompat_epoch();
        if cur != self.last_epoch {
            self.entries.clear();
            self.last_epoch = cur;
        }
    }
}

fn cache_state() -> &'static Mutex<AppcompatCacheState> {
    static STATE: OnceLock<Mutex<AppcompatCacheState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(AppcompatCacheState::new()))
}

struct NormalizedPath {
    key: String,
    dos: String,
    raw: String,
}

fn strip_nt_dos_prefix(path: &str) -> &str {
    let b = path.as_bytes();
    if b.len() >= 6
        && b[0] == b'\\'
        && b[1] == b'?'
        && b[2] == b'?'
        && b[3] == b'\\'
        && b[4].is_ascii_alphabetic()
        && b[5] == b':'
    {
        &path[4..]
    } else {
        path
    }
}

fn normalize_path(units: &[u16]) -> Option<NormalizedPath> {
    let end = units.iter().rposition(|&u| u != 0)?;
    let trimmed = &units[..=end];
    if trimmed.is_empty() {
        return None;
    }
    let raw = String::from_utf16_lossy(trimmed).replace('/', "\\");
    let dos = strip_nt_dos_prefix(&raw).to_string();
    let key = dos.to_ascii_uppercase();
    Some(NormalizedPath { key, dos, raw })
}

// Win64 `APPHELP_CACHE_SERVICE_LOOKUP` (24 bytes):
//   [0..2]   UNICODE_STRING.Length (bytes)
//   [2..4]   UNICODE_STRING.MaximumLength (bytes)
//   [4..8]   padding
//   [8..16]  UNICODE_STRING.Buffer
//   [16..24] HANDLE ImageHandle
unsafe fn read_lookup_request(
    service_data: *const c_void,
) -> Result<(NormalizedPath, HANDLE), NTSTATUS> {
    if service_data.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let raw = guest::read::<24>(service_data.cast()).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    let length = u16::from_le_bytes([raw[0], raw[1]]) as usize;
    let max_length = u16::from_le_bytes([raw[2], raw[3]]) as usize;
    let buffer = usize::from_le_bytes(raw[8..16].try_into().unwrap());
    let handle = usize::from_le_bytes(raw[16..24].try_into().unwrap()) as HANDLE;

    if length == 0
        || (length & 1) != 0
        || length > max_length
        || length > MAX_IMAGE_NAME_BYTES
        || buffer == 0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !guest_io_accessible(buffer, length, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut bytes = vec![0u8; length];
    if read_guest_io_bytes(buffer as *const u8, &mut bytes).is_err() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let norm = normalize_path(&units).ok_or(STATUS_INVALID_PARAMETER)?;
    Ok((norm, handle))
}

unsafe fn query_file_stamp(file_handle: HANDLE) -> Result<Option<FileStamp>, NTSTATUS> {
    if file_handle == INVALID_HANDLE_VALUE {
        return Ok(None);
    }
    let saved = teb::last_error();
    let mut iosb = [0u8; 16];
    let mut basic = [0u8; 40];
    let st_basic = NtQueryInformationFile(
        file_handle,
        iosb.as_mut_ptr(),
        basic.as_mut_ptr(),
        basic.len() as u32,
        FILE_BASIC_INFORMATION_CLASS,
    );
    if st_basic < 0 {
        teb::set_last_error(saved);
        return Err(st_basic);
    }
    let mut std_info = [0u8; 24];
    let st_std = NtQueryInformationFile(
        file_handle,
        iosb.as_mut_ptr(),
        std_info.as_mut_ptr(),
        std_info.len() as u32,
        FILE_STANDARD_INFORMATION_CLASS,
    );
    teb::set_last_error(saved);
    if st_std < 0 {
        return Err(st_std);
    }
    let last_write_time = u64::from_le_bytes(basic[16..24].try_into().unwrap());
    let file_size = u64::from_le_bytes(std_info[8..16].try_into().unwrap());
    Ok(Some(FileStamp {
        last_write_time,
        file_size,
    }))
}

unsafe fn cache_lookup(path: &NormalizedPath, file_handle: HANDLE) -> NTSTATUS {
    {
        let mut st = cache_state().lock().unwrap_or_else(|e| e.into_inner());
        st.sync_epoch();
        let Some(pos) = st.entries.iter().position(|e| e.key == path.key) else {
            return STATUS_NOT_FOUND;
        };
        if file_handle == INVALID_HANDLE_VALUE {
            let entry = st.entries.remove(pos);
            st.entries.push(entry);
            return STATUS_SUCCESS;
        }
    }

    let stamp = match query_file_stamp(file_handle) {
        Ok(s) => s,
        Err(status) => return status,
    };

    let mut st = cache_state().lock().unwrap_or_else(|e| e.into_inner());
    st.sync_epoch();
    let Some(pos) = st.entries.iter().position(|e| e.key == path.key) else {
        return STATUS_NOT_FOUND;
    };
    if st.entries[pos].stamp == stamp {
        let entry = st.entries.remove(pos);
        st.entries.push(entry);
        STATUS_SUCCESS
    } else {
        st.entries.remove(pos);
        STATUS_NOT_FOUND
    }
}

fn cache_remove(path: &NormalizedPath) -> NTSTATUS {
    let mut st = cache_state().lock().unwrap_or_else(|e| e.into_inner());
    st.sync_epoch();
    if let Some(pos) = st.entries.iter().position(|e| e.key == path.key) {
        st.entries.remove(pos);
        STATUS_SUCCESS
    } else {
        STATUS_NOT_FOUND
    }
}

fn insert_entry(st: &mut AppcompatCacheState, path: &NormalizedPath, stamp: Option<FileStamp>) {
    if let Some(pos) = st.entries.iter().position(|e| e.key == path.key) {
        st.entries.remove(pos);
    } else if st.entries.len() >= SHIM_CACHE_MAX_ENTRIES {
        st.entries.remove(0);
    }
    st.entries.push(CacheEntry {
        key: path.key.clone(),
        display_path: path.raw.clone(),
        stamp,
    });
}

pub(super) fn snapshot_live_entries() -> Vec<(String, Option<(u64, u64)>)> {
    let mut st = cache_state().lock().unwrap_or_else(|e| e.into_inner());
    st.sync_epoch();
    st.entries.iter().map(|entry| {
        (entry.display_path.clone(), entry.stamp.map(|s| (s.last_write_time, s.file_size)))
    }).collect()
}

pub(super) fn restore_persisted_entries(entries: &[(String, Option<(u64, u64)>)]) {
    let mut st = cache_state().lock().unwrap_or_else(|e| e.into_inner());
    st.sync_epoch();
    for (name, stamp) in entries {
        let Some(path) = normalize_path(&name.encode_utf16().collect::<Vec<_>>()) else { continue };
        insert_entry(&mut st, &path, stamp.map(|(last_write_time, file_size)| {
            FileStamp { last_write_time, file_size }
        }));
    }
}

unsafe fn cache_update(path: &NormalizedPath, file_handle: HANDLE) -> NTSTATUS {
    let stamp = match query_file_stamp(file_handle) {
        Ok(s) => s,
        Err(status) => return status,
    };
    let mut st = cache_state().lock().unwrap_or_else(|e| e.into_inner());
    st.sync_epoch();
    insert_entry(&mut st, path, stamp);
    STATUS_SUCCESS
}

unsafe fn cache_flush() -> NTSTATUS {
    let mut st = cache_state().lock().unwrap_or_else(|e| e.into_inner());
    st.entries.clear();
    let _ = BaseFlushAppcompatCache();
    st.last_epoch = appcompat_epoch();
    STATUS_SUCCESS
}

fn cache_dump() -> NTSTATUS {
    let (dump_no, snapshot) = {
        let mut st = cache_state().lock().unwrap_or_else(|e| e.into_inner());
        st.sync_epoch();
        st.dump_count = st.dump_count.wrapping_add(1);
        (st.dump_count, st.entries.clone())
    };
    log::info!(
        target: "debugstr",
        "ShimCache dump #{}: {} entry(ies)",
        dump_no,
        snapshot.len()
    );
    for (idx, entry) in snapshot.iter().rev().enumerate() {
        if let Some(stamp) = entry.stamp {
            log::info!(
                target: "debugstr",
                "ShimCache[{idx}]: {} (mtime={:#x}, size={})",
                entry.display_path,
                stamp.last_write_time,
                stamp.file_size
            );
        } else {
            log::info!(
                target: "debugstr",
                "ShimCache[{idx}]: {} (no file stamp)",
                entry.display_path
            );
        }
    }
    STATUS_SUCCESS
}

unsafe fn apphelp_cache_control(service: u32, service_data: *mut c_void) -> NTSTATUS {
    match service {
        APPHELP_CACHE_SERVICE_LOOKUP => match read_lookup_request(service_data) {
            Ok((path, handle)) => cache_lookup(&path, handle),
            Err(status) => status,
        },
        APPHELP_CACHE_SERVICE_REMOVE => match read_lookup_request(service_data) {
            Ok((path, _)) => cache_remove(&path),
            Err(status) => status,
        },
        APPHELP_CACHE_SERVICE_UPDATE => match read_lookup_request(service_data) {
            Ok((path, handle)) => cache_update(&path, handle),
            Err(status) => status,
        },
        APPHELP_CACHE_SERVICE_FLUSH => cache_flush(),
        APPHELP_CACHE_SERVICE_DUMP => cache_dump(),
        APPHELP_DBG_READ_REGISTRY | APPHELP_DBG_WRITE_REGISTRY => STATUS_NOT_IMPLEMENTED,
        _ => STATUS_INVALID_PARAMETER,
    }
}

fn entry_has_nonempty_compat_layer(units: &[u16]) -> bool {
    const PREFIX: &[u8] = b"__COMPAT_LAYER=";
    if units.len() <= PREFIX.len() {
        return false;
    }
    for (i, &b) in PREFIX.iter().enumerate() {
        let u = units[i];
        if u > 0x7F || (u as u8).to_ascii_uppercase() != b {
            return false;
        }
    }
    units[PREFIX.len()..]
        .iter()
        .any(|&u| u != b' ' as u16 && u != b'\t' as u16)
}

unsafe fn env_has_compat_layer(env: LPCWSTR) -> Result<bool, u32> {
    if env.is_null() {
        return Ok(false);
    }
    const MAX_ENV_UNITS: usize = 65_536;
    let mut offset = 0usize;
    while offset < MAX_ENV_UNITS {
        let remaining = MAX_ENV_UNITS - offset;
        let entry = guest::wide(env.wrapping_add(offset), remaining)?;
        if entry.is_empty() {
            return Ok(false);
        }
        offset += entry.len() + 1;
        if entry_has_nonempty_compat_layer(&entry) {
            return Ok(true);
        }
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

unsafe fn registry_has_layer(hive: HANDLE, subkey: &[u16], value_name: &[u16]) -> bool {
    let mut key: HANDLE = NULL;
    if RegOpenKeyExW(hive, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != err::ERROR_SUCCESS {
        return false;
    }
    let mut ty = 0u32;
    let mut buf = [0u8; 512];
    let mut len = buf.len() as u32;
    let rc = RegQueryValueExW(
        key,
        value_name.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    let _ = RegCloseKey(key);
    if (ty != REG_SZ && ty != REG_EXPAND_SZ) || len <= 2 {
        return false;
    }
    if rc == err::ERROR_MORE_DATA {
        return true;
    }
    if rc != err::ERROR_SUCCESS {
        return false;
    }
    let used = (len as usize).min(buf.len());
    buf[..used]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .any(|u| u != b' ' as u16 && u != b'\t' as u16)
}

unsafe fn has_perm_compat_layer(path: &NormalizedPath) -> bool {
    let saved = teb::last_error();
    let dos_w = to_wide_z(&path.dos);
    let raw_w = if path.raw != path.dos {
        Some(to_wide_z(&path.raw))
    } else {
        None
    };

    let check_sdb = |w: &[u16]| -> bool {
        let mut needed = 0u32;
        let ok = SdbGetPermLayerKeys(w.as_ptr(), std::ptr::null_mut(), &mut needed, 0);
        ok != FALSE || (teb::last_error() == err::ERROR_INSUFFICIENT_BUFFER && needed > 2)
    };

    let mut excluded = check_sdb(&dos_w) || raw_w.as_deref().is_some_and(check_sdb);
    if !excluded {
        let subkey = to_wide_z(LAYERS_SUBKEY);
        for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            if registry_has_layer(hive, &subkey, &dos_w)
                || raw_w
                    .as_deref()
                    .is_some_and(|w| registry_has_layer(hive, &subkey, w))
            {
                excluded = true;
                break;
            }
        }
    }
    teb::set_last_error(saved);
    excluded
}

/// Checks whether an executable is present in the process-local AppCompat cache
/// and eligible to bypass full shim evaluation.
///
/// ReactOS `dll/win32/kernel32/client/appcache.c`:
/// `BOOL WINAPI BaseCheckAppcompatCache(PCWSTR, HANDLE, PCWSTR, PULONG)`.
pub unsafe extern "win64" fn BaseCheckAppcompatCache(
    application_name: LPCWSTR,
    file_handle: HANDLE,
    environment: LPCWSTR,
    reason: *mut u32,
) -> BOOL {
    if !reason.is_null() && !guest::writable(reason, 4) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let write_reason = |val: u32| {
        if !reason.is_null() {
            let _ = guest::write(reason, &val.to_le_bytes());
        }
    };

    let app_units = match guest::wide(application_name, 32_768) {
        Ok(units) => units,
        Err(code) => {
            write_reason(1);
            return guest::fail(code);
        }
    };
    let Some(path) = normalize_path(&app_units) else {
        write_reason(1);
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };

    match env_has_compat_layer(environment) {
        Ok(true) => {
            write_reason(2);
            return FALSE;
        }
        Ok(false) => {}
        Err(code) => {
            write_reason(1);
            return guest::fail(code);
        }
    }

    let temp_bypass = super::cache132::is_temp_dir_bypass(&path.dos);
    if cache_lookup(&path, file_handle) < 0 {
        write_reason(if temp_bypass { 0x13 } else { 1 });
        return FALSE;
    }
    if temp_bypass {
        write_reason(0x12);
        return FALSE;
    }

    if has_perm_compat_layer(&path) || super::cache132::has_custom_sdb_exclusion(&path.dos) {
        let _ = cache_remove(&path);
        write_reason(1);
        return FALSE;
    }

    write_reason(0);
    TRUE
}

/// Dumps the live process-local AppCompat cache via `NtApphelpCacheControl`.
///
/// ReactOS `dll/win32/kernel32/client/appcache.c`:
/// `BOOL WINAPI BaseDumpAppcompatCache(VOID)`.
pub unsafe extern "win64" fn BaseDumpAppcompatCache() -> BOOL {
    if apphelp_cache_control(APPHELP_CACHE_SERVICE_DUMP, std::ptr::null_mut()) >= 0 {
        TRUE
    } else {
        FALSE
    }
}

/// Native `ntdll.dll` export kept inside a submodule so `win32-rt/build.rs`
/// does not auto-register it in `kernel32.dll`'s export table.
pub mod nt {
    use super::*;

    /// Controls the process-local AppCompat / Shim cache (NT 5.2 service classes).
    ///
    /// ReactOS NDK `sdk/include/ndk/psfuncs.h` & `ntoskrnl/ps/apphelp.c`:
    /// `NTSTATUS NTAPI NtApphelpCacheControl(APPHELPCACHESERVICECLASS, PVOID)`.
    pub unsafe extern "win64" fn NtApphelpCacheControl(
        service: u32,
        service_data: *mut c_void,
    ) -> NTSTATUS {
        super::apphelp_cache_control(service, service_data)
    }
}

#[cfg(test)]
pub(crate) fn snapshot_for_test() -> (u64, Vec<(String, Option<(u64, u64)>)>) {
    let mut st = cache_state().lock().unwrap_or_else(|e| e.into_inner());
    st.sync_epoch();
    let entries = st
        .entries
        .iter()
        .map(|e| {
            (
                e.key.clone(),
                e.stamp.map(|s| (s.last_write_time, s.file_size)),
            )
        })
        .collect();
    (st.dump_count, entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::file::{CreateFileW, DeleteFileW, WriteFile};
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::apphelp::SdbSetPermLayerKeys;
    use crate::ntdll::STATUS_INVALID_HANDLE;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const CREATE_ALWAYS: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const KEY_SET_VALUE: u32 = 0x0002;

    fn pack_lookup(units: &[u16], handle: HANDLE) -> [u8; 24] {
        let len_bytes = (units.len() * 2) as u16;
        let max_bytes = ((units.len() + 1) * 2) as u16;
        let mut out = [0u8; 24];
        out[0..2].copy_from_slice(&len_bytes.to_le_bytes());
        out[2..4].copy_from_slice(&max_bytes.to_le_bytes());
        out[8..16].copy_from_slice(&(units.as_ptr() as usize).to_le_bytes());
        out[16..24].copy_from_slice(&(handle as usize).to_le_bytes());
        out
    }

    #[test]
    fn nt_cache_control_lifecycle_unaligned_and_file_stamp_invalidation() {
        let dir = std::env::temp_dir().join(format!("appcache_rt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\appcache-rt", &dir);

        let win_dos = r"Q:\appcache-rt\sample.exe";
        let win_nt = r"\??\q:/appcache-rt/SAMPLE.EXE";
        let dos_w = to_wide_z(win_dos);
        let nt_units: Vec<u16> = win_nt.encode_utf16().collect();

        unsafe {
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_FLUSH, std::ptr::null_mut()),
                STATUS_SUCCESS
            );

            // Create a real guest file and populate initial bytes.
            let h = CreateFileW(
                dos_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                NULL,
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            let payload = b"MZ-appcache-v1";
            assert_eq!(
                WriteFile(
                    h,
                    payload.as_ptr().cast(),
                    payload.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(written as usize, payload.len());

            // Unaligned APPHELP_CACHE_SERVICE_LOOKUP struct and unaligned reason out-pointer.
            let mut req_buf = [0xAAu8; 26];
            let req = pack_lookup(&nt_units, h);
            req_buf[1..25].copy_from_slice(&req);
            let unaligned_req = req_buf.as_mut_ptr().add(1).cast::<c_void>();

            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_LOOKUP, unaligned_req),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, unaligned_req),
                STATUS_SUCCESS
            );
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_LOOKUP, unaligned_req),
                STATUS_SUCCESS
            );

            // BaseCheckAppcompatCache matches across \??\ and DOS path forms.
            let mut reason_raw = [0x55u8; 6];
            let reason_ptr = reason_raw.as_mut_ptr().add(1).cast::<u32>();
            teb::set_last_error(0x4321);
            assert_eq!(
                BaseCheckAppcompatCache(dos_w.as_ptr(), h, std::ptr::null(), reason_ptr),
                TRUE
            );
            assert_eq!(u32::from_le_bytes(reason_raw[1..5].try_into().unwrap()), 0);
            assert_eq!((reason_raw[0], reason_raw[5]), (0x55, 0x55));
            assert_eq!(teb::last_error(), 0x4321);

            // Dump preserves entries and increments dump count.
            let (before_dumps, before_entries) = snapshot_for_test();
            assert_eq!(before_entries.len(), 1);
            assert_eq!(BaseDumpAppcompatCache(), TRUE);
            let (after_dumps, after_entries) = snapshot_for_test();
            assert_eq!(after_dumps, before_dumps + 1);
            assert_eq!(after_entries.len(), 1);

            // Modifying file size invalidates cached entry on next lookup.
            let more = b"-extended-payload";
            assert_eq!(
                WriteFile(
                    h,
                    more.as_ptr().cast(),
                    more.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(
                BaseCheckAppcompatCache(dos_w.as_ptr(), h, std::ptr::null(), reason_ptr),
                FALSE
            );
            assert_eq!(u32::from_le_bytes(reason_raw[1..5].try_into().unwrap()), 1);
            assert_eq!(snapshot_for_test().1.len(), 0);

            // Re-cache with new file stamp; BaseFlushAppcompatCache invalidates it.
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, unaligned_req),
                STATUS_SUCCESS
            );
            assert_eq!(
                BaseCheckAppcompatCache(dos_w.as_ptr(), h, std::ptr::null(), reason_ptr),
                TRUE
            );
            assert_eq!(BaseFlushAppcompatCache(), TRUE);
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_LOOKUP, unaligned_req),
                STATUS_NOT_FOUND
            );

            // Remove returns STATUS_SUCCESS when present and STATUS_NOT_FOUND after removal.
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, unaligned_req),
                STATUS_SUCCESS
            );
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_REMOVE, unaligned_req),
                STATUS_SUCCESS
            );
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_REMOVE, unaligned_req),
                STATUS_NOT_FOUND
            );

            assert_eq!(CloseHandle(h), TRUE);

            // Closed handle fails Update with STATUS_INVALID_HANDLE without polluting cache.
            let closed_req = pack_lookup(&nt_units, h);
            assert_eq!(
                nt::NtApphelpCacheControl(
                    APPHELP_CACHE_SERVICE_UPDATE,
                    closed_req.as_ptr() as *mut c_void,
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(snapshot_for_test().1.len(), 0);

            // Reopen to verify clean deletion.
            let h2 = CreateFileW(
                dos_w.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                NULL,
            );
            assert_ne!(h2, INVALID_HANDLE_VALUE);
            assert_eq!(CloseHandle(h2), TRUE);
            assert_eq!(DeleteFileW(dos_w.as_ptr()), TRUE);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_appcompat_cache_env_bypass_perm_layers_and_negative_paths() {
        let exe = r"C:\Games\BypassTest.exe";
        let exe_w = to_wide_z(exe);
        let exe_units: Vec<u16> = exe.encode_utf16().collect();

        unsafe {
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_FLUSH, std::ptr::null_mut()),
                STATUS_SUCCESS
            );

            // Name-only cache entry (INVALID_HANDLE_VALUE).
            let req = pack_lookup(&exe_units, INVALID_HANDLE_VALUE);
            assert_eq!(
                nt::NtApphelpCacheControl(
                    APPHELP_CACHE_SERVICE_UPDATE,
                    req.as_ptr() as *mut c_void,
                ),
                STATUS_SUCCESS
            );

            // __COMPAT_LAYER in Environment bypasses cache (reason = 2) without evicting entry.
            let env_bypass: Vec<u16> = "FOO=1\0__compat_layer=WINXPSP3\0\0"
                .encode_utf16()
                .collect();
            let mut reason = 0xFFFFu32;
            assert_eq!(
                BaseCheckAppcompatCache(
                    exe_w.as_ptr(),
                    INVALID_HANDLE_VALUE,
                    env_bypass.as_ptr(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 2);

            // Empty __COMPAT_LAYER does not bypass.
            let env_empty: Vec<u16> = "FOO=1\0__COMPAT_LAYER=   \0\0"
                .encode_utf16()
                .collect();
            assert_eq!(
                BaseCheckAppcompatCache(
                    exe_w.as_ptr(),
                    INVALID_HANDLE_VALUE,
                    env_empty.as_ptr(),
                    &mut reason,
                ),
                TRUE
            );
            assert_eq!(reason, 0);

            // Existing apphelp SdbSetPermLayerKeys excludes and evicts the cached entry.
            let layer_w = to_wide_z("WINXPSP3");
            assert_eq!(SdbSetPermLayerKeys(exe_w.as_ptr(), layer_w.as_ptr(), FALSE), TRUE);
            assert_eq!(
                BaseCheckAppcompatCache(
                    exe_w.as_ptr(),
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 1);
            assert_eq!(
                nt::NtApphelpCacheControl(
                    APPHELP_CACHE_SERVICE_LOOKUP,
                    req.as_ptr() as *mut c_void,
                ),
                STATUS_NOT_FOUND
            );
            let empty_w = to_wide_z("");
            assert_eq!(SdbSetPermLayerKeys(exe_w.as_ptr(), empty_w.as_ptr(), FALSE), TRUE);

            // Guest registry AppCompatFlags\Layers exclusion also evicts the entry.
            assert_eq!(
                nt::NtApphelpCacheControl(
                    APPHELP_CACHE_SERVICE_UPDATE,
                    req.as_ptr() as *mut c_void,
                ),
                STATUS_SUCCESS
            );
            let subkey = to_wide_z(LAYERS_SUBKEY);
            let mut hkey: HANDLE = NULL;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    KEY_SET_VALUE | KEY_QUERY_VALUE,
                    std::ptr::null_mut(),
                    &mut hkey,
                    std::ptr::null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let reg_val: Vec<u8> = to_wide_z("RUNASADMIN")
                .into_iter()
                .flat_map(|u| u.to_le_bytes())
                .collect();
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    exe_w.as_ptr(),
                    0,
                    REG_SZ,
                    reg_val.as_ptr(),
                    reg_val.len() as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                BaseCheckAppcompatCache(
                    exe_w.as_ptr(),
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 1);
            assert_eq!(RegDeleteValueW(hkey, exe_w.as_ptr()), err::ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hkey), err::ERROR_SUCCESS);

            // Negative tests: invalid service classes, null/malformed/unmapped pointers.
            assert_eq!(
                nt::NtApphelpCacheControl(99, std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_DBG_READ_REGISTRY, std::ptr::null_mut()),
                STATUS_NOT_IMPLEMENTED
            );
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_DBG_WRITE_REGISTRY, std::ptr::null_mut()),
                STATUS_NOT_IMPLEMENTED
            );
            assert_eq!(
                nt::NtApphelpCacheControl(APPHELP_CACHE_SERVICE_LOOKUP, std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                nt::NtApphelpCacheControl(
                    APPHELP_CACHE_SERVICE_LOOKUP,
                    usize::MAX as *mut c_void,
                ),
                STATUS_ACCESS_VIOLATION
            );
            let mut bad_odd = [0u8; 24];
            bad_odd[0..2].copy_from_slice(&3u16.to_le_bytes());
            bad_odd[2..4].copy_from_slice(&4u16.to_le_bytes());
            bad_odd[8..16].copy_from_slice(&(exe_units.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                nt::NtApphelpCacheControl(
                    APPHELP_CACHE_SERVICE_LOOKUP,
                    bad_odd.as_mut_ptr().cast(),
                ),
                STATUS_INVALID_PARAMETER
            );

            assert_eq!(
                BaseCheckAppcompatCache(
                    std::ptr::null(),
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 1);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                BaseCheckAppcompatCache(
                    exe_w.as_ptr(),
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    usize::MAX as *mut u32,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        }
    }
}
