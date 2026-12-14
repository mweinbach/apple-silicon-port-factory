//! Retail Windows x64 `msi.dll` guest-local user-data teardown and read-only
//! offline servicing context providers (`MsiDeleteUserDataA`,
//! `MsiDeleteUserDataW`, `MsiSetOfflineContextW`).
//!
//! # Verified retail ABI & semantics
//! Verified read-only via `xcrun llvm-objdump -p -d --no-show-raw-insn` against
//! the SHA-verified Microsoft x64 `msi.dll` reference binary
//! (`sha256: 04705d13b9d4fcad6b78730edb8b632698a5fa34f9dbcdd2b3682720b8552c6b`):
//!
//! - `MsiDeleteUserDataA` (retail ord `#233`, RVA `0x99210`) /
//!   `MsiDeleteUserDataW` (retail ord `#234`, RVA `0x99320`):
//!   `UINT WINAPI MsiDeleteUserData{A,W}(LPC{,W}STR szSid, LPC{,W}STR szProduct, LPVOID pvReserved)`.
//!   - Rejects non-NULL `pvReserved` with `ERROR_INVALID_PARAMETER` (`0x57`).
//!   - For non-NULL `szProduct` (retail `0x1800993be..0x1800993c5`), validates
//!     readable memory and returns `ERROR_SUCCESS` without mutating `UserData`.
//!   - For `szProduct == NULL`, validates `szSid` (`1..=256` UTF-16 units per
//!     `0x1800993d6`, canonical non-machine `S-1-*` user SID excluding
//!     `S-1-5-18`), rejects execution while offline mode is active
//!     (`ERROR_FUNCTION_NOT_CALLED`), serializes via an operation guard against
//!     concurrent context toggles, active installations, and open transactions,
//!     and requires real guest elevation (`CheckTokenMembership` for
//!     `BUILTIN\Administrators` + `GetTokenInformation(TokenElevation)`).
//!   - Preflights the entire `UserData\<SID>` registry subtree (including
//!     read-only guest ACL / repairability simulation via `registry_key_security` +
//!     `SetEntriesInAclW` + `user_object_check`), `SharedDLLs` write access and
//!     genuine keypath validation, cross-SID package sharing under `UserData`,
//!     and phase-matched cached file confinement (`.msp` in `Patches`, `.msi` in
//!     `Products\*\InstallProperties`, `.mst` in `Products\*\Transforms`,
//!     rejecting symlinks, `..`, `%` expansion, hardlinks, unbounded mounts, and
//!     protected host/keystore paths) BEFORE mutating any counter, file, or key.
//!   - Commits via `openat`/`fstatat`/`unlinkat` on pinned directory descriptors,
//!     decrements `SharedDLLs`, deletes the `UserData\<SID>` tree in post-order,
//!     and purges stale in-memory `registration` caches for the deleted SID.
//!
//! - `MsiSetOfflineContextW` (retail ord `#288`, RVA `0xbf520` -> `0xbf250`):
//!   `UINT WINAPI MsiSetOfflineContextW(DWORD dwContext, LPCWSTR szPath)`.
//!   - Restricts offline mode to read-only MSI registration access (`open_key`
//!     rejects write SAM flags and never falls back to online predefined hives;
//!     `create_key_inheriting` and `reject_offline_write` fail closed).
//!   - Blocks toggling/reconfiguration with `ERROR_FUNCTION_NOT_CALLED` (`1626`)
//!     during active teardown, active installation, open transactions, or
//!     concurrent context configuration.
//!   - `dwContext == 0`: deactivates offline redirection, closes held offline
//!     hive handles, and clears installer directory prefixes (`0x1800bf4dc`).
//!   - `dwContext == 1`: enables offline redirection iff SOFTWARE hive, USER
//!     hive, and offline Windows directory have all been configured, else
//!     `ERROR_FUNCTION_FAILED` (`1627` / `0x65b`, per `0x1800bf491`).
//!   - `dwContext == 2`: opens `HKLM\<szPath>` (`KEY_READ`), validates
//!     `<hive>\Microsoft\Windows NT\CurrentVersion\SystemRoot` syntax and length
//!     (`1..=247` chars, appends `\Installer\` per `0x1800bec78`), opens
//!     `<hive>\Classes` (`KEY_READ`), and stores handles + online prefix.
//!   - `dwContext == 3`: opens `HKLM\<szPath>` (`KEY_READ`) and stores the
//!     offline user hive handle (`0x1800bf467`).
//!   - `dwContext == 4`: validates `<szPath>` (`1..=248` chars after optional
//!     trailing `\`) as an existing, symlink-free, bounded guest directory via
//!     `openat(O_DIRECTORY | O_NOFOLLOW)` (rejecting `..`, `%`, unbounded roots,
//!     and protected host/keystore paths), storing `<dir>\Installer\`.
//!   - Any other `dwContext` returns `ERROR_INVALID_PARAMETER` (`0x57`).
//!
//! The guest feature cache in `cache238` is invalidated on context changes
//! and user-data teardown.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::advapi32::{
    registry_create_inheriting_with_disposition, token_user_sid, user_object_check,
    AdjustTokenPrivileges, CheckTokenMembership, ConvertSidToStringSidW, ConvertStringSidToSidW,
    GetSecurityDescriptorDacl, GetSecurityDescriptorGroup, GetSecurityDescriptorOwner,
    GetSecurityInfo, GetTokenInformation, InitializeSecurityDescriptor, LookupPrivilegeValueW,
    MakeSelfRelativeSD, OpenProcessToken, OpenThreadToken, RegCloseKey, RegDeleteKeyW,
    RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, SetEntriesInAclW, SetSecurityDescriptorDacl, SetSecurityDescriptorGroup,
    SetSecurityDescriptorOwner, SetSecurityInfo,
};
use crate::kernel32::memory::LocalFree;
use crate::kernel32::process::GetCurrentProcess;
use crate::kernel32::threads::{CloseHandle, GetCurrentThread};
use crate::misc::shell32::SHGetFolderPathW;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::LazyLock;

const HKCR_LO: usize = 0x8000_0000;
const HKCU_LO: usize = 0x8000_0001;
const HKLM_LO: usize = 0x8000_0002;
const HKU_LO: usize = 0x8000_0003;
const HKCC_LO: usize = 0x8000_0005;

const HKLM: HANDLE = HKLM_LO as HANDLE;

const LOCAL_SYSTEM_SID: &str = "S-1-5-18";
const INSTALLER_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Installer";
const SHARED_DLLS_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs";

const ERROR_NO_TOKEN: u32 = 1008;
const ERROR_NOT_ALL_ASSIGNED: u32 = 1300;
const ERROR_INSTALL_ALREADY_RUNNING: u32 = 1618;
const ERROR_FUNCTION_NOT_CALLED: u32 = 1626;

const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const KEY_ENUMERATE_SUB_KEYS: u32 = 0x0008;
const KEY_NOTIFY: u32 = 0x0010;
const KEY_WOW64_64KEY: u32 = 0x0100;
const KEY_WOW64_32KEY: u32 = 0x0200;
const KEY_READ: u32 = 0x0002_0019;
const KEY_ALL_ACCESS: u32 = 0x000f_003f;
const DELETE_ACCESS: u32 = 0x0001_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;

/// Maximum SAM bits permitted on `open_key` while read-only offline mode is active.
const OFFLINE_READ_ONLY_SAM: u32 = KEY_QUERY_VALUE
    | KEY_ENUMERATE_SUB_KEYS
    | KEY_NOTIFY
    | READ_CONTROL
    | SYNCHRONIZE
    | KEY_WOW64_64KEY
    | KEY_WOW64_32KEY;

const SE_REGISTRY_KEY: u32 = 4;
const OWNER_SECURITY_INFORMATION: u32 = 0x1;
const DACL_SECURITY_INFORMATION: u32 = 0x4;

const KEY_GENERIC_MAP: [u32; 4] = [0x0002_0019, 0x0002_0006, 0x0002_0019, 0x000f_003f];

const SET_ACCESS: u32 = 2;
const TRUSTEE_IS_SID: u32 = 0;
const TRUSTEE_IS_USER: u32 = 1;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
const SE_PRIVILEGE_ENABLED: u32 = 0x0000_0002;
const TOKEN_PRIVILEGES_CLASS: u32 = 3;
const TOKEN_ELEVATION_CLASS: u32 = 20;
const EFFECTIVE_TOKEN_PSEUDO: HANDLE = -6isize as HANDLE;

// S-1-5-32-544 (BUILTIN\Administrators).
const BUILTIN_ADMINS_SID: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];

const OFFLINE_CONTEXT_RESET: u32 = 0;
const OFFLINE_CONTEXT_ENABLE: u32 = 1;
const OFFLINE_CONTEXT_SOFTWARE_HIVE: u32 = 2;
const OFFLINE_CONTEXT_USER_HIVE: u32 = 3;
const OFFLINE_CONTEXT_WINDOWS_DIR: u32 = 4;

const MAX_OFFLINE_PATH_CHARS: usize = 260;
const INSTALLER_SUFFIX: &str = r"\Installer\";
const INSTALLER_SUFFIX_LEN: usize = 11;

const MAX_ENUM_ITEMS: usize = 65_536;
const MAX_TREE_DEPTH: usize = 64;
const MAX_TREE_KEYS: usize = 8_192;
const MAX_SID_CHARS: usize = 256;
const MAX_SD_BYTES: usize = 65_536;

// Retail 0x180290f40: (x86_csidl, x64_csidl) special folder pairs.
const SPECIAL_FOLDER_CSIDLS: [(i32, i32); 3] = [
    (0x29, 0x25), // CSIDL_SYSTEMX86 -> CSIDL_SYSTEM
    (0x2c, 0x2b), // CSIDL_PROGRAM_FILES_COMMONX86 -> CSIDL_PROGRAM_FILES_COMMON
    (0x2a, 0x26), // CSIDL_PROGRAM_FILESX86 -> CSIDL_PROGRAM_FILES
];

#[repr(C)]
struct TrusteeW {
    multiple: *mut c_void,
    operation: u32,
    form: u32,
    kind: u32,
    padding: u32,
    name: *mut c_void,
}

#[repr(C)]
struct ExplicitAccessW {
    permissions: u32,
    mode: u32,
    inheritance: u32,
    padding: u32,
    trustee: TrusteeW,
}

const _: () = {
    assert!(std::mem::size_of::<TrusteeW>() == 32);
    assert!(std::mem::size_of::<ExplicitAccessW>() == 48);
};

// ---------------------------------------------------------------------------
// Offline servicing context state, operation guards & consumers
// Lock ordering invariant: ALWAYS acquire `msi_state()` BEFORE `OFFLINE_CONTEXT`.
// Never acquire `msi_state()` while holding `OFFLINE_CONTEXT`.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct OfflineContext {
    active: bool,
    consumers: usize,
    active_teardowns: usize,
    configuring: bool,
    software_key: Option<usize>,
    classes_key: Option<usize>,
    user_key: Option<usize>,
    online_installer_prefix: String,
    offline_installer_prefix: String,
}

static OFFLINE_CONTEXT: LazyLock<Mutex<OfflineContext>> = LazyLock::new(Default::default);

struct RegHandle(HANDLE);

impl RegHandle {
    fn into_raw(self) -> HANDLE {
        let h = self.0;
        std::mem::forget(self);
        h
    }
}

impl Drop for RegHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

struct LocalMemGuard(*mut c_void);

impl Drop for LocalMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

fn close_raw_key(handle: Option<usize>) {
    if let Some(raw) = handle {
        unsafe {
            RegCloseKey(raw as HANDLE);
        }
    }
}

fn has_active_install_or_transaction(state: &MsiGlobalState) -> bool {
    state.running_installation
        || state
            .handles
            .values()
            .any(|obj| matches!(obj, MsiObject::Transaction(Some(_))))
}

/// RAII guard for `MsiDeleteUserData`: rejects offline mode, active installs,
/// open transactions, concurrent context changes, and overlapping teardowns,
/// and blocks `MsiSetOfflineContextW` until dropped.
struct TeardownGuard(());

impl TeardownGuard {
    fn enter() -> Result<Self, u32> {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
        if ctx.active {
            return Err(ERROR_FUNCTION_NOT_CALLED);
        }
        if ctx.configuring || ctx.consumers != 0
            || ctx.active_teardowns > 0
            || has_active_install_or_transaction(&state)
        {
            return Err(ERROR_INSTALL_ALREADY_RUNNING);
        }
        ctx.active_teardowns += 1;
        Ok(Self(()))
    }
}

impl Drop for TeardownGuard {
    fn drop(&mut self) {
        let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
        ctx.active_teardowns = ctx.active_teardowns.saturating_sub(1);
    }
}

/// RAII guard for `MsiSetOfflineContextW`: blocks toggling during teardown,
/// active installations, open transactions, or concurrent context mutations.
struct OfflineConfigGuard(());

impl OfflineConfigGuard {
    fn enter() -> Result<Self, u32> {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
        if has_active_install_or_transaction(&state) || ctx.active_teardowns > 0 || ctx.configuring || ctx.consumers != 0
        {
            return Err(ERROR_FUNCTION_NOT_CALLED);
        }
        ctx.configuring = true;
        Ok(Self(()))
    }
}

impl Drop for OfflineConfigGuard {
    fn drop(&mut self) {
        let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
        ctx.configuring = false;
    }
}

fn predefined_hive_lo(root: HANDLE) -> Option<usize> {
    let v = root as usize;
    let lo = v as u32 as usize;
    let hi = v >> 32;
    if (hi == 0 || hi == 0xFFFF_FFFF) && (HKCR_LO..=HKCC_LO).contains(&lo) {
        Some(lo)
    } else {
        None
    }
}

fn remap_key_parts<'a>(
    ctx: &OfflineContext,
    root: HANDLE,
    path: &'a str,
) -> Option<(HANDLE, &'a str)> {
    if !ctx.active {
        return None;
    }
    match predefined_hive_lo(root)? {
        HKCR_LO => {
            if path.is_empty() {
                return None;
            }
            ctx.classes_key.map(|h| (h as HANDLE, path))
        }
        HKCU_LO => {
            if path.is_empty() {
                return None;
            }
            ctx.user_key.map(|h| (h as HANDLE, path))
        }
        HKLM_LO => {
            let sw = ctx.software_key?;
            // Retail 0x1800befc9..0x1800bf010: case-insensitive "Software" prefix
            // followed by NUL or '\\'.
            let prefix = path.get(..8)?;
            if !prefix.eq_ignore_ascii_case("Software") {
                return None;
            }
            match path.as_bytes().get(8) {
                None => Some((sw as HANDLE, "")),
                Some(&b'\\') => Some((sw as HANDLE, &path[9..])),
                _ => None,
            }
        }
        HKU_LO => {
            if path.is_empty() || path.starts_with('\\') {
                return None;
            }
            let user = ctx.user_key?;
            match path.find('\\') {
                Some(pos) => Some((user as HANDLE, &path[pos + 1..])),
                None => Some((user as HANDLE, "")),
            }
        }
        _ => None,
    }
}

