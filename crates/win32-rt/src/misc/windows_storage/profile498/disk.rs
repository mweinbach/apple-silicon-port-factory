//! Bounded guest-local `desktop.ini` snapshot cache for `CPrivateProfileCache_Save`.
//!
//! Retail `windows.storage.dll` (10.0.26100.863):
//! - `CCachedINIFile::Load` (`0x180043104`): caps file size below `0x7d0` (2000) so raw
//!   bytes plus two zero terminator bytes fit in `0x7d0` (`<= 1998` raw bytes), captures
//!   `FILETIME` last-write time, system timestamp, and `SHGlobalCounter` `0x2f`/`0x33`.
//! - `CCachedINIFile::IsExpired` (`0x1800434a8`): expires after `0x23c34600` (60s in
//!   100ns `FILETIME` ticks, unsigned subtraction) or when global counter `0x2f` or `0x33`
//!   changes, and checks on-disk metadata against the cached snapshot.
//! - `CPrivateProfileCache::EnumINIFilesCB` (`0x1802cffd0`): filters by known folder and
//!   skips expired entries before copying parsed bytes into the shared-memory subheap.
//!
//! Only small, nonempty, printable-ASCII (plus HT/CR/LF, no BOM, `<= 1998` bytes)
//! `desktop.ini` files under a verified `FOLDERID_Profile` fixed-mount hierarchy are
//! cached. Every snapshot is read from a pinned regular single-link descriptor with
//! genuine Win32 sharing and byte-range lock checks, verified against the caller's
//! `.ShellClassInfo` section, stored as a private immutable `Arc<Entry>`, and re-verified
//! without holding the cache mutex across external or filesystem calls.

use crate::com::{guid, Guid};
use crate::kernel32::file::staging::{ChildStamp, Slot};
use crate::kernel32::file::{guest_dos_target, meta_times};
use crate::kernel32::profile::section_from_bytes;
use crate::kernel32::time::GetSystemTimeAsFileTime;
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::shell32::{checked_host, SHGetKnownFolderPath};
use crate::path::{
    absolute, device_name, fixed_mount_root, is_host_private_keystore_path, is_unc_path,
    is_volume_guid_path, normalize, to_host,
};
use crate::strings::from_wide;
use crate::teb::{last_error, set_last_error};
use crate::types::{err, FILETIME};
use std::ffi::c_void;
use std::fs::File;
#[cfg(target_vendor = "apple")]
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

const FOLDERID_PROFILE: Guid = guid("5e6c858f-0e22-4760-9afe-ea3317b67173");
const SHELL_CLASS_INFO: &str = ".ShellClassInfo";
const DESKTOP_INI: &str = "desktop.ini";
const MAX_PATH_CHARS: usize = 260;
const MAX_INI_BYTES: usize = 1998;
const MAX_ENTRIES: usize = 32;
const TTL_DURATION: Duration = Duration::from_secs(60);
const TTL_FILETIME_TICKS: u64 = 0x23c3_4600; // 60 * 10_000_000 (100ns ticks)
const COUNTER_PROFILE_CACHE: u32 = 0x2f;
const COUNTER_PROFILE_CACHE_MACHINE: u32 = 0x33;

static CACHE: Mutex<Vec<Arc<Entry>>> = Mutex::new(Vec::new());

pub(super) struct Entry {
    pub(super) path: String,
    pub(super) bytes: Vec<u8>,
    pub(super) modified: u64,
    key: String,
    profile_root: String,
    mount_root: PathBuf,
    dir_chain: Vec<(u64, u64)>,
    child_stamp: ChildStamp,
    file_id: (u64, u64),
    birth: Option<SystemTime>,
    mtime: (i64, i64),
    recorded_at: Instant,
    recorded_filetime: u64,
    counter_2f: i32,
    counter_33: i32,
}

struct VerifiedProfile {
    win: String,
    mount_root: PathBuf,
    canon_mount_root: PathBuf,
    host: PathBuf,
    dir_id: (u64, u64),
}

struct VerifiedTarget {
    canonical_win: String,
    key: String,
    profile_root: String,
    mount_root: PathBuf,
    canon_mount_root: PathBuf,
    parent_host: PathBuf,
    parent_id: (u64, u64),
    host: PathBuf,
    dir_chain: Vec<(u64, u64)>,
}

struct PinnedSnapshot {
    bytes: Vec<u8>,
    modified: u64,
    child_stamp: ChildStamp,
    file_id: (u64, u64),
    birth: Option<SystemTime>,
    mtime: (i64, i64),
}

struct PreserveLastError(u32);

impl PreserveLastError {
    fn new() -> Self {
        Self(last_error())
    }
}

impl Drop for PreserveLastError {
    fn drop(&mut self) {
        set_last_error(self.0);
    }
}

fn lock_cache() -> MutexGuard<'static, Vec<Arc<Entry>>> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_filetime() -> u64 {
    let mut ft = FILETIME::default();
    unsafe { GetSystemTimeAsFileTime(&mut ft) };
    ft.to_u64()
}

fn read_global_counter(id: u32) -> Option<i32> {
    let saved = last_error();
    set_last_error(0);
    let value = unsafe { crate::misc::shcore::SHGlobalCounterGetValue(id) };
    let error = last_error();
    set_last_error(saved);
    (error == 0).then_some(value)
}

fn read_counters() -> Option<(i32, i32)> {
    Some((
        read_global_counter(COUNTER_PROFILE_CACHE)?,
        read_global_counter(COUNTER_PROFILE_CACHE_MACHINE)?,
    ))
}

fn same_component(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right) || left.to_lowercase() == right.to_lowercase()
}

fn same_win_path(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right) || left.to_lowercase() == right.to_lowercase()
}

fn is_valid_component(part: &str) -> bool {
    if part.is_empty()
        || part == "."
        || part == ".."
        || part.ends_with([' ', '.'])
        || part.contains([':', '"', '<', '>', '|', '?', '*', '\\', '/', '%'])
        || part.chars().any(|ch| ch < ' ')
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return false;
    }
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    !port.is_some_and(|digit| {
        matches!(digit.as_bytes(), [b'1'..=b'9']) || matches!(digit, "¹" | "²" | "³")
    })
}

fn canonical_local_path(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.encode_utf16().count() >= MAX_PATH_CHARS
        || raw.contains('\0')
        || raw.contains('/')
        || raw.contains('%')
        || raw.ends_with('\\')
        || is_unc_path(raw)
        || is_volume_guid_path(raw)
        || device_name(raw).is_some()
    {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != b":\\" {
        return None;
    }
    if !raw[3..].split('\\').all(is_valid_component) {
        return None;
    }
    let mut out = String::with_capacity(raw.len());
    out.push(bytes[0].to_ascii_uppercase() as char);
    out.push_str(&raw[1..]);
    if absolute(&out) != out || guest_dos_target(out.clone()) != out {
        return None;
    }
    Some(out)
}

fn canonical_desktop_ini_path(raw: &str) -> Option<String> {
    let out = canonical_local_path(raw)?;
    let (_, leaf) = out.rsplit_once('\\')?;
    leaf.eq_ignore_ascii_case(DESKTOP_INI).then_some(out)
}

fn is_under_dir<'a>(dir: &str, file: &'a str) -> Option<Vec<&'a str>> {
    let mut dir_parts = dir.trim_end_matches('\\').split('\\');
    let mut file_parts = file.split('\\');
    for expected in &mut dir_parts {
        let actual = file_parts.next()?;
        if !same_component(expected, actual) {
            return None;
        }
    }
    let rest: Vec<&str> = file_parts.collect();
    if rest.is_empty() {
        return None;
    }
    Some(rest)
}

fn is_allowed_ascii(bytes: &[u8]) -> bool {
    if bytes.is_empty()
        || bytes.len() > MAX_INI_BYTES
        || bytes.starts_with(&[0xef, 0xbb, 0xbf])
        || bytes.starts_with(&[0xff, 0xfe])
        || bytes.starts_with(&[0xfe, 0xff])
    {
        return false;
    }
    bytes
        .iter()
        .all(|&b| matches!(b, b'\t' | b'\n' | b'\r' | 0x20..=0x7e))
}

fn resolve_profile_path() -> Option<String> {
    let mut raw: *mut u16 = null_mut();
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_PROFILE as *const Guid as *const u8,
            0,
            null_mut(),
            &mut raw,
        )
    };
    if hr < 0 || raw.is_null() {
        if !raw.is_null() {
            unsafe { CoTaskMemFree(raw.cast::<c_void>()) };
        }
        return None;
    }
    let path = unsafe { from_wide(raw) };
    unsafe { CoTaskMemFree(raw.cast::<c_void>()) };
    Some(path)
}

fn verify_profile_dir(raw: &str) -> Option<VerifiedProfile> {
    let win = canonical_local_path(raw)?;
    let mount_root = fixed_mount_root(&win)?;
    let canon_mount_root = std::fs::canonicalize(&mount_root).ok()?;
    if canon_mount_root.parent().is_none() {
        return None;
    }
    let host = checked_host(&win, false).ok()?;
    if to_host(&win).as_ref() != Some(&host) || is_host_private_keystore_path(&host) {
        return None;
    }
    let meta = host.symlink_metadata().ok()?;
    if !meta.is_dir() {
        return None;
    }
    let canon_host = std::fs::canonicalize(&host).ok()?;
    if !canon_host.starts_with(&canon_mount_root) {
        return None;
    }
    Some(VerifiedProfile {
        win,
        mount_root,
        canon_mount_root,
        host,
        dir_id: (meta.dev(), meta.ino()),
    })
}

fn verified_profile() -> Option<VerifiedProfile> {
    let raw = resolve_profile_path()?;
    verify_profile_dir(&raw)
}

fn verify_target_with_profile(
    canonical_win: &str,
    profile: &VerifiedProfile,
) -> Option<VerifiedTarget> {
    if guest_dos_target(canonical_win.to_owned()) != canonical_win {
        return None;
    }
    let rest = is_under_dir(&profile.win, canonical_win)?;
    let mut dir_chain = Vec::with_capacity(rest.len());
    dir_chain.push(profile.dir_id);

    let mut cur_win = profile.win.clone();
    let mut cur_mount_root = profile.mount_root.clone();
    let mut cur_canon_mount_root = profile.canon_mount_root.clone();
    let mut cur_host = profile.host.clone();
    let mut cur_dir_id = profile.dir_id;

    for &comp in &rest[..rest.len() - 1] {
        cur_win = format!("{}\\{comp}", cur_win.trim_end_matches('\\'));
        if guest_dos_target(cur_win.clone()) != cur_win {
            return None;
        }
        let mount_root = fixed_mount_root(&cur_win)?;
        let canon_mount_root = std::fs::canonicalize(&mount_root).ok()?;
        if canon_mount_root.parent().is_none() {
            return None;
        }
        let host = checked_host(&cur_win, false).ok()?;
        if to_host(&cur_win).as_ref() != Some(&host) || is_host_private_keystore_path(&host) {
            return None;
        }
        let meta = host.symlink_metadata().ok()?;
        if !meta.is_dir() {
            return None;
        }
        let canon_host = std::fs::canonicalize(&host).ok()?;
        if !canon_host.starts_with(&canon_mount_root) {
            return None;
        }
        let id = (meta.dev(), meta.ino());
        dir_chain.push(id);
        cur_mount_root = mount_root;
        cur_canon_mount_root = canon_mount_root;
        cur_host = host;
        cur_dir_id = id;
    }

    let file_mount_root = fixed_mount_root(canonical_win)?;
    if file_mount_root != cur_mount_root {
        return None;
    }
    let host = checked_host(canonical_win, false).ok()?;
    if to_host(canonical_win).as_ref() != Some(&host)
        || is_host_private_keystore_path(&host)
        || host.parent() != Some(cur_host.as_path())
    {
        return None;
    }

    Some(VerifiedTarget {
        canonical_win: canonical_win.to_owned(),
        key: canonical_win.to_lowercase(),
        profile_root: profile.win.clone(),
        mount_root: cur_mount_root,
        canon_mount_root: cur_canon_mount_root,
        parent_host: cur_host,
        parent_id: cur_dir_id,
        host,
        dir_chain,
    })
}