/// True when read-only offline servicing mode is currently active.
pub(in crate::misc::msi) fn is_offline_active() -> bool {
    OFFLINE_CONTEXT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active
}

/// Pin the hive selection over compound operations without holding a mutex
/// during filesystem access, guest callbacks, or calls into the registry.
pub(super) struct ContextPin(());

impl ContextPin {
    pub(super) fn acquire(write: bool) -> Result<Self, u32> {
        let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
        if ctx.configuring || ctx.active_teardowns != 0 {
            return Err(ERROR_INSTALL_ALREADY_RUNNING);
        }
        if write && ctx.active {
            return Err(ERROR_ACCESS_DENIED);
        }
        ctx.consumers += 1;
        Ok(Self(()))
    }
}

impl Drop for ContextPin {
    fn drop(&mut self) {
        OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner()).consumers -= 1;
    }
}

/// Caller holds msi_state, which also serializes teardown and configuration entry.
pub(super) fn allow_install() -> Result<(), u32> {
    let ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
    if ctx.active {
        Err(ERROR_FUNCTION_NOT_CALLED)
    } else if ctx.configuring || ctx.active_teardowns != 0 {
        Err(ERROR_INSTALL_ALREADY_RUNNING)
    } else {
        Ok(())
    }
}

/// Fail closed for shared MSI registration write paths when read-only offline
/// mode is active.
pub(in crate::misc::msi) fn reject_offline_write() -> Result<(), u32> {
    if is_offline_active() {
        Err(ERROR_ACCESS_DENIED)
    } else {
        Ok(())
    }
}

/// Open a guest registry key for MSI registration consumers, honoring an
/// active `MsiSetOfflineContextW` read-only hive redirection when enabled.
/// Rejects write SAM masks and never falls back to online predefined hives
/// while offline mode is active.
pub(in crate::misc::msi) unsafe fn open_key(
    root: HANDLE,
    path: &str,
    sam: u32,
    out: *mut HANDLE,
) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
    if ctx.active {
        if sam & !OFFLINE_READ_ONLY_SAM != 0 {
            out.write_unaligned(null_mut());
            return ERROR_ACCESS_DENIED;
        }
        if predefined_hive_lo(root).is_some() {
            let Some((target_root, target_path)) = remap_key_parts(&ctx, root, path) else {
                out.write_unaligned(null_mut());
                return ERROR_FILE_NOT_FOUND;
            };
            return RegOpenKeyExW(target_root, to_wide_z(target_path).as_ptr(), 0, sam, out);
        }
        return RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, sam, out);
    }
    RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, sam, out)
}

/// Create or open a guest registry key for MSI transaction/registration writes.
/// Fails closed with `ERROR_ACCESS_DENIED` while read-only offline mode is active.
pub(in crate::misc::msi) unsafe fn create_key_inheriting(
    root: HANDLE,
    path: &str,
    sam: u32,
    out: *mut HANDLE,
    disposition: *mut u32,
) -> u32 {
    let ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
    if ctx.active {
        if !out.is_null() {
            out.write_unaligned(null_mut());
        }
        return ERROR_ACCESS_DENIED;
    }
    registry_create_inheriting_with_disposition(
        root,
        to_wide_z(path).as_ptr(),
        sam,
        out,
        disposition,
    )
}

/// Rewrite a cached `<OnlineSystemRoot>\Installer\...` path to
/// `<OfflineWinDir>\Installer\...` while offline context is active
/// (retail `0x1800bee4c`). Returns `None` when inactive, unsafe, or non-matching.
pub(in crate::misc::msi) fn remap_installer_path(path: &str) -> Option<String> {
    if path.is_empty()
        || path.contains(['%', '\0'])
        || !registration::filelist::valid_cache_path(path)
    {
        return None;
    }
    let ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
    if !ctx.active
        || ctx.online_installer_prefix.is_empty()
        || ctx.offline_installer_prefix.is_empty()
    {
        return None;
    }
    let prefix = &ctx.online_installer_prefix;
    let normalized = path.replace('/', "\\");
    if normalized.len() <= prefix.len() {
        return None;
    }
    let head = normalized.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let tail = &normalized[prefix.len()..];
    if tail.is_empty()
        || tail.starts_with('\\')
        || tail.ends_with('\\')
        || !tail.split('\\').all(interchange::valid_leaf)
    {
        return None;
    }
    let candidate = format!("{}{tail}", ctx.offline_installer_prefix);
    if candidate.encode_utf16().count() >= MAX_OFFLINE_PATH_CHARS
        || candidate.contains(['%', '\0'])
        || !registration::filelist::valid_cache_path(&candidate)
    {
        return None;
    }
    Some(candidate)
}

// ---------------------------------------------------------------------------
// Secure guest path validation & zero-TOCTOU directory/file confinement
// ---------------------------------------------------------------------------