#[cfg(target_vendor = "apple")]
fn live_fd_path(file: &File) -> Option<PathBuf> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let mut buf = [0u8; libc::PATH_MAX as usize];
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } < 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0)?;
    Some(PathBuf::from(OsStr::from_bytes(&buf[..end])))
}

fn verify_pinned_fd_location(
    file: &File,
    open_meta: &std::fs::Metadata,
    target: &VerifiedTarget,
) -> Option<()> {
    let parent_meta = target.parent_host.symlink_metadata().ok()?;
    if !parent_meta.is_dir() || (parent_meta.dev(), parent_meta.ino()) != target.parent_id {
        return None;
    }
    let named = target.host.symlink_metadata().ok()?;
    if !named.is_file()
        || named.nlink() != 1
        || (named.dev(), named.ino()) != (open_meta.dev(), open_meta.ino())
    {
        return None;
    }
    #[cfg(target_vendor = "apple")]
    {
        let live = live_fd_path(file)?;
        if !live.starts_with(&target.canon_mount_root) {
            return None;
        }
        let live_parent = live.parent()?.symlink_metadata().ok()?;
        if !live_parent.is_dir() || (live_parent.dev(), live_parent.ino()) != target.parent_id {
            return None;
        }
        let leaf = live.file_name()?.to_str()?;
        if !leaf.eq_ignore_ascii_case(DESKTOP_INI) {
            return None;
        }
        let live_meta = live.symlink_metadata().ok()?;
        if !live_meta.is_file()
            || live_meta.nlink() != 1
            || (live_meta.dev(), live_meta.ino()) != (open_meta.dev(), open_meta.ino())
        {
            return None;
        }
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = file;
        let canon = std::fs::canonicalize(&target.host).ok()?;
        if !canon.starts_with(&target.canon_mount_root) {
            return None;
        }
    }
    Some(())
}

fn read_pinned_snapshot(target: &VerifiedTarget) -> Option<PinnedSnapshot> {
    let slot = Slot::source(&target.canonical_win).ok()?;
    let child_stamp = slot.child_stamp()?;
    slot.inspect(|file, size| {
        if size == 0 || size > MAX_INI_BYTES as u64 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let before = file.metadata().map_err(|_| err::ERROR_ACCESS_DENIED)?;
        if !before.is_file() || before.nlink() != 1 || before.len() != size {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        verify_pinned_fd_location(file, &before, target).ok_or(err::ERROR_ACCESS_DENIED)?;
        let mut bytes = vec![0u8; size as usize];
        file.read_exact_at(&mut bytes, 0)
            .map_err(|_| err::ERROR_ACCESS_DENIED)?;
        let after = file.metadata().map_err(|_| err::ERROR_ACCESS_DENIED)?;
        if !after.is_file()
            || after.nlink() != 1
            || (after.dev(), after.ino()) != (before.dev(), before.ino())
            || after.len() != size
            || (after.mtime(), after.mtime_nsec()) != (before.mtime(), before.mtime_nsec())
            || (after.ctime(), after.ctime_nsec()) != (before.ctime(), before.ctime_nsec())
            || after.created().ok() != before.created().ok()
        {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        verify_pinned_fd_location(file, &after, target).ok_or(err::ERROR_ACCESS_DENIED)?;
        Ok(PinnedSnapshot {
            bytes,
            modified: meta_times(&after).write,
            child_stamp,
            file_id: (after.dev(), after.ino()),
            birth: after.created().ok(),
            mtime: (after.mtime(), after.mtime_nsec()),
        })
    })
    .ok()
}

impl Entry {
    fn is_expired(&self, now_instant: Instant, now_ft: u64, counters: (i32, i32)) -> bool {
        now_instant.saturating_duration_since(self.recorded_at) > TTL_DURATION
            || now_ft.wrapping_sub(self.recorded_filetime) > TTL_FILETIME_TICKS
            || counters != (self.counter_2f, self.counter_33)
    }

    fn matches_live(&self, profile: &VerifiedProfile) -> bool {
        if !same_win_path(&profile.win, &self.profile_root) {
            return false;
        }
        let Some(target) = verify_target_with_profile(&self.path, profile) else {
            return false;
        };
        if target.mount_root != self.mount_root || target.dir_chain != self.dir_chain {
            return false;
        }
        let Some(live) = read_pinned_snapshot(&target) else {
            return false;
        };
        live.child_stamp == self.child_stamp
            && live.file_id == self.file_id
            && live.birth == self.birth
            && live.mtime == self.mtime
            && live.modified == self.modified
            && live.bytes == self.bytes
            && is_allowed_ascii(&live.bytes)
    }
}

fn build_entry_for_profile(
    canonical_win: &str,
    section: &[u16],
    profile: &VerifiedProfile,
) -> Option<Arc<Entry>> {
    if section.is_empty() {
        return None;
    }
    let counters_before = read_counters()?;
    let recorded_at = Instant::now();
    let recorded_filetime = now_filetime();
    let target = verify_target_with_profile(canonical_win, profile)?;
    let snap = read_pinned_snapshot(&target)?;
    if !is_allowed_ascii(&snap.bytes) {
        return None;
    }
    let parsed = section_from_bytes(&snap.bytes, SHELL_CLASS_INFO).ok()?;
    if parsed.is_empty() || !parsed.encode_utf16().eq(section.iter().copied()) {
        return None;
    }
    if read_counters()? != counters_before {
        return None;
    }
    Some(Arc::new(Entry {
        path: target.canonical_win,
        bytes: snap.bytes,
        modified: snap.modified,
        key: target.key,
        profile_root: target.profile_root,
        mount_root: target.mount_root,
        dir_chain: target.dir_chain,
        child_stamp: snap.child_stamp,
        file_id: snap.file_id,
        birth: snap.birth,
        mtime: snap.mtime,
        recorded_at,
        recorded_filetime,
        counter_2f: counters_before.0,
        counter_33: counters_before.1,
    }))
}

fn insert_entry(entry: Arc<Entry>) {
    let now_instant = entry.recorded_at;
    let now_ft = entry.recorded_filetime;
    let counters = (entry.counter_2f, entry.counter_33);
    let mut cache = lock_cache();
    cache.retain(|existing| {
        existing.key != entry.key && !existing.is_expired(now_instant, now_ft, counters)
    });
    while cache.len() >= MAX_ENTRIES {
        cache.remove(0);
    }
    cache.push(entry);
}

fn remove_by_key(key: &str) {
    let mut cache = lock_cache();
    cache.retain(|existing| existing.key != key);
}

fn prune_stale_ptrs(stale: &[Arc<Entry>]) {
    if stale.is_empty() {
        return;
    }
    let mut cache = lock_cache();
    cache.retain(|existing| !stale.iter().any(|s| Arc::ptr_eq(existing, s)));
}

fn is_all_present(entries: &[Arc<Entry>]) -> bool {
    let cache = lock_cache();
    entries
        .iter()
        .all(|entry| cache.iter().any(|live| Arc::ptr_eq(live, entry)))
}

fn normalize_for_invalidation(path: &str) -> Option<(String, Option<String>)> {
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    let norm = if path.contains('%') {
        normalize(path)
    } else {
        absolute(path)
    };
    let trimmed = norm.trim_end_matches('\\');
    if trimmed.is_empty() {
        return None;
    }
    let key = trimmed.to_lowercase();
    let child_key = if key.ends_with("\\desktop.ini") {
        None
    } else {
        Some(format!("{key}\\desktop.ini"))
    };
    Some((key, child_key))
}

/// Record a `desktop.ini` snapshot observed during a successful
/// `SHGetSetFolderCustomSettings(FCS_READ)`. `section` must be the exact
/// `GetPrivateProfileSectionW(".ShellClassInfo", ...)` multistring without
/// the final extra NUL terminator.
pub(super) fn record(path: &str, section: &[u16]) {
    let _restore_err = PreserveLastError::new();
    let Some(canonical) = canonical_desktop_ini_path(path) else {
        return;
    };
    let Some(profile) = verified_profile() else {
        return;
    };
    if is_under_dir(&profile.win, &canonical).is_none() {
        return;
    }
    let key = canonical.to_lowercase();
    match build_entry_for_profile(&canonical, section, &profile) {
        Some(entry) => insert_entry(entry),
        None => remove_by_key(&key),
    }
}

/// Remove any cached snapshot matching `path` (either a `desktop.ini` path or
/// its containing folder).
pub(super) fn invalidate(path: &str) {
    let _restore_err = PreserveLastError::new();
    let Some((key, child_key)) = normalize_for_invalidation(path) else {
        return;
    };
    let mut cache = lock_cache();
    cache.retain(|existing| {
        existing.key != key && child_key.as_deref() != Some(existing.key.as_str())
    });
}

/// Return live, verified, immutable snapshots currently cached (at most 32).
pub(super) fn snapshots() -> Vec<Arc<Entry>> {
    let _restore_err = PreserveLastError::new();
    let candidates = {
        let cache = lock_cache();
        cache.clone()
    };
    if candidates.is_empty() {
        return Vec::new();
    }

    let now_instant = Instant::now();
    let now_ft = now_filetime();
    let counters = read_counters();
    let profile = verified_profile();

    let mut live = Vec::with_capacity(candidates.len());
    let mut stale = Vec::new();
    for entry in candidates {
        let ok = counters.is_some_and(|c| !entry.is_expired(now_instant, now_ft, c))
            && profile.as_ref().is_some_and(|p| entry.matches_live(p));
        if ok {
            live.push(entry);
        } else {
            stale.push(entry);
        }
    }

    prune_stale_ptrs(&stale);

    if !live.is_empty() {
        let cache = lock_cache();
        live.retain(|entry| cache.iter().any(|cur| Arc::ptr_eq(cur, entry)));
    }
    live.truncate(MAX_ENTRIES);
    live
}

/// Re-verify that a previously snapshotted batch is nonempty, distinct, still
/// current in the cache, unexpired, and unchanged on disk.
pub(super) fn valid(entries: &[Arc<Entry>]) -> bool {
    let _restore_err = PreserveLastError::new();
    if entries.is_empty() || entries.len() > MAX_ENTRIES {
        return false;
    }
    for (i, left) in entries.iter().enumerate() {
        for right in &entries[i + 1..] {
            if Arc::ptr_eq(left, right) || left.key == right.key {
                return false;
            }
        }
    }
    if !is_all_present(entries) {
        return false;
    }

    let now_instant = Instant::now();
    let now_ft = now_filetime();
    let Some(counters) = read_counters() else {
        return false;
    };
    let Some(profile) = verified_profile() else {
        return false;
    };

    let mut failed = Vec::new();
    for entry in entries {
        if entry.is_expired(now_instant, now_ft, counters) || !entry.matches_live(&profile) {
            failed.push(Arc::clone(entry));
        }
    }
    if !failed.is_empty() {
        prune_stale_ptrs(&failed);
        return false;
    }

    is_all_present(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{
        CreateFileW, LockFileEx, SetFileTime, UnlockFileEx, FILE_ATTRIBUTE_NORMAL, OVERLAPPED,
    };
    use crate::kernel32::profile::GetPrivateProfileSectionW;
    use crate::kernel32::threads::CloseHandle;
    use crate::path::tests::{scoped_mount_for_test, temp_mount, TempMount};
    use crate::strings::to_wide_z;
    use crate::types::{HANDLE, INVALID_HANDLE_VALUE, TRUE};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::ptr::null;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const FILE_SHARE_DELETE: u32 = 4;
    const OPEN_EXISTING: u32 = 3;
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 1;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 2;
    const SHCORE_ORD_GLOBAL_COUNTER_INC: u16 = 131;
    const SHCORE_ORD_GLOBAL_COUNTER_DEC: u16 = 132;

    struct CacheReset;

    impl CacheReset {
        fn new() -> Self {
            lock_cache().clear();
            Self
        }
    }

    impl Drop for CacheReset {
        fn drop(&mut self) {
            lock_cache().clear();
        }
    }

    struct CounterBump {
        id: u32,
    }

    impl CounterBump {
        fn increment(id: u32) -> Self {
            type CounterOp = unsafe extern "win64" fn(u32) -> i32;
            let inc: CounterOp = unsafe {
                std::mem::transmute(
                    crate::lookup_ordinal("shcore.dll", SHCORE_ORD_GLOBAL_COUNTER_INC).unwrap(),
                )
            };
            unsafe { inc(id) };
            Self { id }
        }
    }

    impl Drop for CounterBump {
        fn drop(&mut self) {
            type CounterOp = unsafe extern "win64" fn(u32) -> i32;
            let dec: CounterOp = unsafe {
                std::mem::transmute(
                    crate::lookup_ordinal("shcore.dll", SHCORE_ORD_GLOBAL_COUNTER_DEC).unwrap(),
                )
            };
            unsafe { dec(self.id) };
        }
    }

    struct HandleGuard(HANDLE);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    fn mount_profile() -> (String, TempMount) {
        let profile = resolve_profile_path().expect("FOLDERID_Profile must resolve");
        let mount = temp_mount(&profile);
        (profile, mount)
    }

    fn read_section_w(win_path: &str) -> Vec<u16> {
        let mut buf = vec![0u16; 4096];
        let n = unsafe {
            GetPrivateProfileSectionW(
                to_wide_z(SHELL_CLASS_INFO).as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                to_wide_z(win_path).as_ptr(),
            )
        } as usize;
        buf.truncate(n);
        buf
    }

    fn write_ini(host: &Path, content: &[u8]) {
        if let Some(parent) = host.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(host, content).unwrap();
    }

    fn open_win_file(win_path: &str, access: u32, share: u32) -> HandleGuard {
        let wide = to_wide_z(win_path);
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                share,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        assert_ne!(h, INVALID_HANDLE_VALUE, "CreateFileW failed for {win_path}");
        HandleGuard(h)
    }

    #[test]
    fn record_snapshot_valid_and_preserve_last_error_under_profile_fixed_mounts() {
        let _reset = CacheReset::new();
        let (profile, mount) = mount_profile();
        let docs_win = format!(r"{profile}\Documents");
        let docs_mount = temp_mount(&docs_win);

        let root_ini_win = format!(r"{profile}\desktop.ini");
        let root_ini_host = mount.root.join("desktop.ini");
        let root_bytes = b"[.ShellClassInfo]\r\nInfoTip=Profile Root\t!\r\n";
        write_ini(&root_ini_host, root_bytes);

        let sub_ini_win = format!(r"{profile}\Sub\desktop.ini");
        let sub_ini_host = mount.root.join("Sub").join("desktop.ini");
        let sub_bytes = b"[.ShellClassInfo]\nInfoTip=Sub Folder\nIconResource=a.dll,1\n";
        write_ini(&sub_ini_host, sub_bytes);

        let docs_ini_win = format!(r"{docs_win}\desktop.ini");
        let docs_ini_host = docs_mount.root.join("desktop.ini");
        let docs_bytes = b"[.ShellClassInfo]\r\nInfoTip=Docs Mount\r\n";
        write_ini(&docs_ini_host, docs_bytes);

        let root_sec = read_section_w(&root_ini_win);
        let sub_sec = read_section_w(&sub_ini_win);
        let docs_sec = read_section_w(&docs_ini_win);

        let sentinel = 0x1234_5678;
        set_last_error(sentinel);
        record(&root_ini_win, &root_sec);
        assert_eq!(last_error(), sentinel);
        record(&sub_ini_win, &sub_sec);
        record(&docs_ini_win, &docs_sec);

        let snaps = snapshots();
        assert_eq!(last_error(), sentinel);
        assert_eq!(snaps.len(), 3);
        assert!(valid(&snaps));
        assert_eq!(last_error(), sentinel);
        assert!(!valid(&[]));
        assert!(!valid(&[Arc::clone(&snaps[0]), Arc::clone(&snaps[0])]));

        let root_meta = fs::metadata(&root_ini_host).unwrap();
        assert_eq!(snaps[0].path, root_ini_win);
        assert_eq!(snaps[0].bytes, root_bytes);
        assert_eq!(snaps[0].modified, meta_times(&root_meta).write);
        assert_eq!(snaps[1].path, sub_ini_win);
        assert_eq!(snaps[1].bytes, sub_bytes);
        assert_eq!(snaps[2].path, docs_ini_win);
        assert_eq!(snaps[2].bytes, docs_bytes);

        // Updating produces a fresh immutable Arc<Entry>; the old snapshot is retired.
        let old_root = Arc::clone(&snaps[0]);
        let updated_bytes = b"[.ShellClassInfo]\r\nInfoTip=Updated\r\n";
        write_ini(&root_ini_host, updated_bytes);
        let updated_sec = read_section_w(&root_ini_win);
        // GetPrivateProfileSectionW sets LastError independently of the cache.
        set_last_error(sentinel);
        record(&root_ini_win, &updated_sec);
        assert_eq!(old_root.bytes, root_bytes);
        assert!(!valid(&[Arc::clone(&old_root)]));
        let after = snapshots();
        assert_eq!(after.len(), 3);
        let new_root = after.iter().find(|e| e.path == root_ini_win).unwrap();
        assert!(!Arc::ptr_eq(&old_root, new_root));
        assert_eq!(new_root.bytes, updated_bytes);
        assert!(valid(&after));

        invalidate(&sub_ini_win);
        assert_eq!(last_error(), sentinel);
        assert!(!valid(&after));
        assert_eq!(snapshots().len(), 2);
    }

    #[test]
    fn rejects_empty_oversized_bom_non_ascii_control_and_section_mismatches() {
        let _reset = CacheReset::new();
        let (profile, mount) = mount_profile();

        // Exact 1998-byte printable ASCII file is accepted.
        let max_win = format!(r"{profile}\MaxOk\desktop.ini");
        let max_host = mount.root.join("MaxOk").join("desktop.ini");
        let header = b"[.ShellClassInfo]\r\nInfoTip=";
        let mut max_bytes = Vec::with_capacity(MAX_INI_BYTES);
        max_bytes.extend_from_slice(header);
        max_bytes.resize(MAX_INI_BYTES, b'A');
        write_ini(&max_host, &max_bytes);
        let max_sec = read_section_w(&max_win);
        record(&max_win, &max_sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].bytes.len(), MAX_INI_BYTES);

        // 1999 bytes (exceeds 1998) is rejected and clears the existing cached entry.
        let mut over_bytes = max_bytes.clone();
        over_bytes.push(b'B');
        write_ini(&max_host, &over_bytes);
        let over_sec = read_section_w(&max_win);
        record(&max_win, &over_sec);
        assert!(snapshots().is_empty());

        let bad_cases: &[(&str, &[u8])] = &[
            ("Empty", b""),
            ("Utf8Bom", b"\xef\xbb\xbf[.ShellClassInfo]\r\nInfoTip=x\r\n"),
            ("Utf16LeBom", b"\xff\xfe[\x00.\x00S\x00h\x00e\x00l\x00l\x00C\x00l\x00a\x00s\x00s\x00I\x00n\x00f\x00o\x00]\x00\r\x00\n\x00I\x00n\x00f\x00o\x00T\x00i\x00p\x00=\x00x\x00"),
            ("Utf16BeBom", b"\xfe\xff\x00[\x00.\x00S\x00h\x00e\x00l\x00l\x00C\x00l\x00a\x00s\x00s\x00I\x00n\x00f\x00o\x00]\x00\r\x00\n\x00I\x00n\x00f\x00o\x00T\x00i\x00p\x00=\x00x"),
            ("NonAscii", "[.ShellClassInfo]\r\nInfoTip=café\r\n".as_bytes()),
            ("NulByte", b"[.ShellClassInfo]\r\nInfoTip=a\x00b\r\n"),
            ("VtByte", b"[.ShellClassInfo]\r\nInfoTip=a\x0bb\r\n"),
            ("FfByte", b"[.ShellClassInfo]\r\nInfoTip=a\x0cb\r\n"),
            ("EscByte", b"[.ShellClassInfo]\r\nInfoTip=a\x1bb\r\n"),
            ("DelByte", b"[.ShellClassInfo]\r\nInfoTip=a\x7fb\r\n"),
        ];
        for (dir, data) in bad_cases {
            let win = format!(r"{profile}\{dir}\desktop.ini");
            write_ini(&mount.root.join(dir).join("desktop.ini"), data);
            let sec = read_section_w(&win);
            record(&win, &sec);
            assert!(snapshots().is_empty(), "{dir} must be rejected");
        }

        // Section mismatch, empty section, or extra trailing NUL must be rejected.
        let mismatch_win = format!(r"{profile}\Mismatch\desktop.ini");
        write_ini(
            &mount.root.join("Mismatch").join("desktop.ini"),
            b"[.ShellClassInfo]\r\nInfoTip=Real\r\n",
        );
        let good_sec = read_section_w(&mismatch_win);
        let mut with_extra_nul = good_sec.clone();
        with_extra_nul.push(0);
        let wrong_sec: Vec<u16> = "InfoTip=Fake\0".encode_utf16().collect();
        record(&mismatch_win, &[]);
        record(&mismatch_win, &with_extra_nul);
        record(&mismatch_win, &wrong_sec);
        assert!(snapshots().is_empty());

        record(&mismatch_win, &good_sec);
        assert_eq!(snapshots().len(), 1);
    }

    #[test]
    fn rejects_outside_profile_ambiguous_paths_and_removable_mounts() {
        let _reset = CacheReset::new();
        let (profile, mount) = mount_profile();
        let outside_mount = temp_mount(r"Q:\Outside498");
        let sibling_prefix = format!("{profile}Sibling");
        let sibling_mount = temp_mount(&sibling_prefix);

        let content = b"[.ShellClassInfo]\r\nInfoTip=Test\r\n";

        let outside_win = r"Q:\Outside498\desktop.ini";
        write_ini(&outside_mount.root.join("desktop.ini"), content);
        record(outside_win, &read_section_w(outside_win));
        assert!(snapshots().is_empty());

        let sibling_win = format!(r"{sibling_prefix}\desktop.ini");
        write_ini(&sibling_mount.root.join("desktop.ini"), content);
        record(&sibling_win, &read_section_w(&sibling_win));
        assert!(snapshots().is_empty());

        let other_win = format!(r"{profile}\other.ini");
        write_ini(&mount.root.join("other.ini"), content);
        record(&other_win, &read_section_w(&other_win));
        assert!(snapshots().is_empty());

        // Cache one valid entry, then prove ambiguous spellings are rejected
        // without clobbering the valid entry.
        let valid_win = format!(r"{profile}\Clean\desktop.ini");
        write_ini(&mount.root.join("Clean").join("desktop.ini"), content);
        let sec = read_section_w(&valid_win);
        record(&valid_win, &sec);
        assert_eq!(snapshots().len(), 1);

        let slash = valid_win.replace('\\', "/");
        let doubled = format!(r"{profile}\Clean\\desktop.ini");
        let dotdot = format!(r"{profile}\Clean\..\Clean\desktop.ini");
        let dot = format!(r"{profile}\.\Clean\desktop.ini");
        let extended = format!(r"\\?\{valid_win}");
        let nt_prefix = format!(r"\??\{valid_win}");
        let trailing_dot = format!(r"{valid_win}.");
        let trailing_space = format!(r"{valid_win} ");
        let ads = format!(r"{valid_win}:stream");
        let env_like = format!(r"{profile}\%Clean%\desktop.ini");

        for bad in [
            slash.as_str(),
            doubled.as_str(),
            dotdot.as_str(),
            dot.as_str(),
            extended.as_str(),
            nt_prefix.as_str(),
            trailing_dot.as_str(),
            trailing_space.as_str(),
            ads.as_str(),
            env_like.as_str(),
            "desktop.ini",
            r"Clean\desktop.ini",
        ] {
            assert!(canonical_desktop_ini_path(bad).is_none(), "must reject {bad}");
            record(bad, &sec);
        }
        assert_eq!(snapshots().len(), 1);

        // Removable mount must fail fixed-mount Profile verification.
        let rem_dir = temp_mount(r"Q:\RemBacking498");
        fs::create_dir_all(rem_dir.root.join("Profile")).unwrap();
        let _restore_r = scoped_mount_for_test(r"R:\", &rem_dir.root);
        crate::path::add_mount_spec(&format!("removable:R:\\={}", rem_dir.root.display())).unwrap();
        assert!(verify_profile_dir(r"R:\Profile").is_none());
    }

    #[test]
    fn rejects_symlinks_hardlinks_and_enforces_genuine_sharing_and_byte_locks() {
        let _reset = CacheReset::new();
        let (profile, mount) = mount_profile();
        let content = b"[.ShellClassInfo]\r\nInfoTip=Pinned\r\n";

        // Regular target outside the symlink test directory.
        let real_dir = mount.root.join("Real");
        let real_ini_host = real_dir.join("desktop.ini");
        let real_ini_win = format!(r"{profile}\Real\desktop.ini");
        write_ini(&real_ini_host, content);
        let sec = read_section_w(&real_ini_win);

        // 1. Symlinked desktop.ini file is rejected.
        let sym_file_dir = mount.root.join("SymFile");
        fs::create_dir_all(&sym_file_dir).unwrap();
        symlink(&real_ini_host, sym_file_dir.join("desktop.ini")).unwrap();
        record(&format!(r"{profile}\SymFile\desktop.ini"), &sec);
        assert!(snapshots().is_empty());

        // 2. Symlinked parent directory (even inside the same Profile mount) is rejected.
        symlink(&real_dir, mount.root.join("SymDir")).unwrap();
        record(&format!(r"{profile}\SymDir\desktop.ini"), &sec);
        assert!(snapshots().is_empty());

        // 3. Hard-linked desktop.ini (nlink > 1) is rejected.
        let hard_dir = mount.root.join("Hard");
        let hard_ini = hard_dir.join("desktop.ini");
        fs::create_dir_all(&hard_dir).unwrap();
        fs::hard_link(&real_ini_host, &hard_ini).unwrap();
        record(&format!(r"{profile}\Hard\desktop.ini"), &sec);
        record(&real_ini_win, &sec);
        assert!(snapshots().is_empty());
        fs::remove_file(&hard_ini).unwrap();

        // 4. Shared read handle allows caching and validation.
        {
            let _shared = open_win_file(&real_ini_win, GENERIC_READ, FILE_SHARE_READ);
            record(&real_ini_win, &sec);
            let snaps = snapshots();
            assert_eq!(snaps.len(), 1);
            assert!(valid(&snaps));
        }

        // 5. Exclusive handle blocks both recording and validation of an existing snapshot.
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        {
            let _exclusive = open_win_file(&real_ini_win, GENERIC_READ, 0);
            assert!(!valid(&snaps));
            record(&real_ini_win, &sec);
            assert!(snapshots().is_empty());
        }

        // 6. Active writer handle blocks snapshot read (Slot::source denies concurrent writers).
        record(&real_ini_win, &sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        {
            let _writer = open_win_file(
                &real_ini_win,
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            );
            assert!(!valid(&snaps));
            record(&real_ini_win, &sec);
            assert!(snapshots().is_empty());
        }

        // 7. Exclusive byte-range lock blocks both recording and validation.
        record(&real_ini_win, &sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        {
            let holder = open_win_file(
                &real_ini_win,
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            );
            let mut ov = OVERLAPPED {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: null_mut(),
            };
            assert_eq!(
                unsafe {
                    LockFileEx(
                        holder.0,
                        LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                        0,
                        16,
                        0,
                        &mut ov,
                    )
                },
                TRUE
            );
            assert!(!valid(&snaps));
            record(&real_ini_win, &sec);
            assert!(snapshots().is_empty());
            assert_eq!(unsafe { UnlockFileEx(holder.0, 0, 16, 0, &mut ov) }, TRUE);
        }

        // 8. Adding a hard link after recording invalidates the existing snapshot.
        record(&real_ini_win, &sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        fs::hard_link(&real_ini_host, &hard_ini).unwrap();
        assert!(!valid(&snaps));
        assert!(snapshots().is_empty());
        fs::remove_file(&hard_ini).unwrap();
    }

    #[test]
    fn rejects_changed_deleted_replaced_files_and_supports_invalidate_variants() {
        let _reset = CacheReset::new();
        let (profile, mount) = mount_profile();

        let dir_win = format!(r"{profile}\Mutable");
        let ini_win = format!(r"{dir_win}\desktop.ini");
        let dir_host = mount.root.join("Mutable");
        let ini_host = dir_host.join("desktop.ini");
        let original = b"[.ShellClassInfo]\r\nInfoTip=AAAA\r\n";
        write_ini(&ini_host, original);
        let orig_sec = read_section_w(&ini_win);

        // 1. In-place modification (same length, restored mtime) is rejected.
        record(&ini_win, &orig_sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        let saved_ft = FILETIME::from_u64(snaps[0].modified);
        write_ini(&ini_host, b"[.ShellClassInfo]\r\nInfoTip=BBBB\r\n");
        {
            let h = open_win_file(
                &ini_win,
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            );
            assert_eq!(unsafe { SetFileTime(h.0, null(), null(), &saved_ft) }, TRUE);
        }
        assert!(!valid(&snaps));
        assert!(snapshots().is_empty());

        // 2. Replaced inode with identical bytes and restored mtime is rejected.
        write_ini(&ini_host, original);
        record(&ini_win, &orig_sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        let saved_ft = FILETIME::from_u64(snaps[0].modified);
        let backup = dir_host.join("backup.tmp");
        fs::rename(&ini_host, &backup).unwrap();
        write_ini(&ini_host, original);
        {
            let h = open_win_file(
                &ini_win,
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            );
            assert_eq!(unsafe { SetFileTime(h.0, null(), null(), &saved_ft) }, TRUE);
        }
        assert!(!valid(&snaps));
        assert!(snapshots().is_empty());
        fs::remove_file(&backup).unwrap();

        // 3. Replaced parent directory with identical desktop.ini is rejected.
        record(&ini_win, &orig_sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        let old_dir = mount.root.join("MutableOld");
        fs::rename(&dir_host, &old_dir).unwrap();
        write_ini(&ini_host, original);
        assert!(!valid(&snaps));
        assert!(snapshots().is_empty());
        fs::remove_dir_all(&old_dir).unwrap();

        // 4. Deleted file is rejected.
        record(&ini_win, &orig_sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        fs::remove_file(&ini_host).unwrap();
        assert!(!valid(&snaps));
        assert!(snapshots().is_empty());

        // 5. invalidate() matches case-insensitive, slash-normalized, and folder paths.
        write_ini(&ini_host, original);
        record(&ini_win, &orig_sec);
        invalidate(&ini_win.to_ascii_uppercase());
        assert!(snapshots().is_empty());

        record(&ini_win, &orig_sec);
        invalidate(&ini_win.replace('\\', "/"));
        assert!(snapshots().is_empty());

        record(&ini_win, &orig_sec);
        invalidate(&dir_win);
        assert!(snapshots().is_empty());
    }

    #[test]
    fn expires_after_60s_and_counter_0x2f_or_0x33_changes() {
        let _reset = CacheReset::new();
        let (profile, mount) = mount_profile();
        let ini_win = format!(r"{profile}\Expiry\desktop.ini");
        let ini_host = mount.root.join("Expiry").join("desktop.ini");
        write_ini(&ini_host, b"[.ShellClassInfo]\r\nInfoTip=TTL\r\n");
        let sec = read_section_w(&ini_win);

        // 1. Exact 60s boundary vs >60s and backwards FILETIME wrap.
        record(&ini_win, &sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        let e = &snaps[0];
        let c = (e.counter_2f, e.counter_33);
        assert!(!e.is_expired(
            e.recorded_at + TTL_DURATION,
            e.recorded_filetime + TTL_FILETIME_TICKS,
            c,
        ));
        assert!(e.is_expired(
            e.recorded_at + TTL_DURATION + Duration::from_nanos(1),
            e.recorded_filetime,
            c,
        ));
        assert!(e.is_expired(
            e.recorded_at,
            e.recorded_filetime + TTL_FILETIME_TICKS + 1,
            c,
        ));
        assert!(e.is_expired(
            e.recorded_at,
            e.recorded_filetime.wrapping_sub(1),
            c,
        ));

        // 2. Backdated cached entry is rejected by valid() and pruned by snapshots().
        let backdate_first = |ft_sub: u64, dur_sub: Option<Duration>| {
            let mut cache = lock_cache();
            let old = Arc::clone(&cache[0]);
            let expired = Arc::new(Entry {
                path: old.path.clone(),
                bytes: old.bytes.clone(),
                modified: old.modified,
                key: old.key.clone(),
                profile_root: old.profile_root.clone(),
                mount_root: old.mount_root.clone(),
                dir_chain: old.dir_chain.clone(),
                child_stamp: old.child_stamp,
                file_id: old.file_id,
                birth: old.birth,
                mtime: old.mtime,
                recorded_at: dur_sub
                    .and_then(|d| old.recorded_at.checked_sub(d))
                    .unwrap_or(old.recorded_at),
                recorded_filetime: old.recorded_filetime.saturating_sub(ft_sub),
                counter_2f: old.counter_2f,
                counter_33: old.counter_33,
            });
            cache[0] = expired;
        };
        backdate_first(TTL_FILETIME_TICKS + 1, None);
        let stale = { lock_cache().clone() };
        assert!(!valid(&stale));
        assert!(snapshots().is_empty());

        record(&ini_win, &sec);
        backdate_first(TTL_FILETIME_TICKS + 1, Some(TTL_DURATION + Duration::from_secs(1)));
        assert!(snapshots().is_empty());
        assert!(lock_cache().is_empty());

        // 3. Global counter 0x2f change expires the entry.
        record(&ini_win, &sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        {
            let _bump = CounterBump::increment(COUNTER_PROFILE_CACHE);
            assert!(!valid(&snaps));
            assert!(snapshots().is_empty());
        }

        // 4. Global counter 0x33 change expires the entry.
        record(&ini_win, &sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        {
            let _bump = CounterBump::increment(COUNTER_PROFILE_CACHE_MACHINE);
            assert!(!valid(&snaps));
            assert!(snapshots().is_empty());
        }

        // 5. Unrelated counter change leaves the entry valid.
        record(&ini_win, &sec);
        let snaps = snapshots();
        assert_eq!(snaps.len(), 1);
        {
            let _bump = CounterBump::increment(0x30);
            assert!(valid(&snaps));
            assert_eq!(snapshots().len(), 1);
        }
    }

    #[test]
    fn enforces_32_entry_limit_with_oldest_eviction() {
        let _reset = CacheReset::new();
        let (profile, mount) = mount_profile();

        let mut paths = Vec::new();
        for i in 0..35 {
            let dir = format!("Item{i:02}");
            let win = format!(r"{profile}\{dir}\desktop.ini");
            let host = mount.root.join(&dir).join("desktop.ini");
            let data = format!("[.ShellClassInfo]\r\nInfoTip=Entry{i:02}\r\n");
            write_ini(&host, data.as_bytes());
            let sec = read_section_w(&win);
            record(&win, &sec);
            paths.push(win);
        }

        let snaps = snapshots();
        assert_eq!(snaps.len(), MAX_ENTRIES);
        assert!(valid(&snaps));
        for evicted in &paths[..3] {
            assert!(!snaps.iter().any(|e| &e.path == evicted));
        }
        for retained in &paths[3..] {
            assert!(snaps.iter().any(|e| &e.path == retained));
        }

        // Refreshing an existing entry does not exceed MAX_ENTRIES and keeps it newest.
        let refresh = &paths[3];
        let sec = read_section_w(refresh);
        record(refresh, &sec);
        let extra = format!(r"{profile}\Extra35\desktop.ini");
        write_ini(
            &mount.root.join("Extra35").join("desktop.ini"),
            b"[.ShellClassInfo]\r\nInfoTip=Extra35\r\n",
        );
        record(&extra, &read_section_w(&extra));

        let after = snapshots();
        assert_eq!(after.len(), MAX_ENTRIES);
        assert!(after.iter().any(|e| &e.path == refresh));
        assert!(!after.iter().any(|e| &e.path == &paths[4]));
        assert!(after.iter().any(|e| e.path == extra));
    }
}