/// Validate absolute guest-drive directory syntax (`X:` or `X:\a\b`, no `..`,
/// `.`, `%`, `\0`, empty interior segments, or invalid Win32 leaf names).
/// Returns canonical backslash-normalized directory path without trailing `\`.
fn parse_guest_dir_syntax(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains(['%', '\0']) {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    let drive = format!("{}:", (bytes[0] as char).to_ascii_uppercase());
    if bytes.len() == 2 {
        return Some(drive);
    }
    if !matches!(bytes[2], b'\\' | b'/') {
        return None;
    }
    let rest = &raw[3..];
    if rest.is_empty() {
        return Some(drive);
    }
    let mut parts = Vec::new();
    for seg in rest.split(['\\', '/']) {
        if !interchange::valid_leaf(seg) {
            return None;
        }
        parts.push(seg);
    }
    Some(format!(r"{drive}\{}", parts.join(r"\")))
}

/// Validate absolute guest-drive file syntax (`X:\...\file`, no `..`, `.`,
/// `%`, `\0`, trailing slash, empty segments, or invalid Win32 leaf names).
fn parse_guest_file_syntax(raw: &str) -> Option<(String, &str)> {
    if raw.is_empty()
        || raw.contains(['%', '\0'])
        || raw.ends_with(['\\', '/'])
        || !registration::filelist::valid_cache_path(raw)
    {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    if !matches!(bytes[2], b'\\' | b'/') {
        return None;
    }
    let rest = &raw[3..];
    let mut parts: Vec<&str> = Vec::new();
    for seg in rest.split(['\\', '/']) {
        if !interchange::valid_leaf(seg) {
            return None;
        }
        parts.push(seg);
    }
    let leaf = parts.pop()?;
    let drive = format!("{}:", (bytes[0] as char).to_ascii_uppercase());
    let normalized = if parts.is_empty() {
        format!(r"{drive}\{leaf}")
    } else {
        format!(r"{drive}\{}\{leaf}", parts.join(r"\"))
    };
    Some((normalized, leaf))
}

/// Find the longest bounded guest mount matching `normalized` (already
/// backslash-normalized, without trailing `\`). Rejects unbounded roots (such
/// as `Z:\` -> `/`), private keystore mounts, and guest DOS symlink redirects.
fn find_bounded_mount(normalized: &str) -> Result<(PathBuf, Vec<String>), u32> {
    let dos_resolved = crate::kernel32::file::guest_dos_target(normalized.to_owned());
    if !dos_resolved.eq_ignore_ascii_case(normalized) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mounts = crate::path::list_mounts();
    let Some((prefix, root)) = mounts.into_iter().find(|(prefix, _)| {
        let trimmed = prefix.trim_end_matches('\\');
        normalized
            .get(..trimmed.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(trimmed))
            && matches!(normalized.as_bytes().get(trimmed.len()), None | Some(b'\\'))
    }) else {
        return Err(ERROR_ACCESS_DENIED);
    };
    let mount = root.canonicalize().map_err(|_| ERROR_ACCESS_DENIED)?;
    if mount.parent().is_none()
        || crate::path::is_host_private_keystore_path(&mount)
        || crate::path::is_host_private_keystore_ancestor(&mount)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    let trimmed_prefix = prefix.trim_end_matches('\\');
    let suffix_str = normalized[trimmed_prefix.len()..].trim_start_matches('\\');
    let suffix: Vec<String> = if suffix_str.is_empty() {
        Vec::new()
    } else {
        suffix_str.split('\\').map(str::to_owned).collect()
    };
    Ok((mount, suffix))
}

/// Scan `parent` directory for a unique case-insensitive match to `target`.
/// Returns `Ok(None)` if absent, `Err(ERROR_ACCESS_DENIED)` on ambiguity or I/O error.
fn find_ci_entry_name(parent: &File, target: &str) -> Result<Option<String>, u32> {
    struct DirGuard(*mut libc::DIR);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            unsafe {
                libc::closedir(self.0);
            }
        }
    }
    let dup = parent.try_clone().map_err(|_| ERROR_ACCESS_DENIED)?;
    let fd = dup.into_raw_fd();
    let dirp = unsafe { libc::fdopendir(fd) };
    if dirp.is_null() {
        drop(unsafe { File::from_raw_fd(fd) });
        return Err(ERROR_ACCESS_DENIED);
    }
    let guard = DirGuard(dirp);
    let mut found: Option<String> = None;
    loop {
        let entry = unsafe {
            *libc::__error() = 0;
            libc::readdir(guard.0)
        };
        if entry.is_null() {
            if unsafe { *libc::__error() } != 0 {
                return Err(ERROR_ACCESS_DENIED);
            }
            return Ok(found);
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        let Ok(text) = name.to_str() else {
            continue;
        };
        if text.eq_ignore_ascii_case(target) {
            if found.is_some() {
                return Err(ERROR_ACCESS_DENIED);
            }
            found = Some(text.to_owned());
        }
    }
}

/// Open a direct child directory of `parent` strictly with `O_DIRECTORY | O_NOFOLLOW`.
/// Returns `Ok(None)` only when the child does not exist; symlinks, files,
/// protected directories, and ambiguous case-folded names return `Err(ERROR_ACCESS_DENIED)`.
fn open_confined_child_dir(
    parent: &File,
    parent_host: &Path,
    name: &str,
) -> Result<Option<(File, PathBuf)>, u32> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let c_exact = CString::new(name).map_err(|_| ERROR_ACCESS_DENIED)?;
    let mut fd = unsafe { libc::openat(parent.as_raw_fd(), c_exact.as_ptr(), flags) };
    let actual_name = if fd >= 0 {
        name.to_owned()
    } else {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno != libc::ENOENT {
            return Err(ERROR_ACCESS_DENIED);
        }
        let Some(matched) = find_ci_entry_name(parent, name)? else {
            return Ok(None);
        };
        let c_matched = CString::new(matched.as_str()).map_err(|_| ERROR_ACCESS_DENIED)?;
        fd = unsafe { libc::openat(parent.as_raw_fd(), c_matched.as_ptr(), flags) };
        if fd < 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        matched
    };
    let dir = unsafe { File::from_raw_fd(fd) };
    let host = parent_host.join(actual_name);
    if crate::path::is_protected_traversal_fd(dir.as_raw_fd())
        || crate::path::is_host_private_keystore_path(&host)
        || crate::path::is_protected_host_write(&host)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(Some((dir, host)))
}

/// Open a canonical bounded mount directory and walk `components` with
/// `O_DIRECTORY | O_NOFOLLOW`. Returns `Ok(None)` if an intermediate directory
/// does not exist; symlinks, files, and protected paths return `Err(ERROR_ACCESS_DENIED)`.
fn walk_confined_dir(
    mount: &Path,
    components: &[String],
) -> Result<Option<(File, PathBuf)>, u32> {
    let c_mount = CString::new(mount.as_os_str().as_encoded_bytes()).map_err(|_| ERROR_ACCESS_DENIED)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let fd = unsafe { libc::open(c_mount.as_ptr(), flags) };
    if fd < 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mut cur_dir = unsafe { File::from_raw_fd(fd) };
    let mut cur_host = mount.to_path_buf();
    // We traverse these directories, never delete them. A protected file
    // elsewhere in the same mount must not deny access to its siblings.
    if crate::path::is_protected_traversal_fd(cur_dir.as_raw_fd())
        || crate::path::is_host_private_keystore_path(&cur_host)
        || crate::path::is_protected_host_write(&cur_host)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    for comp in components {
        let Some((next_dir, next_host)) = open_confined_child_dir(&cur_dir, &cur_host, comp)? else {
            return Ok(None);
        };
        cur_dir = next_dir;
        cur_host = next_host;
    }
    Ok(Some((cur_dir, cur_host)))
}

/// Validate an offline Windows directory path (`MsiSetOfflineContextW(4, ...)`):
/// requires bounded guest mount, no `..`/`%`/symlinks/protected paths, existing
/// directory, and VFS agreement. Returns backslash-normalized path without trailing `\`.
fn validate_confined_offline_dir(raw_trimmed: &str) -> Result<String, u32> {
    let normalized = parse_guest_dir_syntax(raw_trimmed).ok_or(ERROR_INVALID_PARAMETER)?;
    let (mount, suffix) = find_bounded_mount(&normalized).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let Some((_dir, resolved_host)) =
        walk_confined_dir(&mount, &suffix).map_err(|_| ERROR_INVALID_PARAMETER)?
    else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    let vfs_agrees = crate::path::to_host(&normalized)
        .and_then(|p| p.canonicalize().ok())
        .is_some_and(|p| p == resolved_host);
    if !vfs_agrees {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(normalized)
}

/// Look up a regular-file leaf inside a pinned `parent_dir` using `fstatat(AT_SYMLINK_NOFOLLOW)`.
/// Returns `Ok(None)` when absent; symlinks, directories, devices, and ambiguous names fail.
fn lookup_confined_regular_leaf(
    parent_dir: &File,
    parent_host: &Path,
    leaf: &str,
) -> Result<Option<(CString, PathBuf, libc::stat)>, u32> {
    let c_exact = CString::new(leaf).map_err(|_| ERROR_ACCESS_DENIED)?;
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    let rc = unsafe {
        libc::fstatat(
            parent_dir.as_raw_fd(),
            c_exact.as_ptr(),
            st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    let (c_actual, actual_name, st) = if rc == 0 {
        (c_exact, leaf.to_owned(), unsafe { st.assume_init() })
    } else {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno != libc::ENOENT {
            return Err(ERROR_ACCESS_DENIED);
        }
        let Some(matched) = find_ci_entry_name(parent_dir, leaf)? else {
            return Ok(None);
        };
        let c_matched = CString::new(matched.as_str()).map_err(|_| ERROR_ACCESS_DENIED)?;
        let rc2 = unsafe {
            libc::fstatat(
                parent_dir.as_raw_fd(),
                c_matched.as_ptr(),
                st.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc2 != 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        (c_matched, matched, unsafe { st.assume_init() })
    };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(Some((c_actual, parent_host.join(actual_name), st)))
}

// ---------------------------------------------------------------------------
// Offline context configuration (`MsiSetOfflineContextW`)
// ---------------------------------------------------------------------------

fn read_reg_string(hkey: HANDLE, value_name: &str) -> Result<Option<String>, u32> {
    let wname = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut bytes = 0u32;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wname.as_ptr(),
            null_mut(),
            &mut ty,
            null_mut(),
            &mut bytes,
        )
    };
    match rc {
        ERROR_FILE_NOT_FOUND => return Ok(None),
        ERROR_SUCCESS => {}
        other => return Err(other),
    }
    if !matches!(ty, 1 | 2) || bytes % 2 != 0 || bytes as usize > 65_536 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut buf = vec![0u8; bytes as usize];
    let mut read_len = bytes;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wname.as_ptr(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut read_len,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    if !matches!(ty, 1 | 2) || read_len % 2 != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    buf.truncate(read_len as usize);
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16(&units[..end])
        .map(Some)
        .map_err(|_| ERROR_INVALID_PARAMETER)
}

fn is_valid_reg_subkey_path(subkey: &str) -> bool {
    !subkey.is_empty()
        && !subkey.starts_with('\\')
        && !subkey.ends_with('\\')
        && !subkey.contains('\0')
        && !subkey.contains(r"\\")
}

fn read_offline_system_root(software_hive: HANDLE) -> Result<String, u32> {
    // Retail 0x1800bec78: open Microsoft\Windows NT\CurrentVersion under the
    // offline SOFTWARE hive and read REG_SZ "SystemRoot".
    let mut cv_raw = null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            software_hive,
            to_wide_z(r"Microsoft\Windows NT\CurrentVersion").as_ptr(),
            0,
            KEY_READ,
            &mut cv_raw,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let cv_key = RegHandle(cv_raw);
    let Some(sys_root) = read_reg_string(cv_key.0, "SystemRoot")? else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    let mut char_len = sys_root.encode_utf16().count();
    // Retail 0x1800bedc2: length must be 1..=247 (0x1..=0xf7) so appending
    // "\Installer\" (11 chars) fits strictly inside MAX_PATH (260).
    if char_len == 0 || char_len > 0xf7 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let trimmed = if let Some(stripped) = sys_root.strip_suffix('\\') {
        char_len -= 1;
        stripped
    } else {
        sys_root.as_str()
    };
    let normalized = parse_guest_dir_syntax(trimmed).ok_or(ERROR_INVALID_PARAMETER)?;
    let norm_len = normalized.encode_utf16().count();
    if char_len == 0
        || norm_len == 0
        || norm_len + INSTALLER_SUFFIX_LEN >= MAX_OFFLINE_PATH_CHARS
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(format!("{normalized}{INSTALLER_SUFFIX}"))
}

fn set_offline_context_inner(dw_context: u32, sz_path: LPCWSTR) -> u32 {
    let _config_guard = match OfflineConfigGuard::enter() {
        Ok(g) => g,
        Err(rc) => return rc,
    };

    match dw_context {
        OFFLINE_CONTEXT_RESET => {
            let (old_sw, old_cls, old_usr) = {
                let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
                let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
                if has_active_install_or_transaction(&state) || ctx.active_teardowns > 0 {
                    return ERROR_FUNCTION_NOT_CALLED;
                }
                ctx.active = false;
                super::cache238::note_msi_config_change();
                ctx.online_installer_prefix.clear();
                ctx.offline_installer_prefix.clear();
                (
                    ctx.software_key.take(),
                    ctx.classes_key.take(),
                    ctx.user_key.take(),
                )
            };
            close_raw_key(old_sw);
            close_raw_key(old_cls);
            close_raw_key(old_usr);
            ERROR_SUCCESS
        }
        OFFLINE_CONTEXT_ENABLE => {
            let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
            if has_active_install_or_transaction(&state) || ctx.active_teardowns > 0 {
                return ERROR_FUNCTION_NOT_CALLED;
            }
            if ctx.software_key.is_none()
                || ctx.classes_key.is_none()
                || ctx.user_key.is_none()
                || ctx.online_installer_prefix.is_empty()
                || ctx.offline_installer_prefix.is_empty()
            {
                return ERROR_FUNCTION_FAILED;
            }
            ctx.active = true;
            super::cache238::note_msi_config_change();
            ERROR_SUCCESS
        }
        OFFLINE_CONTEXT_SOFTWARE_HIVE => {
            let Ok(subkey) = input::text(sz_path) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !is_valid_reg_subkey_path(&subkey) {
                return ERROR_INVALID_PARAMETER;
            }
            let mut sw_raw = null_mut();
            let rc = unsafe {
                RegOpenKeyExW(
                    HKLM,
                    to_wide_z(&subkey).as_ptr(),
                    0,
                    KEY_READ,
                    &mut sw_raw,
                )
            };
            if rc != ERROR_SUCCESS {
                return ERROR_INVALID_PARAMETER;
            }
            let sw_key = RegHandle(sw_raw);
            let online_prefix = match read_offline_system_root(sw_key.0) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let mut cls_raw = null_mut();
            let rc = unsafe {
                RegOpenKeyExW(
                    sw_key.0,
                    to_wide_z("Classes").as_ptr(),
                    0,
                    KEY_READ,
                    &mut cls_raw,
                )
            };
            if rc != ERROR_SUCCESS {
                return ERROR_INVALID_PARAMETER;
            }
            let cls_key = RegHandle(cls_raw);
            let (old_sw, old_cls) = {
                let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
                let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
                if has_active_install_or_transaction(&state) || ctx.active_teardowns > 0 {
                    return ERROR_FUNCTION_NOT_CALLED;
                }
                ctx.online_installer_prefix = online_prefix;
                super::cache238::note_msi_config_change();
                (
                    ctx.software_key.replace(sw_key.into_raw() as usize),
                    ctx.classes_key.replace(cls_key.into_raw() as usize),
                )
            };
            close_raw_key(old_sw);
            close_raw_key(old_cls);
            ERROR_SUCCESS
        }
        OFFLINE_CONTEXT_USER_HIVE => {
            let Ok(subkey) = input::text(sz_path) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !is_valid_reg_subkey_path(&subkey) {
                return ERROR_INVALID_PARAMETER;
            }
            let mut usr_raw = null_mut();
            let rc = unsafe {
                RegOpenKeyExW(
                    HKLM,
                    to_wide_z(&subkey).as_ptr(),
                    0,
                    KEY_READ,
                    &mut usr_raw,
                )
            };
            if rc != ERROR_SUCCESS {
                return ERROR_INVALID_PARAMETER;
            }
            let usr_key = RegHandle(usr_raw);
            let old_usr = {
                let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
                let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
                if has_active_install_or_transaction(&state) || ctx.active_teardowns > 0 {
                    return ERROR_FUNCTION_NOT_CALLED;
                }
                super::cache238::note_msi_config_change();
                ctx.user_key.replace(usr_key.into_raw() as usize)
            };
            close_raw_key(old_usr);
            ERROR_SUCCESS
        }
        OFFLINE_CONTEXT_WINDOWS_DIR => {
            let Ok(raw_dir) = input::text(sz_path) else {
                return ERROR_INVALID_PARAMETER;
            };
            let raw_len = raw_dir.encode_utf16().count();
            if raw_len == 0 || raw_len >= MAX_OFFLINE_PATH_CHARS {
                return ERROR_INVALID_PARAMETER;
            }
            let trimmed = raw_dir.strip_suffix('\\').unwrap_or(raw_dir.as_str());
            let trimmed_len = trimmed.encode_utf16().count();
            if trimmed_len == 0 || trimmed_len > 0x103 {
                return ERROR_INVALID_PARAMETER;
            }
            let normalized = match validate_confined_offline_dir(trimmed) {
                Ok(n) => n,
                Err(rc) => return rc,
            };
            let norm_len = normalized.encode_utf16().count();
            if norm_len + INSTALLER_SUFFIX_LEN >= MAX_OFFLINE_PATH_CHARS {
                return ERROR_FUNCTION_FAILED;
            }
            let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let mut ctx = OFFLINE_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
            if has_active_install_or_transaction(&state) || ctx.active_teardowns > 0 {
                return ERROR_FUNCTION_NOT_CALLED;
            }
            ctx.offline_installer_prefix = format!("{normalized}{INSTALLER_SUFFIX}");
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_PARAMETER,
    }
}

// ---------------------------------------------------------------------------
// Real guest elevation, registry ACL preflight & retail repair
// ---------------------------------------------------------------------------

/// Verify real guest elevation: the effective guest token must be a non-anonymous,
/// non-filtered member of `BUILTIN\Administrators` (`S-1-5-32-544`).
fn caller_is_elevated() -> bool {
    let mut member: BOOL = FALSE;
    let mut elevated: u32 = 0;
    let mut ret_len: u32 = 0;
    unsafe {
        CheckTokenMembership(
            null_mut(),
            BUILTIN_ADMINS_SID.as_ptr().cast(),
            &mut member,
        ) != FALSE
            && member != FALSE
            && GetTokenInformation(
                EFFECTIVE_TOKEN_PSEUDO,
                TOKEN_ELEVATION_CLASS,
                (&mut elevated as *mut u32).cast::<u8>(),
                4,
                &mut ret_len,
            ) != FALSE
            && ret_len >= 4
            && elevated != 0
    }
}

use crate::advapi32::registry_key_security as read_key_sd;

fn sd_allows_access(sd: &[u8], desired: u32) -> Result<(), u32> {
    user_object_check(sd, desired, KEY_GENERIC_MAP).map(|_| ())
}

fn check_open_key_acl(hkey: HANDLE, desired: u32) -> Result<(), u32> {
    match read_key_sd(hkey)? {
        Some(sd) => sd_allows_access(&sd, desired),
        None => Ok(()),
    }
}

/// Read-only check for whether the effective guest token holds
/// `SeTakeOwnershipPrivilege` (enabled or disabled), without mutating token state.
fn effective_token_has_take_ownership_privilege() -> bool {
    unsafe {
        let mut target_luid = 0u64;
        if LookupPrivilegeValueW(
            null(),
            to_wide_z("SeTakeOwnershipPrivilege").as_ptr(),
            &mut target_luid,
        ) == FALSE
        {
            return false;
        }
        let mut need = 0u32;
        GetTokenInformation(
            EFFECTIVE_TOKEN_PSEUDO,
            TOKEN_PRIVILEGES_CLASS,
            null_mut(),
            0,
            &mut need,
        );
        if need < 4 || need as usize > 16_384 {
            return false;
        }
        let mut buf = vec![0u8; need as usize];
        let mut used = 0u32;
        if GetTokenInformation(
            EFFECTIVE_TOKEN_PSEUDO,
            TOKEN_PRIVILEGES_CLASS,
            buf.as_mut_ptr(),
            need,
            &mut used,
        ) == FALSE
            || used < 4
        {
            return false;
        }
        let count = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let max_entries = ((used as usize).saturating_sub(4)) / 12;
        for i in 0..count.min(max_entries) {
            let off = 4 + i * 12;
            let luid = u64::from_le_bytes(buf[off..off + 8].try_into().unwrap());
            if luid == target_luid {
                return true;
            }
        }
        false
    }
}

/// Build an in-memory self-relative SD simulating owner replacement and/or
/// retail `SetEntriesInAclW(SET_ACCESS, KEY_ALL_ACCESS)` for the current token
/// user SID, without touching any registry key.
unsafe fn simulate_sd_mutation(
    current_sd: &[u8],
    replace_owner: bool,
    apply_dacl_repair: bool,
) -> Option<Vec<u8>> {
    let mut owner_ptr: *mut u8 = null_mut();
    let mut owner_def: BOOL = FALSE;
    if GetSecurityDescriptorOwner(current_sd.as_ptr(), &mut owner_ptr, &mut owner_def) == FALSE {
        return None;
    }
    let mut group_ptr: *mut u8 = null_mut();
    let mut group_def: BOOL = FALSE;
    if GetSecurityDescriptorGroup(current_sd.as_ptr(), &mut group_ptr, &mut group_def) == FALSE {
        return None;
    }
    let mut dacl_present: BOOL = FALSE;
    let mut old_dacl_ptr: *mut u8 = null_mut();
    let mut dacl_def: BOOL = FALSE;
    if GetSecurityDescriptorDacl(
        current_sd.as_ptr(),
        &mut dacl_present,
        &mut old_dacl_ptr,
        &mut dacl_def,
    ) == FALSE
    {
        return None;
    }

    let mut user_sid = token_user_sid();
    let mut new_dacl_guard = LocalMemGuard(null_mut());
    let final_dacl_ptr: *const u8 = if apply_dacl_repair {
        let mut ea = ExplicitAccessW {
            permissions: KEY_ALL_ACCESS,
            mode: SET_ACCESS,
            inheritance: 0,
            padding: 0,
            trustee: TrusteeW {
                multiple: null_mut(),
                operation: 0,
                form: TRUSTEE_IS_SID,
                kind: TRUSTEE_IS_USER,
                padding: 0,
                name: user_sid.as_mut_ptr().cast(),
            },
        };
        let mut new_dacl: *mut c_void = null_mut();
        let old_arg = if dacl_present != FALSE {
            old_dacl_ptr.cast::<c_void>()
        } else {
            null_mut()
        };
        if SetEntriesInAclW(
            1,
            (&mut ea as *mut ExplicitAccessW).cast(),
            old_arg,
            &mut new_dacl,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        new_dacl_guard.0 = new_dacl;
        new_dacl.cast::<u8>()
    } else {
        old_dacl_ptr
    };

    let mut abs_sd = [0u8; 40];
    if InitializeSecurityDescriptor(abs_sd.as_mut_ptr(), 1) == FALSE {
        return None;
    }
    let eff_owner = if replace_owner {
        user_sid.as_ptr()
    } else {
        owner_ptr
    };
    if !eff_owner.is_null()
        && SetSecurityDescriptorOwner(
            abs_sd.as_mut_ptr(),
            eff_owner,
            if replace_owner { FALSE } else { owner_def },
        ) == FALSE
    {
        return None;
    }
    if !group_ptr.is_null()
        && SetSecurityDescriptorGroup(abs_sd.as_mut_ptr(), group_ptr, group_def) == FALSE
    {
        return None;
    }
    let present_flag = if apply_dacl_repair { TRUE } else { dacl_present };
    let defaulted_flag = if apply_dacl_repair { FALSE } else { dacl_def };
    if SetSecurityDescriptorDacl(
        abs_sd.as_mut_ptr(),
        present_flag,
        final_dacl_ptr,
        defaulted_flag,
    ) == FALSE
    {
        return None;
    }

    let mut rel_len = 0u32;
    MakeSelfRelativeSD(abs_sd.as_ptr(), null_mut(), &mut rel_len);
    if rel_len < 20 || rel_len as usize > MAX_SD_BYTES {
        return None;
    }
    let mut rel_sd = vec![0u8; rel_len as usize];
    if MakeSelfRelativeSD(abs_sd.as_ptr(), rel_sd.as_mut_ptr(), &mut rel_len) == FALSE {
        return None;
    }
    rel_sd.truncate(rel_len as usize);
    Some(rel_sd)
}

/// Zero-mutation preflight check: returns `Ok(false)` if `sd` already grants
/// `desired`, `Ok(true)` if retail ownership/DACL repair is genuinely allowed
/// and would grant `desired`, or `Err(ERROR_ACCESS_DENIED)` otherwise.
fn preflight_key_access(sd: &[u8], desired: u32) -> Result<bool, u32> {
    if sd_allows_access(sd, desired).is_ok() {
        return Ok(false);
    }
    let mut replace_owner = false;
    if sd_allows_access(sd, READ_CONTROL | WRITE_DAC).is_err() {
        if !effective_token_has_take_ownership_privilege() {
            return Err(ERROR_ACCESS_DENIED);
        }
        let Some(owner_sd) = (unsafe { simulate_sd_mutation(sd, true, false) }) else {
            return Err(ERROR_ACCESS_DENIED);
        };
        if sd_allows_access(&owner_sd, READ_CONTROL | WRITE_DAC).is_err() {
            return Err(ERROR_ACCESS_DENIED);
        }
        replace_owner = true;
    }
    let Some(repaired_sd) = (unsafe { simulate_sd_mutation(sd, replace_owner, true) }) else {
        return Err(ERROR_ACCESS_DENIED);
    };
    sd_allows_access(&repaired_sd, desired)?;
    Ok(true)
}

/// Open the caller's effective token (thread impersonation token if active,
/// else process token) with `access`.
unsafe fn open_effective_token(access: u32) -> Option<HANDLE> {
    let mut tok = null_mut();
    if OpenThreadToken(GetCurrentThread(), access, TRUE, &mut tok) != FALSE {
        return Some(tok);
    }
    if crate::teb::last_error() != ERROR_NO_TOKEN {
        return None;
    }
    if OpenProcessToken(GetCurrentProcess(), access, &mut tok) != FALSE {
        return Some(tok);
    }
    None
}

/// Retail `0x18008dc74`: attempt to enable `SeTakeOwnershipPrivilege` on the
/// effective token and set key ownership if the guest token actually holds
/// that privilege. Restores previous privilege state before returning.
unsafe fn try_take_ownership(parent: HANDLE, child: &str) -> bool {
    let Some(token) = open_effective_token(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY) else {
        return false;
    };
    struct TokenGuard(HANDLE);
    impl Drop for TokenGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let _tok_guard = TokenGuard(token);

    let mut luid = 0u64;
    if LookupPrivilegeValueW(
        null(),
        to_wide_z("SeTakeOwnershipPrivilege").as_ptr(),
        &mut luid,
    ) == FALSE
    {
        return false;
    }

    let mut tp = [0u32; 4];
    tp[0] = 1;
    tp[1] = luid as u32;
    tp[2] = (luid >> 32) as u32;
    tp[3] = SE_PRIVILEGE_ENABLED;

    let mut prev = [0u32; 4];
    let mut prev_len = 0u32;
    let ok = AdjustTokenPrivileges(
        token,
        FALSE,
        tp.as_ptr(),
        std::mem::size_of_val(&prev) as u32,
        prev.as_mut_ptr(),
        &mut prev_len,
    );
    let adjust_err = crate::teb::last_error();
    if ok == FALSE || adjust_err == ERROR_NOT_ALL_ASSIGNED || adjust_err != ERROR_SUCCESS {
        return false;
    }

    let mut owner_sid = token_user_sid();
    let mut raw = null_mut();
    let open_rc = RegOpenKeyExW(parent, to_wide_z(child).as_ptr(), 0, WRITE_OWNER, &mut raw);
    let taken = if open_rc == ERROR_SUCCESS {
        let key = RegHandle(raw);
        let rc = SetSecurityInfo(
            key.0,
            SE_REGISTRY_KEY,
            OWNER_SECURITY_INFORMATION,
            owner_sid.as_mut_ptr().cast(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        rc == ERROR_SUCCESS
    } else {
        false
    };

    if prev_len >= 16 {
        AdjustTokenPrivileges(token, FALSE, prev.as_ptr(), 0, null_mut(), null_mut());
    }
    taken
}

/// Retail `0x180088c23..0x180088c6b` + `0x180087d48`: commit-time ACL repair
/// (only invoked after full subtree preflight has verified repair is allowed).
unsafe fn try_repair_key_acl(parent: HANDLE, child: &str, current_sd: &[u8]) -> bool {
    let mut sd = current_sd.to_vec();
    if sd_allows_access(&sd, READ_CONTROL | WRITE_DAC).is_err() {
        if !try_take_ownership(parent, child) {
            return false;
        }
        let mut probe = null_mut();
        if RegOpenKeyExW(parent, to_wide_z(child).as_ptr(), 0, READ_CONTROL, &mut probe)
            != ERROR_SUCCESS
        {
            return false;
        }
        let probe_key = RegHandle(probe);
        match read_key_sd(probe_key.0) {
            Ok(Some(updated)) => sd = updated,
            _ => return false,
        }
        if sd_allows_access(&sd, READ_CONTROL | WRITE_DAC).is_err() {
            return false;
        }
    }

    let mut raw = null_mut();
    if RegOpenKeyExW(
        parent,
        to_wide_z(child).as_ptr(),
        0,
        READ_CONTROL | WRITE_DAC,
        &mut raw,
    ) != ERROR_SUCCESS
    {
        return false;
    }
    let key = RegHandle(raw);

    let mut old_dacl: *mut c_void = null_mut();
    let mut sd_buf: *mut c_void = null_mut();
    let rc = GetSecurityInfo(
        key.0,
        SE_REGISTRY_KEY,
        DACL_SECURITY_INFORMATION,
        null_mut(),
        null_mut(),
        &mut old_dacl,
        null_mut(),
        &mut sd_buf,
    );
    let _sd_guard = LocalMemGuard(sd_buf);
    if rc != ERROR_SUCCESS {
        return false;
    }

    let mut user_sid = token_user_sid();
    let mut ea = ExplicitAccessW {
        permissions: KEY_ALL_ACCESS,
        mode: SET_ACCESS,
        inheritance: 0,
        padding: 0,
        trustee: TrusteeW {
            multiple: null_mut(),
            operation: 0,
            form: TRUSTEE_IS_SID,
            kind: TRUSTEE_IS_USER,
            padding: 0,
            name: user_sid.as_mut_ptr().cast(),
        },
    };
    let mut new_dacl: *mut c_void = null_mut();
    let set_rc = SetEntriesInAclW(
        1,
        (&mut ea as *mut ExplicitAccessW).cast(),
        old_dacl,
        &mut new_dacl,
    );
    let _dacl_guard = LocalMemGuard(new_dacl);
    if set_rc != ERROR_SUCCESS {
        return false;
    }
    SetSecurityInfo(
        key.0,
        SE_REGISTRY_KEY,
        DACL_SECURITY_INFORMATION,
        null_mut(),
        null_mut(),
        new_dacl,
        null_mut(),
    ) == ERROR_SUCCESS
}

unsafe fn ensure_key_access_with_repair(parent: HANDLE, child: &str, desired: u32) -> Result<(), u32> {
    let mut raw = null_mut();
    let rc = RegOpenKeyExW(parent, to_wide_z(child).as_ptr(), 0, READ_CONTROL, &mut raw);
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let key = RegHandle(raw);
    let sd = read_key_sd(key.0)?.ok_or(ERROR_ACCESS_DENIED)?;
    drop(key);
    if sd_allows_access(&sd, desired).is_ok() {
        return Ok(());
    }
    if !try_repair_key_acl(parent, child, &sd) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mut recheck = null_mut();
    let rc = RegOpenKeyExW(
        parent,
        to_wide_z(child).as_ptr(),
        0,
        READ_CONTROL,
        &mut recheck,
    );
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let recheck_key = RegHandle(recheck);
    let updated_sd = read_key_sd(recheck_key.0)?.ok_or(ERROR_ACCESS_DENIED)?;
    sd_allows_access(&updated_sd, desired)
}

// ---------------------------------------------------------------------------
// MsiDeleteUserDataA/W preflight & commit phases (retail 0x180099210..0x180099860)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum PackageKind {
    Msp, // Phase 2: Patches
    Msi, // Phase 3: Products\*\InstallProperties
    Mst, // Phase 4: Products\*\Transforms
}

impl PackageKind {
    fn ext(self) -> &'static str {
        match self {
            Self::Msp => ".msp",
            Self::Msi => ".msi",
            Self::Mst => ".mst",
        }
    }

    fn matches_leaf(self, leaf: &str) -> bool {
        let ext = self.ext();
        leaf.len() > ext.len()
            && leaf
                .get(leaf.len() - ext.len()..)
                .is_some_and(|tail| tail.eq_ignore_ascii_case(ext))
    }
}

struct PendingFileDelete {
    _file: File,
    _lease: std::sync::Arc<crate::kernel32::file::FileShareLease>,
    parent_dir: File,
    leaf: CString,
    dev: u64,
    ino: u64,
}

struct PendingKeyDelete {
    parent_subpath: String,
    child: String,
    needs_repair: bool,
}

fn canonical_user_sid<T>(raw: *const T) -> Result<String, u32> {
    let text = input::text(raw)?;
    let utf16_len = text.encode_utf16().count();
    if utf16_len == 0
        || utf16_len > MAX_SID_CHARS
        || !text
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case("S-1-"))
        || text.contains(['\\', '/', '\0'])
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut sid = null_mut();
    let mut wide = null_mut();
    unsafe {
        if ConvertStringSidToSidW(to_wide_z(&text).as_ptr(), &mut sid) == FALSE {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let result = if ConvertSidToStringSidW(sid.cast(), &mut wide) == FALSE {
            Err(ERROR_INVALID_PARAMETER)
        } else {
            let canonical = read_wide_z(wide, MAX_SID_CHARS + 1);
            LocalFree(wide.cast());
            if canonical.eq_ignore_ascii_case(LOCAL_SYSTEM_SID)
                || canonical.contains(['\\', '/', '\0'])
            {
                Err(ERROR_INVALID_PARAMETER)
            } else {
                Ok(canonical)
            }
        };
        LocalFree(sid);
        result
    }
}

fn decode_wide_buf(buf: &[u16]) -> String {
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn collect_special_folder_pairs() -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for (x86_csidl, x64_csidl) in SPECIAL_FOLDER_CSIDLS {
        let mut buf86 = [0u16; MAX_OFFLINE_PATH_CHARS];
        let mut buf64 = [0u16; MAX_OFFLINE_PATH_CHARS];
        let hr86 =
            unsafe { SHGetFolderPathW(null_mut(), x86_csidl, null_mut(), 1, buf86.as_mut_ptr()) };
        let hr64 =
            unsafe { SHGetFolderPathW(null_mut(), x64_csidl, null_mut(), 1, buf64.as_mut_ptr()) };
        if hr86 == 0 && hr64 == 0 {
            let p86 = decode_wide_buf(&buf86);
            let p64 = decode_wide_buf(&buf64);
            if !p86.is_empty() && !p64.is_empty() && !p86.eq_ignore_ascii_case(&p64) {
                pairs.push((p86, p64));
            }
        }
    }
    pairs
}

fn is_valid_shared_dll_path(path: &str) -> bool {
    if path.is_empty() || path.contains(['%', '\0']) || path.ends_with(['\\', '/']) {
        return false;
    }
    if let Some(unc) = path.strip_prefix(r"\\") {
        let mut parts = unc.split('\\');
        let Some(server) = parts.next() else {
            return false;
        };
        let Some(share) = parts.next() else {
            return false;
        };
        if !interchange::valid_leaf(server) || !interchange::valid_leaf(share) {
            return false;
        }
        let rest: Vec<&str> = parts.collect();
        return !rest.is_empty() && rest.into_iter().all(interchange::valid_leaf);
    }
    parse_guest_file_syntax(path).is_some()
}

/// Retail `0x1800879f8`: detect and unmark an MSI SharedDLL component keypath.
/// MSI marks SharedDLL components in `UserData\<SID>\Components\<guid>` with
/// `'?'` at index 1 (`C?\path` -> `C:\path`, `\?\server\share` -> `\\server\share`)
/// or at index 3 (`C:\?path` -> `C:\path`).
/// Returns `Ok(None)` for unmarked non-shared keypaths, `Ok(Some(path))` for
/// valid marked SharedDLL file paths, and `Err(ERROR_ACCESS_DENIED)` for
/// malformed `?`-marked paths (e.g. traversal or `%` expansion).
fn unmark_shared_dll_keypath(raw: &str) -> Result<Option<String>, u32> {
    let mut units: Vec<u16> = raw.encode_utf16().collect();
    if units.len() < 3 {
        return Ok(None);
    }
    let unmarked = if units[1] == b'?' as u16 {
        if units[0] == b'\\' as u16 {
            units[1] = b'\\' as u16;
            String::from_utf16(&units).map_err(|_| ERROR_ACCESS_DENIED)?
        } else if units[0] < 128
            && (units[0] as u8).is_ascii_alphabetic()
            && units[2] == b'\\' as u16
        {
            units[1] = b':' as u16;
            String::from_utf16(&units).map_err(|_| ERROR_ACCESS_DENIED)?
        } else {
            return Ok(None);
        }
    } else if units.len() >= 5
        && units[0] < 128
        && (units[0] as u8).is_ascii_alphabetic()
        && units[1] == b':' as u16
        && units[2] == b'\\' as u16
        && units[3] == b'?' as u16
    {
        units.remove(3);
        String::from_utf16(&units).map_err(|_| ERROR_ACCESS_DENIED)?
    } else {
        return Ok(None);
    };

    if !is_valid_shared_dll_path(&unmarked) {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(Some(unmarked))
}

fn enum_subkey_names(hkey: HANDLE) -> Result<Vec<String>, u32> {
    let mut out = Vec::new();
    let mut buf = [0u16; 260];
    for idx in 0..MAX_ENUM_ITEMS as u32 {
        let mut len = buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                hkey,
                idx,
                buf.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        match rc {
            ERROR_SUCCESS => {
                let name = buf.get(..len as usize).ok_or(ERROR_INVALID_DATA)?;
                out.push(String::from_utf16(name).map_err(|_| ERROR_INVALID_DATA)?);
            }
            ERROR_NO_MORE_ITEMS => return Ok(out),
            other => return Err(other),
        }
    }
    Err(ERROR_MORE_DATA)
}

fn enum_string_values(hkey: HANDLE) -> Result<Vec<(String, String)>, u32> {
    let mut out = Vec::new();
    let mut budget = 16 * 1024 * 1024usize;
    let mut name_buf = [0u16; 260];
    let mut data_buf = vec![0u8; 2048];
    for idx in 0..MAX_ENUM_ITEMS as u32 {
        let mut name_len = name_buf.len() as u32;
        let mut ty = 0u32;
        let mut data_len = data_buf.len() as u32;
        let mut rc = unsafe {
            RegEnumValueW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                &mut ty,
                data_buf.as_mut_ptr(),
                &mut data_len,
            )
        };
        if rc == ERROR_MORE_DATA && (data_len as usize) <= 65_536 {
            data_buf.resize(data_len as usize, 0);
            name_len = name_buf.len() as u32;
            rc = unsafe {
                RegEnumValueW(
                    hkey,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    null_mut(),
                    &mut ty,
                    data_buf.as_mut_ptr(),
                    &mut data_len,
                )
            };
        }
        match rc {
            ERROR_SUCCESS => {
                if !matches!(ty, 1 | 2) {
                    continue;
                }
                if data_len % 2 != 0 || data_len as usize > data_buf.len() {
                    return Err(ERROR_INVALID_DATA);
                }
                let name = name_buf.get(..name_len as usize).ok_or(ERROR_INVALID_DATA)?;
                budget = budget.checked_sub(name.len() * 2 + data_len as usize)
                    .ok_or(ERROR_OUTOFMEMORY)?;
                let vname = String::from_utf16(name).map_err(|_| ERROR_INVALID_DATA)?;
                let units: Vec<u16> = data_buf[..data_len as usize]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
                let val = String::from_utf16(&units[..end]).map_err(|_| ERROR_INVALID_DATA)?;
                out.push((vname, val));
            }
            ERROR_NO_MORE_ITEMS => return Ok(out),
            other => return Err(other),
        }
    }
    Err(ERROR_MORE_DATA)
}

fn record_first_error(slot: &mut u32, rc: u32) {
    if *slot == ERROR_SUCCESS && rc != ERROR_SUCCESS {
        *slot = rc;
    }
}

fn strip_prefix_ascii_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() < prefix.len() {
        return None;
    }
    let head = text.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = &text[prefix.len()..];
    if rest.is_empty() || rest.starts_with(['\\', '/']) {
        Some(rest)
    } else {
        None
    }
}

fn query_shared_dll_dword(shared_key: HANDLE, dll_path: &str) -> Result<Option<u32>, u32> {
    let wname = to_wide_z(dll_path);
    let mut ty = 0u32;
    let mut count = 0u32;
    let mut cb = 4u32;
    let rc = unsafe {
        RegQueryValueExW(
            shared_key,
            wname.as_ptr(),
            null_mut(),
            &mut ty,
            (&mut count as *mut u32).cast::<u8>(),
            &mut cb,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    if ty != 4 || cb != 4 {
        return Ok(None);
    }
    Ok(Some(count))
}

/// Zero-mutation preflight of the entire `UserData\<SID>` registry tree.
/// Verifies every key can be enumerated, read, and deleted (directly or via
/// verified retail ACL repair) and records post-order deletion entries.
fn preflight_reg_tree(
    parent: HANDLE,
    parent_subpath: &str,
    child: &str,
    depth: usize,
    visited: &mut usize,
    out: &mut Vec<PendingKeyDelete>,
) -> Result<(), u32> {
    if depth >= MAX_TREE_DEPTH || *visited >= MAX_TREE_KEYS {
        return Err(ERROR_OUTOFMEMORY);
    }
    *visited += 1;

    let mut probe_raw = null_mut();
    let open_rc =
        unsafe { RegOpenKeyExW(parent, to_wide_z(child).as_ptr(), 0, KEY_READ, &mut probe_raw) };
    if open_rc == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if open_rc != ERROR_SUCCESS {
        return Err(open_rc);
    }
    let child_key = RegHandle(probe_raw);

    let needs_repair = match read_key_sd(child_key.0)? {
        Some(sd) => preflight_key_access(&sd, KEY_READ | KEY_ENUMERATE_SUB_KEYS | DELETE_ACCESS)?,
        None => false,
    };

    let subkeys = enum_subkey_names(child_key.0)?;
    let child_subpath = format!(r"{parent_subpath}\{child}");
    for sub in subkeys {
        preflight_reg_tree(child_key.0, &child_subpath, &sub, depth + 1, visited, out)?;
    }
    out.push(PendingKeyDelete {
        parent_subpath: parent_subpath.to_owned(),
        child: child.to_owned(),
        needs_repair,
    });
    Ok(())
}

/// Zero-mutation preflight for Phase 1 (`SharedDLLs` refcount decrements).
fn preflight_shared_dll_decrements(
    user_root: &str,
    special_folders: &[(String, String)],
) -> Result<Vec<(String, u32)>, u32> {
    let comps_path = format!(r"{user_root}\Components");
    let mut comps_raw = null_mut();
    let rc = unsafe { RegOpenKeyExW(HKLM, to_wide_z(&comps_path).as_ptr(), 0, KEY_READ, &mut comps_raw) };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(Vec::new());
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let comps_key = RegHandle(comps_raw);
    let subkeys = enum_subkey_names(comps_key.0)?;
    if subkeys.is_empty() {
        return Ok(Vec::new());
    }

    let mut requested_paths = Vec::new();
    for comp in subkeys {
        let mut comp_raw = null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                comps_key.0,
                to_wide_z(&comp).as_ptr(),
                0,
                KEY_READ,
                &mut comp_raw,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let comp_key = RegHandle(comp_raw);
        for (_client, raw_path) in enum_string_values(comp_key.0)? {
            if let Some(dll_path) = unmark_shared_dll_keypath(&raw_path)? {
                requested_paths.push(dll_path);
            }
        }
    }

    if requested_paths.is_empty() {
        return Ok(Vec::new());
    }

    let mut shared_raw = null_mut();
    let shared_rc = unsafe {
        RegOpenKeyExW(
            HKLM,
            to_wide_z(SHARED_DLLS_KEY).as_ptr(),
            0,
            READ_CONTROL | KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut shared_raw,
        )
    };
    if shared_rc == ERROR_FILE_NOT_FOUND {
        return Ok(Vec::new());
    }
    if shared_rc != ERROR_SUCCESS {
        return Err(shared_rc);
    }
    let shared_key = RegHandle(shared_raw);
    check_open_key_acl(shared_key.0, KEY_QUERY_VALUE | KEY_SET_VALUE)?;

    let mut decrements: HashMap<String, u32> = HashMap::new();
    for dll_path in requested_paths {
        let mut matched: Option<String> = None;
        if query_shared_dll_dword(shared_key.0, &dll_path)?.is_some() {
            matched = Some(dll_path.clone());
        } else {
            for (p86, p64) in special_folders {
                let alt = if let Some(tail) = strip_prefix_ascii_ci(&dll_path, p86) {
                    Some(format!("{p64}{tail}"))
                } else if let Some(tail) = strip_prefix_ascii_ci(&dll_path, p64) {
                    Some(format!("{p86}{tail}"))
                } else {
                    None
                };
                if let Some(alt_path) = alt {
                    if query_shared_dll_dword(shared_key.0, &alt_path)?.is_some() {
                        matched = Some(alt_path);
                        break;
                    }
                }
            }
        }
        if let Some(key_name) = matched {
            *decrements.entry(key_name).or_insert(0) += 1;
        }
    }
    Ok(decrements.into_iter().collect())
}

/// Resolve an existing regular file under a bounded guest mount to `(dev, ino)`
/// for read-only cross-SID package sharing detection. A missing file cannot
/// alias the target; an inaccessible path may, so propagate lookup failures.
fn resolve_existing_file_inode_ro(raw_path: &str) -> Result<Option<(u64, u64)>, u32> {
    let (normalized, leaf) = parse_guest_file_syntax(raw_path).ok_or(ERROR_INVALID_DATA)?;
    let (mount, mut suffix) = find_bounded_mount(&normalized)?;
    let leaf_comp = suffix.pop().ok_or(ERROR_INVALID_DATA)?;
    if !leaf_comp.eq_ignore_ascii_case(leaf) {
        return Err(ERROR_INVALID_DATA);
    }
    let Some((parent_dir, parent_host)) = walk_confined_dir(&mount, &suffix)? else {
        return Ok(None);
    };
    Ok(lookup_confined_regular_leaf(&parent_dir, &parent_host, leaf)?
        .map(|(_, _, st)| (st.st_dev as u64, st.st_ino as u64)))
}

/// Collect `(dev, ino)` of all cached `.msi`/`.msp`/`.mst` files still
/// referenced by any OTHER SID (including `S-1-5-18`) under `UserData`, so
/// genuinely shared cached packages are preserved during user teardown.
fn collect_shared_package_inodes(user_data_key: HANDLE, target_sid: &str) -> Result<HashSet<(u64, u64)>, u32> {
    let mut shared = HashSet::new();
    let mut remaining = MAX_TREE_KEYS;
    for other_sid in enum_subkey_names(user_data_key)? {
        if other_sid.eq_ignore_ascii_case(target_sid) {
            continue;
        }
        let other_root = format!(r"{INSTALLER_KEY}\UserData\{other_sid}");
        // An incomplete sibling scan is not evidence of exclusive ownership.
        for paths in [
            collect_branch_package_paths(&other_root, "Patches", None)?,
            collect_branch_package_paths(&other_root, "Products", Some("InstallProperties"))?,
            collect_transform_paths(&other_root)?,
        ] {
            remaining = remaining.checked_sub(paths.len()).ok_or(ERROR_OUTOFMEMORY)?;
            for p in paths {
                if let Some(id) = resolve_existing_file_inode_ro(&p)? {
                    shared.insert(id);
                }
            }
        }
    }
    Ok(shared)
}

fn collect_branch_package_paths(
    user_root: &str,
    branch: &str,
    child_subkey: Option<&str>,
) -> Result<Vec<String>, u32> {
    let branch_path = format!(r"{user_root}\{branch}");
    let mut branch_raw = null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            HKLM,
            to_wide_z(&branch_path).as_ptr(),
            0,
            KEY_READ,
            &mut branch_raw,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(Vec::new());
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let branch_key = RegHandle(branch_raw);
    let items = enum_subkey_names(branch_key.0)?;
    let mut paths = Vec::new();
    for item in items {
        let target = match child_subkey {
            Some(sub) => format!(r"{item}\{sub}"),
            None => item,
        };
        let mut item_raw = null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                branch_key.0,
                to_wide_z(&target).as_ptr(),
                0,
                KEY_READ,
                &mut item_raw,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let item_key = RegHandle(item_raw);
        for val_name in ["LocalPackage", "ManagedLocalPackage"] {
            if let Some(p) = read_reg_string(item_key.0, val_name)? {
                if !p.is_empty() {
                    paths.push(p);
                }
            }
        }
    }
    Ok(paths)
}

fn collect_transform_paths(user_root: &str) -> Result<Vec<String>, u32> {
    let products_path = format!(r"{user_root}\Products");
    let mut products_raw = null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            HKLM,
            to_wide_z(&products_path).as_ptr(),
            0,
            KEY_READ,
            &mut products_raw,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(Vec::new());
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let products_key = RegHandle(products_raw);
    let products = enum_subkey_names(products_key.0)?;
    let mut paths = Vec::new();
    for prod in products {
        let target = format!(r"{prod}\Transforms");
        let mut tx_raw = null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                products_key.0,
                to_wide_z(&target).as_ptr(),
                0,
                KEY_READ,
                &mut tx_raw,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let tx_key = RegHandle(tx_raw);
        for (_name, p) in enum_string_values(tx_key.0)? {
            if !p.is_empty() {
                paths.push(p);
            }
        }
    }
    Ok(paths)
}

/// Zero-mutation preflight of a single cached package file candidate.
/// Enforces: phase-matching extension (`.msp`/`.msi`/`.mst`), no `..`/`%`,
/// bounded guest mount, zero symlink traversal, regular unshared file (`nlink == 1`),
/// protected host/keystore/fd exclusion, VFS agreement, and cross-SID sharing.
fn preflight_cached_file(
    raw_path: &str,
    expected: PackageKind,
    shared_inodes: &HashSet<(u64, u64)>,
) -> Result<Option<PendingFileDelete>, u32> {
    if raw_path.is_empty() {
        return Ok(None);
    }
    let (normalized, leaf) = parse_guest_file_syntax(raw_path).ok_or(ERROR_ACCESS_DENIED)?;
    if !expected.matches_leaf(leaf) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let (mount, mut suffix) = find_bounded_mount(&normalized)?;
    let leaf_comp = suffix.pop().ok_or(ERROR_ACCESS_DENIED)?;
    if !leaf_comp.eq_ignore_ascii_case(leaf) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let Some((parent_dir, parent_host)) = walk_confined_dir(&mount, &suffix)? else {
        return Ok(None);
    };
    let Some((c_leaf, leaf_host, st)) =
        lookup_confined_regular_leaf(&parent_dir, &parent_host, leaf)?
    else {
        return Ok(None);
    };
    if crate::path::is_protected_host_remove_or_rename(&leaf_host)
        || crate::path::is_host_private_keystore_path(&leaf_host)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    // Pin and inspect via O_NOFOLLOW fd to check protected-fd & hardlink count.
    let fd = unsafe {
        libc::openat(
            parent_dir.as_raw_fd(),
            c_leaf.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata().map_err(|_| ERROR_ACCESS_DENIED)?;
    let dev = meta.dev();
    let ino = meta.ino();
    if !meta.is_file()
        || dev != st.st_dev as u64
        || ino != st.st_ino as u64
        || crate::path::is_protected_fd(file.as_raw_fd())
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    // Verify VFS agrees with the confined host file before touching anything.
    let vfs_agrees = crate::path::to_host(&normalized)
        .and_then(|p| p.canonicalize().ok())
        .is_some_and(|p| p == leaf_host);
    if !vfs_agrees {
        return Err(ERROR_ACCESS_DENIED);
    }
    // Preserve genuinely shared packages referenced by another SID (e.g. S-1-5-18).
    if shared_inodes.contains(&(dev, ino)) {
        return Ok(None);
    }
    // Refuse hardlinked files (nlink > 1) that may alias unrelated or protected files.
    if meta.nlink() != 1 {
        return Err(ERROR_ACCESS_DENIED);
    }
    // Keep the inode and delete access pinned across the whole preflight.
    // Otherwise a conflicting open can be missed before unlinkat.
    let lease = crate::kernel32::file::reserve_file_share(file.as_fd(), DELETE_ACCESS, 7)?;
    Ok(Some(PendingFileDelete {
        _file: file,
        _lease: lease,
        parent_dir,
        leaf: c_leaf,
        dev,
        ino,
    }))
}

fn commit_shared_dll_decrements(decrements: &[(String, u32)]) -> u32 {
    if decrements.is_empty() {
        return ERROR_SUCCESS;
    }
    let mut shared_raw = null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            HKLM,
            to_wide_z(SHARED_DLLS_KEY).as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut shared_raw,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return ERROR_SUCCESS;
    }
    if rc != ERROR_SUCCESS {
        return rc;
    }
    let shared_key = RegHandle(shared_raw);
    let mut first_err = ERROR_SUCCESS;
    for (dll_path, delta) in decrements {
        let current = match query_shared_dll_dword(shared_key.0, dll_path) {
            Ok(Some(c)) => c,
            Ok(None) => continue,
            Err(e) => {
                record_first_error(&mut first_err, e);
                continue;
            }
        };
        if current == 0 {
            continue;
        }
        let next = current.saturating_sub(*delta);
        let wname = to_wide_z(dll_path);
        let rc = unsafe {
            RegSetValueExW(
                shared_key.0,
                wname.as_ptr(),
                0,
                4,
                (&next as *const u32).cast::<u8>(),
                4,
            )
        };
        record_first_error(&mut first_err, rc);
    }
    first_err
}

fn commit_pending_file_delete(pending: &PendingFileDelete) -> u32 {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    let rc = unsafe {
        libc::fstatat(
            pending.parent_dir.as_raw_fd(),
            pending.leaf.as_ptr(),
            st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return if errno == libc::ENOENT {
            ERROR_SUCCESS
        } else {
            ERROR_ACCESS_DENIED
        };
    }
    let st = unsafe { st.assume_init() };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG
        || st.st_dev as u64 != pending.dev
        || st.st_ino as u64 != pending.ino
        || st.st_nlink != 1
    {
        return ERROR_ACCESS_DENIED;
    }
    if unsafe { libc::unlinkat(pending.parent_dir.as_raw_fd(), pending.leaf.as_ptr(), 0) } == 0 {
        ERROR_SUCCESS
    } else {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno == libc::ENOENT {
            ERROR_SUCCESS
        } else {
            ERROR_ACCESS_DENIED
        }
    }
}

fn commit_delete_reg_tree(keys: &[PendingKeyDelete]) -> u32 {
    for entry in keys {
        let mut parent_raw = null_mut();
        let open_rc = unsafe {
            RegOpenKeyExW(
                HKLM,
                to_wide_z(&entry.parent_subpath).as_ptr(),
                0,
                KEY_READ,
                &mut parent_raw,
            )
        };
        if open_rc == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if open_rc != ERROR_SUCCESS {
            return open_rc;
        }
        let parent_key = RegHandle(parent_raw);
        let access_res = if entry.needs_repair {
            unsafe { ensure_key_access_with_repair(parent_key.0, &entry.child, DELETE_ACCESS) }
        } else {
            let mut probe = null_mut();
            let rc = unsafe {
                RegOpenKeyExW(
                    parent_key.0,
                    to_wide_z(&entry.child).as_ptr(),
                    0,
                    READ_CONTROL,
                    &mut probe,
                )
            };
            if rc != ERROR_SUCCESS {
                Err(rc)
            } else {
                let k = RegHandle(probe);
                check_open_key_acl(k.0, DELETE_ACCESS)
            }
        };
        if let Err(err) = access_res {
            if err == ERROR_FILE_NOT_FOUND {
                continue;
            }
            return err;
        }
        let del_rc = unsafe { RegDeleteKeyW(parent_key.0, to_wide_z(&entry.child).as_ptr()) };
        if del_rc != ERROR_SUCCESS && del_rc != ERROR_FILE_NOT_FOUND {
            return del_rc;
        }
    }
    ERROR_SUCCESS
}

fn delete_user_data_impl<T>(sz_sid: *const T, sz_product: *const T, pv_reserved: *mut c_void) -> u32 {
    let saved_last_error = crate::teb::last_error();
    let rc = (|| {
        // Retail 0x1800993b5: pvReserved must be NULL.
        if !pv_reserved.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        // Retail 0x1800993be..0x1800993c5: non-NULL szProduct is an early
        // success return without mutating UserData (after validating readable
        // guest string pointers so unaligned/inaccessible pointers fail cleanly).
        if !sz_product.is_null() {
            if input::text(sz_product).is_err() {
                return ERROR_INVALID_PARAMETER;
            }
            if !sz_sid.is_null() && input::text(sz_sid).is_err() {
                return ERROR_INVALID_PARAMETER;
            }
            return ERROR_SUCCESS;
        }

        let sid = match canonical_user_sid(sz_sid) {
            Ok(s) => s,
            Err(e) => return e,
        };

        // Acquire operation guard first: rejects offline mode (read-only),
        // blocks concurrent context toggles, and serializes against active
        // installations, open transactions, and overlapping teardowns.
        let _teardown_guard = match TeardownGuard::enter() {
            Ok(g) => g,
            Err(e) => return e,
        };

        // Require real guest elevation for destructive HKLM/file teardown.
        if !caller_is_elevated() {
            return ERROR_ACCESS_DENIED;
        }

        // -------------------------------------------------------------------
        // STAGE 1: FULL PREFLIGHT (STRICTLY ZERO MUTATIONS)
        // -------------------------------------------------------------------
        let user_data_parent_path = format!(r"{INSTALLER_KEY}\UserData");
        let mut parent_raw = null_mut();
        let parent_rc = unsafe {
            RegOpenKeyExW(
                HKLM,
                to_wide_z(&user_data_parent_path).as_ptr(),
                0,
                KEY_READ,
                &mut parent_raw,
            )
        };
        let parent_key = match parent_rc {
            ERROR_FILE_NOT_FOUND => return ERROR_SUCCESS,
            ERROR_SUCCESS => RegHandle(parent_raw),
            other => return other,
        };
        if let Err(err) = check_open_key_acl(parent_key.0, KEY_READ) {
            return err;
        }

        // Preflight entire UserData\<SID> subtree & guest ACLs before any mutation.
        let mut keys_to_delete = Vec::new();
        let mut visited = 0usize;
        if let Err(err) = preflight_reg_tree(
            parent_key.0,
            &user_data_parent_path,
            &sid,
            0,
            &mut visited,
            &mut keys_to_delete,
        ) {
            return err;
        }
        if keys_to_delete.is_empty() {
            return ERROR_SUCCESS;
        }

        let user_root = format!(r"{user_data_parent_path}\{sid}");
        let special_folders = collect_special_folder_pairs();

        // Preflight Phase 1: SharedDLLs key ACL & valid shared keypaths.
        let shared_decrements = match preflight_shared_dll_decrements(&user_root, &special_folders)
        {
            Ok(plan) => plan,
            Err(err) => return err,
        };

        // Scan sibling SIDs (including S-1-5-18) for genuinely shared packages.
        let shared_inodes = match collect_shared_package_inodes(parent_key.0, &sid) {
            Ok(inodes) => inodes,
            Err(err) => return err,
        };
        drop(parent_key);

        // Preflight Phases 2, 3, 4: phase-matched cached package files (.msp/.msi/.mst).
        let phase_lists = [
            (
                PackageKind::Msp,
                collect_branch_package_paths(&user_root, "Patches", None),
            ),
            (
                PackageKind::Msi,
                collect_branch_package_paths(&user_root, "Products", Some("InstallProperties")),
            ),
            (PackageKind::Mst, collect_transform_paths(&user_root)),
        ];

        let mut files_to_delete = Vec::new();
        let mut seen_inodes: HashSet<(u64, u64)> = HashSet::new();
        for (kind, paths_res) in phase_lists {
            let paths = match paths_res {
                Ok(p) => p,
                Err(err) => return err,
            };
            for path in paths {
                match preflight_cached_file(&path, kind, &shared_inodes) {
                    Ok(Some(pending)) => {
                        if seen_inodes.insert((pending.dev, pending.ino)) {
                            files_to_delete.push(pending);
                        }
                    }
                    Ok(None) => {}
                    Err(err) => return err,
                }
            }
        }

        // -------------------------------------------------------------------
        // STAGE 2: COMMIT (ONLY AFTER ALL PREFLIGHT CHECKS PASSED)
        // -------------------------------------------------------------------
        let mut first_err = ERROR_SUCCESS;
        record_first_error(&mut first_err, commit_shared_dll_decrements(&shared_decrements));
        for pending in &files_to_delete {
            record_first_error(&mut first_err, commit_pending_file_delete(pending));
        }
        let tree_rc = commit_delete_reg_tree(&keys_to_delete);
        record_first_error(&mut first_err, tree_rc);

        if tree_rc == ERROR_SUCCESS {
            let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            state.registration.purge_user_sid(&sid);
            super::cache238::note_msi_config_change();
        }

        first_err
    })();
    crate::teb::set_last_error(saved_last_error);
    rc
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/msi.rs `// @exports`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiDeleteUserDataA(
    sz_sid: LPCSTR,
    sz_product: LPCSTR,
    pv_reserved: *mut c_void,
) -> u32 {
    delete_user_data_impl(sz_sid, sz_product, pv_reserved)
}

pub unsafe extern "win64" fn MsiDeleteUserDataW(
    sz_sid: LPCWSTR,
    sz_product: LPCWSTR,
    pv_reserved: *mut c_void,
) -> u32 {
    delete_user_data_impl(sz_sid, sz_product, pv_reserved)
}

pub unsafe extern "win64" fn MsiSetOfflineContextW(
    dw_context: u32,
    sz_path: LPCWSTR,
) -> u32 {
    let saved_last_error = crate::teb::last_error();
    let rc = set_offline_context_inner(dw_context, sz_path);
    crate::teb::set_last_error(saved_last_error);
    rc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        test_admin_token, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegSetKeySecurity,
    };
    use feature::insert_test_rows as table;
    use registration::tests::Fixture;
    use FieldVal::Null;

    static SERIAL_TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(Default::default);

    struct OfflineResetGuard;
    impl Drop for OfflineResetGuard {
        fn drop(&mut self) {
            unsafe {
                MsiSetOfflineContextW(OFFLINE_CONTEXT_RESET, null());
            }
        }
    }

    fn create_key_sz(root: HANDLE, path: &str, name: &str, val: &str) {
        let mut h = null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                root,
                to_wide_z(path).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h,
                null_mut(),
            )
        };
        assert_eq!(rc, ERROR_SUCCESS, "create {path}");
        let key = RegHandle(h);
        if !name.is_empty() {
            let wv = to_wide_z(val);
            let bytes = unsafe {
                std::slice::from_raw_parts(wv.as_ptr().cast::<u8>(), wv.len() * 2)
            };
            let rc = unsafe {
                RegSetValueExW(
                    key.0,
                    to_wide_z(name).as_ptr(),
                    0,
                    1,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                )
            };
            assert_eq!(rc, ERROR_SUCCESS, "set {path}\\{name}");
        }
    }

    fn create_key_dword(root: HANDLE, path: &str, name: &str, val: u32) {
        let mut h = null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                root,
                to_wide_z(path).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h,
                null_mut(),
            )
        };
        assert_eq!(rc, ERROR_SUCCESS);
        let key = RegHandle(h);
        let bytes = val.to_le_bytes();
        let rc = unsafe {
            RegSetValueExW(key.0, to_wide_z(name).as_ptr(), 0, 4, bytes.as_ptr(), 4)
        };
        assert_eq!(rc, ERROR_SUCCESS);
    }

    fn read_dword(root: HANDLE, path: &str, name: &str) -> Option<u32> {
        let mut h = null_mut();
        if unsafe { RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, KEY_READ, &mut h) }
            != ERROR_SUCCESS
        {
            return None;
        }
        let key = RegHandle(h);
        let mut ty = 0u32;
        let mut val = 0u32;
        let mut cb = 4u32;
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                to_wide_z(name).as_ptr(),
                null_mut(),
                &mut ty,
                (&mut val as *mut u32).cast::<u8>(),
                &mut cb,
            )
        };
        (rc == ERROR_SUCCESS && ty == 4 && cb == 4).then_some(val)
    }

    fn key_exists(root: HANDLE, path: &str) -> bool {
        let mut h = null_mut();
        let rc = unsafe { RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, KEY_READ, &mut h) };
        if rc == ERROR_SUCCESS {
            unsafe {
                RegCloseKey(h);
            }
            true
        } else {
            false
        }
    }

    fn cleanup_shared_dll_value(name: &str) {
        let mut h = null_mut();
        unsafe {
            if RegOpenKeyExW(
                HKLM,
                to_wide_z(SHARED_DLLS_KEY).as_ptr(),
                0,
                KEY_ALL_ACCESS,
                &mut h,
            ) == ERROR_SUCCESS
            {
                let k = RegHandle(h);
                RegDeleteValueW(k.0, to_wide_z(name).as_ptr());
            }
        }
    }

    fn build_dacl_with_aces(aces: &[(u8, u32, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for &(ace_type, mask, sid) in aces {
            let ace_size = (8 + sid.len()) as u16;
            body.push(ace_type);
            body.push(0); // AceFlags
            body.extend_from_slice(&ace_size.to_le_bytes());
            body.extend_from_slice(&mask.to_le_bytes());
            body.extend_from_slice(sid);
        }
        let total = (8 + body.len()) as u16;
        let mut acl = Vec::with_capacity(total as usize);
        acl.push(2); // ACL_REVISION
        acl.push(0);
        acl.extend_from_slice(&total.to_le_bytes());
        acl.extend_from_slice(&(aces.len() as u16).to_le_bytes());
        acl.extend_from_slice(&0u16.to_le_bytes());
        acl.extend_from_slice(&body);
        acl
    }

    fn apply_explicit_dacl(root: HANDLE, path: &str, dacl: &[u8]) {
        let mut h = null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                root,
                to_wide_z(path).as_ptr(),
                0,
                READ_CONTROL | WRITE_DAC,
                &mut h,
            )
        };
        assert_eq!(rc, ERROR_SUCCESS);
        let key = RegHandle(h);
        let mut sd = [0u8; 40];
        unsafe {
            assert_eq!(InitializeSecurityDescriptor(sd.as_mut_ptr(), 1), TRUE);
            assert_eq!(
                SetSecurityDescriptorDacl(sd.as_mut_ptr(), TRUE, dacl.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                RegSetKeySecurity(key.0, DACL_SECURITY_INFORMATION, sd.as_ptr()),
                ERROR_SUCCESS
            );
        }
    }

    fn build_test_msi(product_code: &str) -> Vec<u8> {
        let mut db = MsiDatabase::new(None, false);
        db.set_property("TARGETDIR", Some(r"Q:\"));
        db.set_property("ProductCode", Some(product_code));
        db.set_property("ProductName", Some("OfflineTestApp"));
        table(
            &mut db,
            "Directory",
            &["Directory", "Directory_Parent", "DefaultDir"],
            vec![vec![
                FieldVal::Str("TARGETDIR".to_owned()),
                Null,
                FieldVal::Str("SourceDir".to_owned()),
            ]],
        );
        compound::write::package(&db).expect("compound MSI package")
    }

    #[test]
    fn install137_exports_registered_and_invalidate_remains_withheld() {
        let _guard = SERIAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for (name, expected) in [
            ("MsiDeleteUserDataA", MsiDeleteUserDataA as *const ()),
            ("MsiDeleteUserDataW", MsiDeleteUserDataW as *const ()),
            ("MsiSetOfflineContextW", MsiSetOfflineContextW as *const ()),
        ] {
            let ptr = crate::lookup("msi.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }
    }

    #[test]
    fn delete_user_data_requires_real_guest_elevation_and_preserves_state_when_denied() {
        let _guard = SERIAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _offline = OfflineResetGuard;
        let mount = crate::path::tests::temp_mount(r"Q:\");

        let sid = "S-1-5-21-13700-2200-3300-1001";
        let packed_prod = "A1B2C3D4E5F60718293A4B5C6D7E8F90";
        let packed_patch = "09F8E7D6C5B4A39281706F5E4D3C2B1A";
        let packed_comp = "11223344556677889900AABBCCDDEEFF";

        let msi_file = mount.root.join("cached_137.msi");
        let msp_file = mount.root.join("cached_137.msp");
        let mst_file = mount.root.join("cached_137.mst");
        std::fs::write(&msi_file, b"msi-payload").unwrap();
        std::fs::write(&msp_file, b"msp-payload").unwrap();
        std::fs::write(&mst_file, b"mst-payload").unwrap();

        let shared_dll_win = r"Q:\Shared\install137_shared.dll";
        let shared_dll_marked = r"Q?\Shared\install137_shared.dll";
        let non_shared_win = r"Q:\App\install137_plain.dll";

        let user_root = format!(r"{INSTALLER_KEY}\UserData\{sid}");
        create_key_sz(
            HKLM,
            &format!(r"{user_root}\Components\{packed_comp}"),
            packed_prod,
            shared_dll_marked,
        );
        create_key_sz(
            HKLM,
            &format!(r"{user_root}\Components\{packed_comp}"),
            "00000000000000000000000000000000",
            non_shared_win,
        );
        create_key_sz(
            HKLM,
            &format!(r"{user_root}\Patches\{packed_patch}"),
            "LocalPackage",
            r"Q:\cached_137.msp",
        );
        create_key_sz(
            HKLM,
            &format!(r"{user_root}\Products\{packed_prod}\InstallProperties"),
            "LocalPackage",
            r"Q:\cached_137.msi",
        );
        create_key_sz(
            HKLM,
            &format!(r"{user_root}\Products\{packed_prod}\Transforms"),
            "t1.mst",
            r"Q:\cached_137.mst",
        );
        create_key_dword(HKLM, SHARED_DLLS_KEY, shared_dll_win, 2);

        unsafe {
            // Parameter validation fails before elevation check.
            assert_eq!(
                MsiDeleteUserDataW(null(), null(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDeleteUserDataW(
                    to_wide_z(sid).as_ptr(),
                    null(),
                    1usize as *mut c_void
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDeleteUserDataW(to_wide_z(LOCAL_SYSTEM_SID).as_ptr(), null(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDeleteUserDataA(b"S-1-5-21-1\\bad\0".as_ptr(), null(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDeleteUserDataA(1usize as LPCSTR, null(), null_mut()),
                ERROR_INVALID_PARAMETER
            );

            // Retail non-NULL szProduct returns ERROR_SUCCESS without modifying UserData.
            assert_eq!(
                MsiDeleteUserDataW(
                    to_wide_z(sid).as_ptr(),
                    to_wide_z("{11111111-2222-3333-4444-555555555555}").as_ptr(),
                    null_mut()
                ),
                ERROR_SUCCESS
            );
            assert!(key_exists(HKLM, &user_root));
            assert!(msi_file.exists());
            assert_eq!(read_dword(HKLM, SHARED_DLLS_KEY, shared_dll_win), Some(2));

            // Standard (non-elevated) guest must be denied and preserve files, counters, and keys.
            assert_eq!(
                MsiDeleteUserDataW(to_wide_z(sid).as_ptr(), null(), null_mut()),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                MsiDeleteUserDataA(format!("{sid}\0").as_ptr(), null(), null_mut()),
                ERROR_ACCESS_DENIED
            );
            assert!(key_exists(HKLM, &user_root));
            assert!(msi_file.exists());
            assert!(msp_file.exists());
            assert!(mst_file.exists());
            assert_eq!(read_dword(HKLM, SHARED_DLLS_KEY, shared_dll_win), Some(2));

            // Elevated guest token performs full teardown (with unaligned UTF-16 SID pointer).
            let _admin = test_admin_token();
            assert!(caller_is_elevated());
            assert!(preflight_cached_file(r"Q:\cached_137.msi", PackageKind::Msi, &HashSet::new()).unwrap().is_some());
            let sid_w = to_wide_z(sid);
            let mut unaligned = vec![0xAAu8; sid_w.len() * 2 + 2];
            for (i, &u) in sid_w.iter().enumerate() {
                unaligned[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let unaligned_sid = unaligned.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                MsiDeleteUserDataW(unaligned_sid, null(), null_mut()),
                ERROR_SUCCESS
            );

            assert!(!key_exists(HKLM, &user_root));
            assert!(!msi_file.exists());
            assert!(!msp_file.exists());
            assert!(!mst_file.exists());
            assert_eq!(read_dword(HKLM, SHARED_DLLS_KEY, shared_dll_win), Some(1));

            // Idempotent delete on absent SID succeeds when elevated.
            assert_eq!(
                MsiDeleteUserDataA(format!("{sid}\0").as_ptr(), null(), null_mut()),
                ERROR_SUCCESS
            );
        }
        cleanup_shared_dll_value(shared_dll_win);
    }

    #[test]
    fn delete_user_data_preflights_acl_tree_and_preserves_files_and_counters_on_failure() {
        let _guard = SERIAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _offline = OfflineResetGuard;
        let _admin = test_admin_token();
        let mount = crate::path::tests::temp_mount(r"Q:\");

        let user_sid = token_user_sid();
        let owner_rights_sid: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0]; // S-1-3-4
        let everyone_sid: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]; // S-1-1-0

        // Case 1: Key denies DELETE for user, but owner retains implicit WRITE_DAC ->
        // retail ACL repair succeeds and deletes the key.
        let sid_repair = "S-1-5-21-13700-2200-3300-2001";
        let root_repair = format!(r"{INSTALLER_KEY}\UserData\{sid_repair}");
        let leaf_repair = format!(r"{root_repair}\Products\11111111111111111111111111111111");
        create_key_sz(HKLM, &leaf_repair, "Marker", "repairable");
        let read_only_dacl = build_dacl_with_aces(&[(0, KEY_READ, &user_sid)]);
        apply_explicit_dacl(HKLM, &leaf_repair, &read_only_dacl);

        unsafe {
            assert_eq!(
                MsiDeleteUserDataW(to_wide_z(sid_repair).as_ptr(), null(), null_mut()),
                ERROR_SUCCESS
            );
        }
        assert!(!key_exists(HKLM, &root_repair));

        // Case 2: Locked leaf (OWNER_RIGHTS(READ_CONTROL)) with cached .msi/.msp/.mst
        // and SharedDLL counter -> preflight MUST fail BEFORE deleting any file or
        // decrementing SharedDLLs!
        let sid_locked = "S-1-5-21-13700-2200-3300-2002";
        let root_locked = format!(r"{INSTALLER_KEY}\UserData\{sid_locked}");
        let leaf_locked = format!(r"{root_locked}\Products\22222222222222222222222222222222");
        let locked_msi = mount.root.join("acl_keep.msi");
        let locked_msp = mount.root.join("acl_keep.msp");
        let locked_mst = mount.root.join("acl_keep.mst");
        std::fs::write(&locked_msi, b"keep-msi").unwrap();
        std::fs::write(&locked_msp, b"keep-msp").unwrap();
        std::fs::write(&locked_mst, b"keep-mst").unwrap();
        let shared_dll = r"Q:\Shared\acl_keep.dll";
        create_key_dword(HKLM, SHARED_DLLS_KEY, shared_dll, 3);
        create_key_sz(
            HKLM,
            &format!(r"{root_locked}\Components\11112222333344445555666677778888"),
            "22222222222222222222222222222222",
            r"Q?\Shared\acl_keep.dll",
        );
        create_key_sz(
            HKLM,
            &format!(r"{root_locked}\Patches\99998888777766665555444433332222"),
            "LocalPackage",
            r"Q:\acl_keep.msp",
        );
        create_key_sz(
            HKLM,
            &format!(r"{leaf_locked}\InstallProperties"),
            "LocalPackage",
            r"Q:\acl_keep.msi",
        );
        create_key_sz(
            HKLM,
            &format!(r"{leaf_locked}\Transforms"),
            "t1.mst",
            r"Q:\acl_keep.mst",
        );
        let locked_dacl = build_dacl_with_aces(&[
            (0, READ_CONTROL, &owner_rights_sid),
            (0, KEY_READ, &user_sid),
        ]);
        apply_explicit_dacl(HKLM, &leaf_locked, &locked_dacl);

        unsafe {
            assert_eq!(
                MsiDeleteUserDataW(to_wide_z(sid_locked).as_ptr(), null(), null_mut()),
                ERROR_ACCESS_DENIED
            );
        }
        assert!(key_exists(HKLM, &leaf_locked));
        assert!(locked_msi.exists(), "MSI must be preserved on ACL preflight failure");
        assert!(locked_msp.exists(), "MSP must be preserved on ACL preflight failure");
        assert!(locked_mst.exists(), "MST must be preserved on ACL preflight failure");
        assert_eq!(
            read_dword(HKLM, SHARED_DLLS_KEY, shared_dll),
            Some(3),
            "SharedDLL counter must be preserved on ACL preflight failure"
        );
        unsafe {
            RegDeleteTreeW(HKLM, to_wide_z(&root_locked).as_ptr());
        }

        // Case 3: Explicit DENY(Everyone, DELETE) remains effective after simulated
        // SET_ACCESS -> preflight fails with ERROR_ACCESS_DENIED and preserves all files/counters.
        let sid_deny = "S-1-5-21-13700-2200-3300-2003";
        let root_deny = format!(r"{INSTALLER_KEY}\UserData\{sid_deny}");
        let leaf_deny = format!(r"{root_deny}\Products\33333333333333333333333333333333");
        create_key_sz(
            HKLM,
            &format!(r"{root_deny}\Components\11112222333344445555666677778888"),
            "33333333333333333333333333333333",
            r"Q?\Shared\acl_keep.dll",
        );
        create_key_sz(
            HKLM,
            &format!(r"{leaf_deny}\InstallProperties"),
            "LocalPackage",
            r"Q:\acl_keep.msi",
        );
        let deny_dacl = build_dacl_with_aces(&[
            (1, DELETE_ACCESS, &everyone_sid),
            (0, KEY_ALL_ACCESS, &user_sid),
        ]);
        apply_explicit_dacl(HKLM, &leaf_deny, &deny_dacl);

        unsafe {
            assert_eq!(
                MsiDeleteUserDataW(to_wide_z(sid_deny).as_ptr(), null(), null_mut()),
                ERROR_ACCESS_DENIED
            );
        }
        assert!(key_exists(HKLM, &leaf_deny));
        assert!(locked_msi.exists());
        assert_eq!(read_dword(HKLM, SHARED_DLLS_KEY, shared_dll), Some(3));
        unsafe {
            RegDeleteTreeW(HKLM, to_wide_z(&root_deny).as_ptr());
        }
        cleanup_shared_dll_value(shared_dll);
    }

    #[test]
    fn delete_user_data_enforces_package_types_confinement_and_cross_sid_sharing() {
        let _guard = SERIAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _offline = OfflineResetGuard;
        let _admin = test_admin_token();
        let mount = crate::path::tests::temp_mount(r"Q:\");

        let shared_dll = r"Q:\Shared\confine_keep.dll";
        create_key_dword(HKLM, SHARED_DLLS_KEY, shared_dll, 4);

        let good_msi = mount.root.join("valid_pkg.msi");
        let victim_txt = mount.root.join("victim.txt");
        let wrong_phase_msi = mount.root.join("wrong_in_patches.msi");
        let symlink_target = mount.root.join("real_target.msi");
        let leaf_link = mount.root.join("leaf_link.msi");
        let sub_dir = mount.root.join("sub");
        let link_dir = mount.root.join("linkdir");
        let hardlink_orig = mount.root.join("hard_orig.msi");
        let hardlink_alias = mount.root.join("hard_alias.msi");
        let protected_msi = mount.root.join("protected_pkg.msi");

        std::fs::create_dir_all(&sub_dir).unwrap();
        std::fs::write(&good_msi, b"good").unwrap();
        std::fs::write(&victim_txt, b"do-not-delete").unwrap();
        std::fs::write(&wrong_phase_msi, b"wrong-phase").unwrap();
        std::fs::write(&symlink_target, b"real").unwrap();
        std::os::unix::fs::symlink(&symlink_target, &leaf_link).unwrap();
        std::os::unix::fs::symlink(&sub_dir, &link_dir).unwrap();
        std::fs::write(sub_dir.join("inside.msi"), b"inside").unwrap();
        std::fs::write(&hardlink_orig, b"hard").unwrap();
        std::fs::hard_link(&hardlink_orig, &hardlink_alias).unwrap();
        std::fs::write(&protected_msi, b"protected").unwrap();

        let _prot_guard = crate::path::tests::snapshot_protected_native_for_test();
        crate::path::protect_native_file(&protected_msi);

        let bad_cases: [(&str, &str, &str); 7] = [
            // Wrong extension (.txt in Products)
            ("Products\\AAAA1111AAAA1111AAAA1111AAAA1111\\InstallProperties", "LocalPackage", r"Q:\victim.txt"),
            // Wrong phase extension (.msi inside Patches, which requires .msp)
            ("Patches\\BBBB2222BBBB2222BBBB2222BBBB2222", "LocalPackage", r"Q:\wrong_in_patches.msi"),
            // Parent traversal (..)
            ("Products\\AAAA1111AAAA1111AAAA1111AAAA1111\\InstallProperties", "LocalPackage", r"Q:\sub\..\valid_pkg.msi"),
            // Percent expansion
            ("Products\\AAAA1111AAAA1111AAAA1111AAAA1111\\InstallProperties", "LocalPackage", r"Q:\%TEMP%\valid_pkg.msi"),
            // Leaf symlink
            ("Products\\AAAA1111AAAA1111AAAA1111AAAA1111\\InstallProperties", "LocalPackage", r"Q:\leaf_link.msi"),
            // Intermediate directory symlink
            ("Products\\AAAA1111AAAA1111AAAA1111AAAA1111\\InstallProperties", "LocalPackage", r"Q:\linkdir\inside.msi"),
            // Hardlink (nlink == 2)
            ("Products\\AAAA1111AAAA1111AAAA1111AAAA1111\\InstallProperties", "LocalPackage", r"Q:\hard_alias.msi"),
        ];

        for (idx, (subkey, val_name, bad_path)) in bad_cases.iter().enumerate() {
            let sid = format!("S-1-5-21-13700-2200-3300-30{:02}", idx);
            let root = format!(r"{INSTALLER_KEY}\UserData\{sid}");
            create_key_sz(
                HKLM,
                &format!(r"{root}\Components\11112222333344445555666677778888"),
                "AAAA1111AAAA1111AAAA1111AAAA1111",
                r"Q?\Shared\confine_keep.dll",
            );
            create_key_sz(
                HKLM,
                &format!(r"{root}\Products\00001111222233334444555566667777\InstallProperties"),
                "LocalPackage",
                r"Q:\valid_pkg.msi",
            );
            create_key_sz(HKLM, &format!(r"{root}\{subkey}"), val_name, bad_path);

            unsafe {
                assert_eq!(
                    MsiDeleteUserDataW(to_wide_z(&sid).as_ptr(), null(), null_mut()),
                    ERROR_ACCESS_DENIED,
                    "case {idx} ({bad_path}) must be denied"
                );
                assert!(key_exists(HKLM, &root), "case {idx} must preserve UserData");
                assert!(good_msi.exists(), "case {idx} must preserve sibling valid .msi");
                assert!(victim_txt.exists());
                assert!(wrong_phase_msi.exists());
                assert!(symlink_target.exists());
                assert!(hardlink_orig.exists());
                assert_eq!(
                    read_dword(HKLM, SHARED_DLLS_KEY, shared_dll),
                    Some(4),
                    "case {idx} must preserve SharedDLL counter"
                );
                RegDeleteTreeW(HKLM, to_wide_z(&root).as_ptr());
            }
        }

        // Protected native file must be denied and preserved.
        let sid_prot = "S-1-5-21-13700-2200-3300-3099";
        let root_prot = format!(r"{INSTALLER_KEY}\UserData\{sid_prot}");
        create_key_sz(
            HKLM,
            &format!(r"{root_prot}\Products\AAAA1111AAAA1111AAAA1111AAAA1111\InstallProperties"),
            "LocalPackage",
            r"Q:\protected_pkg.msi",
        );
        unsafe {
            assert_eq!(
                MsiDeleteUserDataW(to_wide_z(sid_prot).as_ptr(), null(), null_mut()),
                ERROR_ACCESS_DENIED
            );
            assert!(protected_msi.exists());
            assert!(key_exists(HKLM, &root_prot));
            RegDeleteTreeW(HKLM, to_wide_z(&root_prot).as_ptr());
        }

        // Genuine cross-SID sharing: .msp referenced by S-1-5-18 must be preserved
        // while target SID's unshared .msi and UserData\<SID> are deleted.
        let shared_msp = mount.root.join("shared_patch.msp");
        std::fs::write(&shared_msp, b"shared-msp").unwrap();
        let machine_patch_key =
            format!(r"{INSTALLER_KEY}\UserData\{LOCAL_SYSTEM_SID}\Patches\77776666555544443333222211110000");
        let _machine_fixture = unsafe {
            Fixture::with_value(machine_patch_key, "LocalPackage", r"Q:\shared_patch.msp")
        };

        let sid_share = "S-1-5-21-13700-2200-3300-3100";
        let root_share = format!(r"{INSTALLER_KEY}\UserData\{sid_share}");
        create_key_sz(
            HKLM,
            &format!(r"{root_share}\Patches\77776666555544443333222211110000"),
            "LocalPackage",
            r"Q:\shared_patch.msp",
        );
        create_key_sz(
            HKLM,
            &format!(r"{root_share}\Products\00001111222233334444555566667777\InstallProperties"),
            "LocalPackage",
            r"Q:\valid_pkg.msi",
        );
        unsafe {
            assert_eq!(
                MsiDeleteUserDataW(to_wide_z(sid_share).as_ptr(), null(), null_mut()),
                ERROR_SUCCESS
            );
        }
        assert!(!key_exists(HKLM, &root_share));
        assert!(!good_msi.exists(), "unshared user .msi should be deleted");
        assert_eq!(std::fs::read(&protected_msi).unwrap(), b"protected");
        assert!(
            shared_msp.exists(),
            "cached .msp still referenced by S-1-5-18 must be preserved"
        );
        cleanup_shared_dll_value(shared_dll);
    }

    #[test]
    fn offline_context_is_read_only_rejects_teardown_validates_paths_and_blocks_toggling() {
        let _guard = SERIAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mount = crate::path::tests::temp_mount(r"Q:\");

        let offline_win_host = mount.root.join("OfflineWin");
        let offline_inst_host = offline_win_host.join("Installer");
        std::fs::create_dir_all(&offline_inst_host).unwrap();
        let sym_win = mount.root.join("SymWin");
        std::os::unix::fs::symlink(&offline_win_host, &sym_win).unwrap();
        let not_a_dir = mount.root.join("regular_file.txt");
        std::fs::write(&not_a_dir, b"file").unwrap();

        let prod_code = "{9A137001-4B22-4C33-8D44-5E6F7A8B9C0D}";
        let packed_prod = "100731A922B433C4D844E5F6A7B8C9D0";
        let msi_bytes = build_test_msi(prod_code);
        std::fs::write(offline_inst_host.join("offline137.msi"), &msi_bytes).unwrap();
        let offline_user_pkg = offline_inst_host.join("offline_user137.msi");
        std::fs::write(&offline_user_pkg, b"offline-user-msi").unwrap();

        let sw_hive = r"OfflineTest137\SOFTWARE";
        let sw_bad_hive = r"OfflineTest137\BAD_SW";
        let sw_bad_sysroot = r"OfflineTest137\BAD_SYSROOT";
        let usr_hive = r"OfflineTest137\USER";
        let offline_sid = "S-1-5-21-13700-2200-3300-4001";
        create_key_sz(HKLM, sw_bad_hive, "Marker", "no-systemroot");
        create_key_sz(
            HKLM,
            &format!(r"{sw_bad_sysroot}\Microsoft\Windows NT\CurrentVersion"),
            "SystemRoot",
            r"C:\Windows\..\Evil",
        );
        create_key_sz(HKLM, &format!(r"{sw_bad_sysroot}\Classes"), "", "");
        create_key_sz(
            HKLM,
            &format!(r"{sw_hive}\Microsoft\Windows NT\CurrentVersion"),
            "SystemRoot",
            r"C:\Windows",
        );
        create_key_sz(
            HKLM,
            &format!(r"{sw_hive}\Classes\Installer\Products\{packed_prod}"),
            "ProductName",
            "OfflineTestApp",
        );
        create_key_sz(
            HKLM,
            &format!(
                r"{sw_hive}\Microsoft\Windows\CurrentVersion\Installer\UserData\{LOCAL_SYSTEM_SID}\Products\{packed_prod}\InstallProperties"
            ),
            "LocalPackage",
            r"C:\Windows\Installer\offline137.msi",
        );
        create_key_dword(
            HKLM,
            &format!(
                r"{sw_hive}\Microsoft\Windows\CurrentVersion\Installer\UserData\{LOCAL_SYSTEM_SID}\Products\{packed_prod}\InstallProperties"
            ),
            "WindowsInstaller",
            1,
        );
        create_key_sz(
            HKLM,
            &format!(
                r"{sw_hive}\Microsoft\Windows\CurrentVersion\Installer\UserData\{offline_sid}\Products\{packed_prod}\InstallProperties"
            ),
            "LocalPackage",
            r"C:\Windows\Installer\offline_user137.msi",
        );
        create_key_sz(HKLM, usr_hive, "Marker", "offline-user");

        let online_user_root = format!(r"{INSTALLER_KEY}\UserData\{offline_sid}");
        let _online_sentinel = unsafe { Fixture::new(HKLM, online_user_root.clone()) };
        let _offline = OfflineResetGuard;

        unsafe {
            assert_eq!(MsiSetOfflineContextW(OFFLINE_CONTEXT_RESET, null()), ERROR_SUCCESS);
            assert_eq!(
                MsiSetOfflineContextW(OFFLINE_CONTEXT_ENABLE, null()),
                ERROR_FUNCTION_FAILED
            );
            assert_eq!(MsiSetOfflineContextW(5, null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                MsiSetOfflineContextW(OFFLINE_CONTEXT_SOFTWARE_HIVE, null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiSetOfflineContextW(
                    OFFLINE_CONTEXT_SOFTWARE_HIVE,
                    to_wide_z(sw_bad_hive).as_ptr()
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiSetOfflineContextW(
                    OFFLINE_CONTEXT_SOFTWARE_HIVE,
                    to_wide_z(sw_bad_sysroot).as_ptr()
                ),
                ERROR_INVALID_PARAMETER
            );
            // Offline guest directory confinement checks.
            for bad_dir in [
                r"Q:\DoesNotExist137",
                r"Q:\SymWin",
                r"Q:\regular_file.txt",
                r"Q:\OfflineWin\..\OfflineWin",
                r"Q:\%TEMP%",
                r"Z:\",
            ] {
                assert_eq!(
                    MsiSetOfflineContextW(
                        OFFLINE_CONTEXT_WINDOWS_DIR,
                        to_wide_z(bad_dir).as_ptr()
                    ),
                    ERROR_INVALID_PARAMETER,
                    "bad offline dir {bad_dir} must be rejected"
                );
            }

            // Guard 1: active installation blocks MsiSetOfflineContextW.
            {
                let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
                state.running_installation = true;
            }
            assert_eq!(
                MsiSetOfflineContextW(OFFLINE_CONTEXT_RESET, null()),
                ERROR_FUNCTION_NOT_CALLED
            );
            {
                let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
                state.running_installation = false;
            }

            // Guard 2: open transaction blocks MsiSetOfflineContextW.
            let mut tx_h: MSIHANDLE = 0;
            let mut tx_ev: HANDLE = null_mut();
            assert_eq!(
                MsiBeginTransactionW(
                    to_wide_z("offline-guard-tx").as_ptr(),
                    0,
                    &mut tx_h,
                    &mut tx_ev,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(CloseHandle(tx_ev), TRUE);
            assert_eq!(
                MsiSetOfflineContextW(OFFLINE_CONTEXT_RESET, null()),
                ERROR_FUNCTION_NOT_CALLED
            );
            assert_eq!(MsiEndTransaction(0), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(tx_h), ERROR_SUCCESS);

            // Guard 3: active teardown blocks MsiSetOfflineContextW.
            {
                let _td = TeardownGuard::enter().expect("enter teardown guard");
                assert_eq!(
                    MsiSetOfflineContextW(OFFLINE_CONTEXT_RESET, null()),
                    ERROR_FUNCTION_NOT_CALLED
                );
            }

            // Configure all 3 offline context components and enable.
            assert_eq!(
                MsiSetOfflineContextW(
                    OFFLINE_CONTEXT_SOFTWARE_HIVE,
                    to_wide_z(sw_hive).as_ptr()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiSetOfflineContextW(OFFLINE_CONTEXT_USER_HIVE, to_wide_z(usr_hive).as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiSetOfflineContextW(
                    OFFLINE_CONTEXT_WINDOWS_DIR,
                    to_wide_z(r"Q:\OfflineWin\").as_ptr()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(MsiSetOfflineContextW(OFFLINE_CONTEXT_ENABLE, null()), ERROR_SUCCESS);

            // Read-only enforcement: open_key rejects write SAM, create_key_inheriting fails closed.
            let mut h_write = null_mut();
            assert_eq!(
                open_key(HKLM, INSTALLER_KEY, KEY_SET_VALUE, &mut h_write),
                ERROR_ACCESS_DENIED
            );
            assert!(h_write.is_null());
            assert_eq!(
                create_key_inheriting(HKLM, INSTALLER_KEY, KEY_ALL_ACCESS, &mut h_write, null_mut()),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(reject_offline_write(), Err(ERROR_ACCESS_DENIED));
            // Unmapped predefined hive path fails closed (never leaks online registry).
            let mut h_unmapped = null_mut();
            assert_eq!(
                open_key(HKLM, r"SYSTEM\CurrentControlSet", KEY_READ, &mut h_unmapped),
                ERROR_FILE_NOT_FOUND
            );

            // Read-only MSI consumers work against the offline hive + remapped Installer dir.
            assert_eq!(
                MsiQueryProductStateW(to_wide_z(prod_code).as_ptr()),
                INSTALLSTATE_DEFAULT
            );
            let mut info_buf = [0u16; 128];
            let mut info_len = info_buf.len() as u32;
            assert_eq!(
                MsiGetProductInfoExW(
                    to_wide_z(prod_code).as_ptr(),
                    null(),
                    4,
                    to_wide_z("LocalPackage").as_ptr(),
                    info_buf.as_mut_ptr(),
                    &mut info_len,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                decode_wide_buf(&info_buf),
                r"C:\Windows\Installer\offline137.msi"
            );
            assert_eq!(
                remap_installer_path(r"C:\Windows\Installer\offline137.msi").as_deref(),
                Some(r"Q:\OfflineWin\Installer\offline137.msi")
            );
            assert!(remap_installer_path(r"C:\Windows\Installer\..\escape.msi").is_none());
            assert!(remap_installer_path(r"C:\Windows\Installer\%TEMP%\x.msi").is_none());
            let mut prod_h: MSIHANDLE = 0;
            assert_eq!(
                MsiOpenProductW(to_wide_z(prod_code).as_ptr(), &mut prod_h),
                ERROR_SUCCESS
            );
            assert_ne!(prod_h, 0);
            assert_eq!(MsiCloseHandle(prod_h), ERROR_SUCCESS);

            // Offline mode rejects MsiDeleteUserDataW even when elevated and preserves
            // both offline and online files and registry keys.
            {
                let _admin = test_admin_token();
                assert_eq!(
                    MsiDeleteUserDataW(to_wide_z(offline_sid).as_ptr(), null(), null_mut()),
                    ERROR_FUNCTION_NOT_CALLED
                );
            }
            assert!(offline_user_pkg.exists());
            assert!(key_exists(
                HKLM,
                &format!(r"{sw_hive}\Microsoft\Windows\CurrentVersion\Installer\UserData\{offline_sid}")
            ));
            assert!(key_exists(HKLM, &online_user_root));

            // Reset offline context -> offline product disappears immediately.
            assert_eq!(MsiSetOfflineContextW(OFFLINE_CONTEXT_RESET, null()), ERROR_SUCCESS);
            assert_eq!(
                MsiQueryProductStateW(to_wide_z(prod_code).as_ptr()),
                INSTALLSTATE_UNKNOWN
            );
            assert!(remap_installer_path(r"C:\Windows\Installer\offline137.msi").is_none());

            RegDeleteTreeW(HKLM, to_wide_z("OfflineTest137").as_ptr());
        }
    }
}
