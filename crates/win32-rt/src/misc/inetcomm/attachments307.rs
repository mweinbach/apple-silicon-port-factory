//! Verified retail Windows 10 x64 `inetcomm.dll` guest-local attachment save
//! and verb dispatch exports:
//! - `HrSaveAttachmentAs` (ord #41, RVA `0x8daa0..0x8dd88`)
//! - `HrDoAttachmentVerb` (ord #33, RVA `0x8d230..0x8d55a`)
//!
//! # Retail PE verification
//! Verified via read-only static disassembly (`xcrun llvm-objdump -p -d --no-show-raw-insn`)
//! against retail Windows 10 x64 `inetcomm.dll` (`ImageBase = 0x180000000`,
//! SHA-256 `37cf50cdc01788788ca21e803e86bca03fb115db7643b72977dde0c0ec99f451`)
//! and corroborated with Wine 12 `dlls/inetcomm/inetcomm.spec` and the existing
//! `ATTACHDATA` (`0x640` bytes) layout in `misc/inetcomm/retail.rs`:
//!
//! - `HRESULT WINAPI HrSaveAttachmentAs(HWND hwnd, IMimeMessage *pMsg, LPATTACHDATA lpAttach, BOOL fRestricted)`
//!   - Rejects null/unreadable `pMsg` or `lpAttach`, or unterminated/invalid
//!     `lpAttach->szFileName` with `E_INVALIDARG` (`0x80070057`).
//!   - Copies `lpAttach->szFileName` (`+0x410`, 260 WCHARs) as the initial file
//!     name, derives default extension (`PathFindExtensionW` past `.`), configures
//!     a 152-byte `OPENFILENAMEW` with `Flags = 0x880E` (`OFN_OVERWRITEPROMPT |
//!     OFN_HIDEREADONLY | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST |
//!     OFN_NOREADONLYRETURN`), and presents a genuine guest-local Save As dialog
//!     via `HrAthGetFileNameW(&ofn, FALSE)`.
//!   - Returns `HR_USER_CANCEL` (`0x8004100A`) on dialog cancel/failure or if
//!     the owner window becomes invalid during the modal dialog (zero headless
//!     auto-acceptance).
//!   - Narrowed strictly to new local guest files: rejects host root `Z:`,
//!     UNC/network paths, volume GUID / NT device paths, guest DOS redirects,
//!     mount escapes, network filesystems, symlinks, protected host paths, and
//!     preexisting files (atomic `O_CREAT | O_EXCL | O_NOFOLLOW`, no
//!     overwriting).
//!   - Saves MIME body attachments (`lpAttach->hAttach != NULL`) with retail
//!     HTML Mark-of-the-Web + BOM semantics, or file-backed attachments
//!     (`lpAttach->hAttach == NULL`, returning `0x80041055` if a valid local
//!     guest source file is missing) directly through a private pinned file
//!     descriptor.
//!   - When a guest-registered `CLSID_AttachmentServices` (`4125dd96-e03a-4103-8f70-e0597d803b9c`)
//!     is available via `CoCreateInstance`, runs the retail `IAttachmentExecute`
//!     (`73db1241-1e85-4581-8e4f-a81e1d0f8c57`) save sequence using checked
//!     single-read COM dispatch and a disposable copy of the private destination
//!     snapshot: `SetClientGuid(GUID_OE_CLIENT)` (slot 4), `SetClientTitle`
//!     (slot 3), `SetLocalPath` (slot 5), `SetSource(L"about:internet")` (slot 8
//!     when `fRestricted != 0`), and `Save()` (slot 11). On failure, rollback
//!     compares the live directory entry (`fstatat(..., AT_SYMLINK_NOFOLLOW)`)
//!     against the still-open private file descriptor identity before calling
//!     `unlinkat` to preserve replacements made during the callback.
//!     When `CLSID_AttachmentServices` is unregistered
//!     (`REGDB_E_CLASSNOTREG` / `CLASS_E_CLASSNOTAVAILABLE`), completes locally
//!     with `S_OK`.
//!
//! - `HRESULT WINAPI HrDoAttachmentVerb(HWND hwnd, ULONG uVerb, IMimeMessage *pMsg, LPATTACHDATA lpAttach, BOOL fRestricted, BOOL fUseAES)`
//!   - `uVerb == 3` (`AV_PROPERTIES`): returns `E_NOTIMPL` (`0x80004001`)
//!     immediately (before `lpAttach` check, matching retail `0x18008d282`).
//!   - Null/unreadable `lpAttach`: returns `E_INVALIDARG`.
//!   - `uVerb == 1` (`AV_SAVEAS`): delegates directly to
//!     `HrSaveAttachmentAs(hwnd, pMsg, lpAttach, fRestricted)`.
//!   - `uVerb == 0` (`AV_OPEN`) and `uVerb == 2` (`AV_PRINT`): honestly refused
//!     with `E_NOTIMPL` (strictly guest-local: zero host shell execution, zero
//!     host printing, zero uncleaned temporary files).
//!   - Unknown verbs (`> 3`): returns `E_INVALIDARG`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    retail::AttachData, HrAthGetFileNameW, BOOL, E_INVALIDARG, E_NOTIMPL, FALSE, HBODY, HRESULT,
    IID_IMimeBody, LPVOID, S_OK, ULONG,
};
use crate::com::{guid, Guid, IID_IStream};
use crate::kernel32::file::{guest_dos_target, reserve_file_share};
use crate::kernel32::memory;
use crate::misc::combase::interface::validate_function as validate_com_function;
use crate::misc::ole32::CoCreateInstance;
use crate::misc::shell32::PathFindExtensionW;
use crate::misc::shlwapi::{
    wine_complete::{local_drive, valid_component},
    PathIsContentTypeW,
};
use crate::path;
use crate::strings::to_wide_z;
use crate::teb::thread_id;
use crate::types::{E_FAIL, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HWND};
use crate::user32::{self, dialog, guest, message, misc, window, wm, LPARAM, LRESULT, MSG, WPARAM};
use std::cell::Cell;
use std::ffi::{c_void, CString, OsStr};
use std::fs::File;
use std::io::{Read, Write};
use std::mem::size_of;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::{AsFd, AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::ptr::{self, null, null_mut};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Verified retail constants, GUIDs & layouts
// ---------------------------------------------------------------------------

pub const HR_USER_CANCEL: HRESULT = 0x8004_100Au32 as i32;
pub const HR_ATTACH_FILE_NOT_FOUND: HRESULT = 0x8004_1055u32 as i32;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const HR_FILE_EXISTS: HRESULT = 0x8007_0050u32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLSCTX_INPROC_SERVER: u32 = 1;

const AV_OPEN: ULONG = 0;
const AV_SAVEAS: ULONG = 1;
const AV_PRINT: ULONG = 2;
const AV_PROPERTIES: ULONG = 3;

const MAX_PATH_WCHARS: usize = 260;
const MAX_DEF_EXT_WCHARS: usize = 64;
const MAX_SAVE_DIALOG_DEPTH: u32 = 8;
const MAX_ATTACH_BYTES: usize = 32 * 1024 * 1024;

const OFN_SIZE_MODERN: usize = 152;
const OFN_OFF_OWNER: usize = 0x08;
const OFN_OFF_FILTER: usize = 0x18;
const OFN_OFF_FILTER_INDEX: usize = 0x2C;
const OFN_OFF_FILE: usize = 0x30;
const OFN_OFF_MAXFILE: usize = 0x38;
const OFN_OFF_TITLE: usize = 0x58;
const OFN_OFF_FLAGS: usize = 0x60;
const OFN_OFF_DEFEXT: usize = 0x68;
const OFN_OFF_HOOK: usize = 0x78;

const OFN_ENABLEHOOK: u32 = 0x0000_0020;
/// Retail `0x18008dc2e`: `OFN_OVERWRITEPROMPT | OFN_HIDEREADONLY |
/// OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_NOREADONLYRETURN`.
const OFN_SAVE_ATTACH_FLAGS: u32 = 0x0000_880E;

const SW_SHOWNORMAL: i32 = 1;
const PM_REMOVE: u32 = 0x0001;

const CLSID_ATTACHMENT_SERVICES: Guid = guid("4125dd96-e03a-4103-8f70-e0597d803b9c");
const IID_IATTACHMENT_EXECUTE: Guid = guid("73db1241-1e85-4581-8e4f-a81e1d0f8c57");
const GUID_OE_CLIENT: Guid = guid("deeaa3ec-685f-46ae-8110-8d39a0556b78");

const MOTW_ASCII: &[u8] = b"<!-- saved from url=(0022)http://internet.e-mail -->\r\n";

// Verified COM vtable slots (`IMimeMessageTree`, `IMimeBody`, `IStream`,
// `IAttachmentExecute`).
const SLOT_UNKNOWN_RELEASE: usize = 2;
const SLOT_STREAM_READ: usize = 3;
const SLOT_MSG_BIND_TO_OBJECT: usize = 16;
const SLOT_BODY_GET_DATA: usize = 36;
const SLOT_AE_SET_CLIENT_TITLE: usize = 3;
const SLOT_AE_SET_CLIENT_GUID: usize = 4;
const SLOT_AE_SET_LOCAL_PATH: usize = 5;
const SLOT_AE_SET_SOURCE: usize = 8;
const SLOT_AE_SAVE: usize = 11;

unsafe fn capture_attachment(ptr: LPVOID) -> Option<AttachData> {
    let mut bytes = [0u8; size_of::<AttachData>()];
    if !guest::valid(ptr as usize, bytes.len(), false) {
        return None;
    }
    memory::read_guest_io_bytes(ptr.cast(), &mut bytes).ok()?;
    Some(bytes.as_ptr().cast::<AttachData>().read_unaligned())
}

thread_local! {
    static SAVE_DIALOG_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct DepthGuard;
impl Drop for DepthGuard {
    fn drop(&mut self) {
        SAVE_DIALOG_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct ComReleaseGuard(*mut c_void);
impl Drop for ComReleaseGuard {
    fn drop(&mut self) {
        let p = self.0;
        self.0 = null_mut();
        if !p.is_null() {
            unsafe {
                if let Ok(target) = resolve_checked_com_method(p, SLOT_UNKNOWN_RELEASE) {
                    let _ = crate::call_guest8(target, p as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Single-read checked COM dispatch
// ---------------------------------------------------------------------------

unsafe fn resolve_checked_com_method(obj: *mut c_void, slot: usize) -> Result<usize, HRESULT> {
    if obj.is_null() || !guest::valid(obj as usize, size_of::<usize>(), false) {
        return Err(E_POINTER);
    }
    let mut bytes = [0u8; size_of::<usize>()];
    memory::read_guest_io_bytes(obj.cast(), &mut bytes).map_err(|_| E_POINTER)?;
    let vtbl = usize::from_le_bytes(bytes) as *const usize;
    let vtbl_bytes = slot
        .checked_add(1)
        .and_then(|n| n.checked_mul(size_of::<usize>()))
        .ok_or(E_POINTER)?;
    if vtbl.is_null() || !guest::valid(vtbl as usize, vtbl_bytes, false) {
        return Err(E_POINTER);
    }
    if vtbl == super::msg_vtbl()
        && (slot >= 56 || !super::live_mime::<super::MimeMessageInner>(obj, vtbl))
    {
        return Err(E_INVALIDARG);
    }
    if vtbl == super::body_vtbl()
        && (slot >= 43 || !super::live_mime::<super::MimeBodyInner>(obj, vtbl))
    {
        return Err(E_INVALIDARG);
    }
    memory::read_guest_io_bytes(vtbl.wrapping_add(slot).cast(), &mut bytes).map_err(|_| E_POINTER)?;
    validate_com_function(usize::from_le_bytes(bytes))
}

unsafe fn checked_com_call(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    let target = match resolve_checked_com_method(obj, slot) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    crate::call_guest8(
        target,
        obj as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ) as HRESULT
}

// ---------------------------------------------------------------------------
// Strict local guest filesystem resolution & pinned-fd creation/rollback
// ---------------------------------------------------------------------------

struct LocalGuestPath {
    win_path: String,
    mount_host: PathBuf,
    dir_parts: Vec<String>,
    leaf: String,
}

fn is_local_mount_prefix(prefix: &str) -> bool {
    let b = prefix.as_bytes();
    b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && !b[0].eq_ignore_ascii_case(&b'Z')
        && b[1] == b':'
        && (b.len() == 2 || b[2] == b'\\')
}

/// Validates and parses an absolute local guest Windows file path (`X:\...\leaf`).
/// Rejects host root `Z:`, UNC/network paths, volume GUIDs, NT/DOS device paths,
/// environment expansions, alternate data streams, relative/traversal segments,
/// forward slashes, invalid/control/trailing-space-or-dot components, and guest
/// DOS device redirections.
fn parse_local_guest_path(raw: &str) -> Option<LocalGuestPath> {
    if raw.is_empty()
        || raw.encode_utf16().count() >= MAX_PATH_WCHARS
        || raw.starts_with(['\\', '/'])
        || raw.contains(['/', '%'])
        || path::is_unc_path(raw)
        || path::is_volume_guid_path(raw)
        || path::device_name(raw).is_some()
        || !local_drive(raw)
    {
        return None;
    }

    let tail = &raw[3..];
    if tail.is_empty() || tail.starts_with('\\') || tail.ends_with('\\') {
        return None;
    }
    for part in tail.split('\\') {
        if !valid_component(part) || part.ends_with([' ', '.']) {
            return None;
        }
    }

    // Reject guest DOS symlink / DefineDosDevice redirections (e.g. aliasing to Z: or UNC).
    if !guest_dos_target(raw.to_string()).eq_ignore_ascii_case(raw) {
        return None;
    }

    let mounts = path::list_mounts();
    let (mount_prefix, mount_host) = mounts.into_iter().find(|(p, _)| {
        raw.get(..p.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(p))
            && matches!(raw.as_bytes().get(p.len()), None | Some(b'\\'))
    })?;
    if !is_local_mount_prefix(&mount_prefix) {
        return None;
    }

    let rel = raw[mount_prefix.len()..].trim_start_matches('\\');
    if rel.is_empty() {
        return None;
    }
    let mut parts: Vec<String> = rel.split('\\').map(str::to_owned).collect();
    let leaf = parts.pop()?;
    if !valid_component(&leaf) || leaf.ends_with([' ', '.']) {
        return None;
    }

    Some(LocalGuestPath {
        win_path: raw.to_owned(),
        mount_host,
        dir_parts: parts,
        leaf,
    })
}

fn check_local_fs_fd(fd: i32) -> bool {
    #[cfg(target_vendor = "apple")]
    unsafe {
        let mut fs: libc::statfs = std::mem::zeroed();
        libc::fstatfs(fd, &mut fs) == 0 && (fs.f_flags & libc::MNT_LOCAL as u32) != 0
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = fd;
        true
    }
}

#[cfg(target_vendor = "apple")]
fn live_fd_path(fd: i32) -> Option<PathBuf> {
    unsafe {
        let mut buf = [0u8; libc::PATH_MAX as usize];
        if libc::fcntl(fd, libc::F_GETPATH, buf.as_mut_ptr()) != 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0)?;
        Some(PathBuf::from(OsStr::from_bytes(&buf[..end])))
    }
}

fn resolve_child_name(dir_path: &Path, wanted: &str) -> Result<Option<String>, HRESULT> {
    let rd = std::fs::read_dir(dir_path).map_err(|_| E_ACCESSDENIED)?;
    for entry in rd {
        let entry = entry.map_err(|_| E_ACCESSDENIED)?;
        let fname = entry.file_name();
        let Some(s) = fname.to_str() else {
            continue;
        };
        if s.eq_ignore_ascii_case(wanted) {
            if s.contains('/') || s.contains('\0') {
                return Err(E_ACCESSDENIED);
            }
            return Ok(Some(s.to_owned()));
        }
    }
    Ok(None)
}

fn open_local_mount_root(mount_host: &Path) -> Result<(File, PathBuf), HRESULT> {
    if !mount_host.is_absolute() || mount_host.parent().is_none() {
        return Err(E_ACCESSDENIED);
    }
    let root_meta = std::fs::symlink_metadata(mount_host).map_err(|_| E_ACCESSDENIED)?;
    if !root_meta.is_dir() {
        return Err(E_ACCESSDENIED);
    }
    if path::is_host_private_keystore_path(mount_host)
        || path::is_host_private_keystore_ancestor(mount_host)
    {
        return Err(E_ACCESSDENIED);
    }
    let canon_root = std::fs::canonicalize(mount_host).map_err(|_| E_ACCESSDENIED)?;
    if !canon_root.is_absolute()
        || canon_root.parent().is_none()
        || path::is_host_private_keystore_path(&canon_root)
        || path::is_host_private_keystore_ancestor(&canon_root)
    {
        return Err(E_ACCESSDENIED);
    }
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&canon_root)
        .map_err(|_| E_ACCESSDENIED)?;
    if !check_local_fs_fd(dir.as_raw_fd()) || path::is_protected_traversal_fd(dir.as_raw_fd()) {
        return Err(E_ACCESSDENIED);
    }
    #[cfg(target_vendor = "apple")]
    if live_fd_path(dir.as_raw_fd()).as_deref() != Some(canon_root.as_path()) {
        return Err(E_ACCESSDENIED);
    }
    Ok((dir, canon_root))
}

fn walk_local_guest_parent(
    parsed: &LocalGuestPath,
    missing_hr: HRESULT,
) -> Result<(File, PathBuf, (u64, u64), PathBuf), HRESULT> {
    let (mut cur_dir, canon_root) = open_local_mount_root(&parsed.mount_host)?;
    let mut cur_live = canon_root.clone();

    for part in &parsed.dir_parts {
        let mut name_c = CString::new(part.as_bytes()).map_err(|_| E_INVALIDARG)?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let mut stat_rc = unsafe {
            libc::fstatat(
                cur_dir.as_raw_fd(),
                name_c.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if stat_rc != 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::ENOENT {
                let Some(actual) = resolve_child_name(&cur_live, part)? else {
                    return Err(missing_hr);
                };
                name_c = CString::new(actual.as_bytes()).map_err(|_| E_ACCESSDENIED)?;
                stat_rc = unsafe {
                    libc::fstatat(
                        cur_dir.as_raw_fd(),
                        name_c.as_ptr(),
                        &mut st,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                };
            }
            if stat_rc != 0 {
                let err2 = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                return Err(if err2 == libc::ENOENT {
                    missing_hr
                } else {
                    E_ACCESSDENIED
                });
            }
        }
        // Explicitly reject symlinks and non-directories without following.
        if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
            return Err(E_ACCESSDENIED);
        }

        let fd = unsafe {
            libc::openat(
                cur_dir.as_raw_fd(),
                name_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return Err(if err == libc::ENOENT {
                missing_hr
            } else {
                E_ACCESSDENIED
            });
        }
        let next_dir = unsafe { File::from_raw_fd(fd) };
        if !check_local_fs_fd(next_dir.as_raw_fd())
            || path::is_protected_traversal_fd(next_dir.as_raw_fd())
        {
            return Err(E_ACCESSDENIED);
        }
        let next_live = {
            #[cfg(target_vendor = "apple")]
            {
                let live = live_fd_path(next_dir.as_raw_fd()).ok_or(E_ACCESSDENIED)?;
                if !live.starts_with(&canon_root) || live.parent() != Some(cur_live.as_path()) {
                    return Err(E_ACCESSDENIED);
                }
                live
            }
            #[cfg(not(target_vendor = "apple"))]
            {
                cur_live.join(OsStr::from_bytes(name_c.as_bytes()))
            }
        };
        if path::is_host_private_keystore_path(&next_live)
            || path::is_host_private_keystore_ancestor(&next_live)
        {
            return Err(E_ACCESSDENIED);
        }
        cur_dir = next_dir;
        cur_live = next_live;
    }

    let mapped = path::to_host(&parsed.win_path).ok_or(E_ACCESSDENIED)?;
    let mapped_parent = mapped.parent().ok_or(E_ACCESSDENIED)?;
    if std::fs::canonicalize(mapped_parent).ok().as_deref() != Some(cur_live.as_path()) {
        return Err(E_ACCESSDENIED);
    }

    let mut parent_st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(cur_dir.as_raw_fd(), &mut parent_st) } != 0
        || (parent_st.st_mode & libc::S_IFMT) != libc::S_IFDIR
    {
        return Err(E_ACCESSDENIED);
    }
    let parent_id = (parent_st.st_dev as u64, parent_st.st_ino as u64);
    Ok((cur_dir, cur_live, parent_id, canon_root))
}

fn read_local_guest_source(src_win: &str) -> Result<Vec<u8>, HRESULT> {
    let parsed = parse_local_guest_path(src_win).ok_or(E_ACCESSDENIED)?;
    let (parent_dir, parent_live, _parent_id, canon_root) =
        walk_local_guest_parent(&parsed, HR_ATTACH_FILE_NOT_FOUND)?;

    let mut leaf_c = CString::new(parsed.leaf.as_bytes()).map_err(|_| E_INVALIDARG)?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let mut stat_rc = unsafe {
        libc::fstatat(
            parent_dir.as_raw_fd(),
            leaf_c.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if stat_rc != 0 {
        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if err == libc::ENOENT {
            let Some(actual) = resolve_child_name(&parent_live, &parsed.leaf)? else {
                return Err(HR_ATTACH_FILE_NOT_FOUND);
            };
            leaf_c = CString::new(actual.as_bytes()).map_err(|_| E_ACCESSDENIED)?;
            stat_rc = unsafe {
                libc::fstatat(
                    parent_dir.as_raw_fd(),
                    leaf_c.as_ptr(),
                    &mut st,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
        }
        if stat_rc != 0 {
            let err2 = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return Err(if err2 == libc::ENOENT {
                HR_ATTACH_FILE_NOT_FOUND
            } else {
                E_ACCESSDENIED
            });
        }
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(E_ACCESSDENIED);
    }

    let fd = unsafe {
        libc::openat(
            parent_dir.as_raw_fd(),
            leaf_c.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return Err(if err == libc::ENOENT {
            HR_ATTACH_FILE_NOT_FOUND
        } else {
            E_ACCESSDENIED
        });
    }
    let mut file = unsafe { File::from_raw_fd(fd) };

    let mut open_st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(file.as_raw_fd(), &mut open_st) } != 0
        || (open_st.st_mode & libc::S_IFMT) != libc::S_IFREG
        || (open_st.st_dev, open_st.st_ino) != (st.st_dev, st.st_ino)
        || !check_local_fs_fd(file.as_raw_fd())
        || path::is_protected_fd(file.as_raw_fd())
    {
        return Err(E_ACCESSDENIED);
    }
    #[cfg(target_vendor = "apple")]
    {
        let live = live_fd_path(file.as_raw_fd()).ok_or(E_ACCESSDENIED)?;
        if !live.starts_with(&canon_root)
            || live.parent() != Some(parent_live.as_path())
            || path::is_host_private_keystore_path(&live)
        {
            return Err(E_ACCESSDENIED);
        }
    }
    #[cfg(not(target_vendor = "apple"))]
    let _ = &canon_root;

    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf).map_err(|_| E_FAIL)?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > MAX_ATTACH_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        out.try_reserve(n).map_err(|_| E_OUTOFMEMORY)?;
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Private descriptor-pinned new local guest file. Holds both the parent
/// directory fd and the newly created file fd open across COM callbacks so
/// rollback can compare `(st_dev, st_ino)` without inode reuse.
struct PinnedNewFile {
    parent_dir: File,
    parent_live: PathBuf,
    parent_id: (u64, u64),
    canon_root: PathBuf,
    leaf_cstr: CString,
    file: File,
    file_id: (u64, u64),
    win_path: String,
    win_path_z: Vec<u16>,
}

impl PinnedNewFile {
    fn create(dst_win: &str, data: &[u8]) -> Result<Self, HRESULT> {
        let parsed = parse_local_guest_path(dst_win).ok_or(E_ACCESSDENIED)?;
        let (parent_dir, parent_live, parent_id, canon_root) =
            walk_local_guest_parent(&parsed, E_FAIL)?;

        // Never overwrite or collide case-insensitively with any existing entry.
        if resolve_child_name(&parent_live, &parsed.leaf)?.is_some() {
            return Err(HR_FILE_EXISTS);
        }

        let candidate_host = parent_live.join(&parsed.leaf);
        if path::is_host_private_keystore_path(&candidate_host)
            || path::is_protected_host_open_for_write(&candidate_host)
            || path::is_protected_host_remove_or_rename(&candidate_host)
        {
            return Err(E_ACCESSDENIED);
        }

        let leaf_cstr = CString::new(parsed.leaf.as_bytes()).map_err(|_| E_INVALIDARG)?;
        let fd = unsafe {
            libc::openat(
                parent_dir.as_raw_fd(),
                leaf_cstr.as_ptr(),
                libc::O_RDWR
                    | libc::O_CREAT
                    | libc::O_EXCL
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC
                    | libc::O_NONBLOCK,
                0o600i32,
            )
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return Err(if err == libc::EEXIST {
                HR_FILE_EXISTS
            } else {
                E_ACCESSDENIED
            });
        }
        let file = unsafe { File::from_raw_fd(fd) };

        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(file.as_raw_fd(), &mut st) } != 0 {
            return Err(E_FAIL);
        }
        let file_id = (st.st_dev as u64, st.st_ino as u64);
        let win_path_z = to_wide_z(&parsed.win_path);
        let mut pinned = Self {
            parent_dir,
            parent_live,
            parent_id,
            canon_root,
            leaf_cstr,
            file,
            file_id,
            win_path: parsed.win_path,
            win_path_z,
        };

        let valid_new = (st.st_mode & libc::S_IFMT) == libc::S_IFREG
            && st.st_nlink == 1
            && check_local_fs_fd(pinned.file.as_raw_fd())
            && !path::is_protected_fd(pinned.file.as_raw_fd())
            && {
                #[cfg(target_vendor = "apple")]
                {
                    live_fd_path(pinned.file.as_raw_fd()).is_some_and(|live| {
                        live.starts_with(&pinned.canon_root)
                            && live.parent() == Some(pinned.parent_live.as_path())
                            && !path::is_host_private_keystore_path(&live)
                    })
                }
                #[cfg(not(target_vendor = "apple"))]
                {
                    true
                }
            };
        if !valid_new {
            pinned.rollback();
            return Err(E_ACCESSDENIED);
        }

        if pinned.file.write_all(data).is_err() || pinned.file.flush().is_err() {
            pinned.rollback();
            return Err(E_FAIL);
        }

        Ok(pinned)
    }

    /// Callback code can replace a destination even when it reports success.
    fn still_bound(&self) -> bool {
        if path::is_protected_fd(self.file.as_raw_fd())
            || !check_local_fs_fd(self.file.as_raw_fd())
            || path::is_protected_traversal_fd(self.parent_dir.as_raw_fd())
            || !check_local_fs_fd(self.parent_dir.as_raw_fd())
        {
            return false;
        }

        let mut open_st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(self.file.as_raw_fd(), &mut open_st) } != 0
            || (open_st.st_mode & libc::S_IFMT) != libc::S_IFREG
            || (open_st.st_dev as u64, open_st.st_ino as u64) != self.file_id
        {
            return false;
        }

        let mut parent_st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(self.parent_dir.as_raw_fd(), &mut parent_st) } != 0
            || (parent_st.st_mode & libc::S_IFMT) != libc::S_IFDIR
            || (parent_st.st_dev as u64, parent_st.st_ino as u64) != self.parent_id
        {
            return false;
        }

        #[cfg(target_vendor = "apple")]
        {
            let Some(cur_parent_live) = live_fd_path(self.parent_dir.as_raw_fd()) else {
                return false;
            };
            if cur_parent_live != self.parent_live
                || !cur_parent_live.starts_with(&self.canon_root)
                || path::is_host_private_keystore_path(&cur_parent_live)
                || path::is_protected_host_remove_or_rename(
                    &cur_parent_live.join(OsStr::from_bytes(self.leaf_cstr.as_bytes())),
                )
            {
                return false;
            }
        }

        let Some(recheck) = parse_local_guest_path(&self.win_path) else {
            return false;
        };
        if std::fs::canonicalize(&recheck.mount_host).ok().as_deref()
            != Some(self.canon_root.as_path())
        {
            return false;
        }
        let Some(recheck_host) = path::to_host(&recheck.win_path) else {
            return false;
        };
        if path::is_protected_host_remove_or_rename(&recheck_host) {
            return false;
        }

        let mut entry_st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::fstatat(
                self.parent_dir.as_raw_fd(),
                self.leaf_cstr.as_ptr(),
                &mut entry_st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return false;
        }
        if (entry_st.st_mode & libc::S_IFMT) != libc::S_IFREG
            || (entry_st.st_dev as u64, entry_st.st_ino as u64) != self.file_id
        {
            return false;
        }
        #[cfg(target_vendor = "apple")]
        if (entry_st.st_birthtime, entry_st.st_birthtime_nsec)
            != (open_st.st_birthtime, open_st.st_birthtime_nsec)
        {
            return false;
        }
        true
    }

    fn rollback(self) {
        // Deny concurrent guest delete/rename between the identity check and
        // unlink. Take this lease after the final COM callback, never across it.
        const DELETE: u32 = 0x0001_0000;
        const SHARE_READ_WRITE: u32 = 3;
        let Ok(_lease) = reserve_file_share(self.file.as_fd(), DELETE, SHARE_READ_WRITE) else {
            return;
        };
        if !self.still_bound() {
            return;
        }
        let _ = unsafe { libc::unlinkat(self.parent_dir.as_raw_fd(), self.leaf_cstr.as_ptr(), 0) };
    }
}

// ---------------------------------------------------------------------------
// MIME body reading & HTML Mark-of-the-Web formatting
// ---------------------------------------------------------------------------

fn wide_extension_slice(name: &[u16]) -> &[u16] {
    let mut last_dot = None;
    for (i, &u) in name.iter().enumerate() {
        if u == b'.' as u16 {
            last_dot = Some(i);
        } else if u == b'\\' as u16 || u == b'/' as u16 || u == b' ' as u16 {
            last_dot = None;
        }
    }
    match last_dot {
        Some(idx) => &name[idx..],
        None => &name[name.len()..],
    }
}

unsafe fn is_html_target_path(path_z: &[u16]) -> bool {
    let text_html = to_wide_z("text/html");
    if PathIsContentTypeW(path_z.as_ptr(), text_html.as_ptr()) != FALSE {
        return true;
    }
    let without_nul = path_z.strip_suffix(&[0]).unwrap_or(path_z);
    let ext = wide_extension_slice(without_nul);
    let ext_ascii: Option<String> = ext
        .iter()
        .map(|&u| {
            u8::try_from(u)
                .ok()
                .map(|b| (b as char).to_ascii_lowercase())
        })
        .collect();
    matches!(ext_ascii.as_deref(), Some(".htm" | ".html"))
}

unsafe fn read_mime_body_bytes(
    p_msg: LPVOID,
    h_attach: HBODY,
    dst_path_z: &[u16],
) -> Result<Vec<u8>, HRESULT> {
    if resolve_checked_com_method(p_msg, SLOT_MSG_BIND_TO_OBJECT).is_err() {
        return Err(E_INVALIDARG);
    }

    let iid_stream = IID_IStream;
    let mut p_src: LPVOID = null_mut();
    let mut hr = checked_com_call(
        p_msg,
        SLOT_MSG_BIND_TO_OBJECT,
        &[
            h_attach as u64,
            &iid_stream as *const Guid as u64,
            &mut p_src as *mut LPVOID as u64,
        ],
    );
    if hr == E_NOINTERFACE || p_src.is_null() {
        let iid_body = IID_IMimeBody;
        let mut p_body: LPVOID = null_mut();
        let hr_body = checked_com_call(
            p_msg,
            SLOT_MSG_BIND_TO_OBJECT,
            &[
                h_attach as u64,
                &iid_body as *const Guid as u64,
                &mut p_body as *mut LPVOID as u64,
            ],
        );
        if hr_body >= 0 && !p_body.is_null() {
            let _body_guard = ComReleaseGuard(p_body);
            // IMimeBody::GetData (slot 36), IET_BINARY = 0.
            hr = checked_com_call(
                p_body,
                SLOT_BODY_GET_DATA,
                &[0u64, &mut p_src as *mut LPVOID as u64],
            );
        } else if hr >= 0 {
            hr = hr_body;
        }
    }
    if hr < 0 || p_src.is_null() {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    let _src_guard = ComReleaseGuard(p_src);
    if resolve_checked_com_method(p_src, SLOT_STREAM_READ).is_err() {
        return Err(E_INVALIDARG);
    }

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let hr_rd = checked_com_call(
            p_src,
            SLOT_STREAM_READ,
            &[
                chunk.as_mut_ptr() as u64,
                chunk.len() as u64,
                &mut read as *mut u32 as u64,
            ],
        );
        if hr_rd < 0 {
            return Err(hr_rd);
        }
        let n = read as usize;
        if n > chunk.len() {
            return Err(E_FAIL);
        }
        if n == 0 {
            break;
        }
        if raw.len().saturating_add(n) > MAX_ATTACH_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        raw.try_reserve(n).map_err(|_| E_OUTOFMEMORY)?;
        raw.extend_from_slice(&chunk[..n]);
    }

    if !is_html_target_path(dst_path_z) {
        return Ok(raw);
    }

    // Retail HTML Mark-of-the-Web preserving UTF-16 LE or UTF-8 BOM.
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let total = raw.len().saturating_add(MOTW_ASCII.len() * 2);
        if total > MAX_ATTACH_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        let mut out = Vec::new();
        out.try_reserve(total).map_err(|_| E_OUTOFMEMORY)?;
        out.extend_from_slice(&[0xFF, 0xFE]);
        for &b in MOTW_ASCII {
            out.push(b);
            out.push(0);
        }
        out.extend_from_slice(&raw[2..]);
        Ok(out)
    } else if raw.len() >= 3 && raw[..3] == [0xEF, 0xBB, 0xBF] {
        let total = raw.len().saturating_add(MOTW_ASCII.len());
        if total > MAX_ATTACH_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        let mut out = Vec::new();
        out.try_reserve(total).map_err(|_| E_OUTOFMEMORY)?;
        out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        out.extend_from_slice(MOTW_ASCII);
        out.extend_from_slice(&raw[3..]);
        Ok(out)
    } else {
        let total = raw.len().saturating_add(MOTW_ASCII.len());
        if total > MAX_ATTACH_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        let mut out = Vec::new();
        out.try_reserve(total).map_err(|_| E_OUTOFMEMORY)?;
        out.extend_from_slice(MOTW_ASCII);
        out.extend_from_slice(&raw);
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Dialog & IAttachmentExecute helpers
// ---------------------------------------------------------------------------

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

fn capture_valid_owner(hwnd: HWND) -> Result<Option<Arc<window::Window>>, HRESULT> {
    if hwnd.is_null() {
        return Ok(None);
    }
    let Some(w) = window::get(hwnd as usize) else {
        return Err(HR_USER_CANCEL);
    };
    if w.tid != thread_id() {
        return Err(HR_USER_CANCEL);
    }
    Ok(Some(w))
}

fn revalidate_owner(hwnd: HWND, original: &Option<Arc<window::Window>>) -> bool {
    let Some(orig) = original else {
        return true;
    };
    window::get(hwnd as usize)
        .is_some_and(|cur| Arc::ptr_eq(&cur, orig) && cur.tid == thread_id())
}

fn is_valid_def_ext(units: &[u16]) -> bool {
    if units.is_empty() || units.len() > MAX_DEF_EXT_WCHARS {
        return false;
    }
    units.iter().all(|&u| {
        u >= 0x20
            && !matches!(
                u,
                0x2E | 0x5C | 0x2F | 0x3A | 0x2A | 0x3F | 0x22 | 0x3C | 0x3E | 0x7C
            )
    })
}

/// Bridges a guest Win32 hook driver (e.g., `WH_CALLWNDPROC`) onto the real
/// `comdlg32::GetSaveFileNameW` dialog in headless sessions without ever
/// auto-accepting. On `WM_INITDIALOG` (after `comdlg32` has populated all
/// controls), shows the dialog so `WM_SHOWWINDOW` / `WM_WINDOWPOSCHANGED`
/// notify the guest hook with populated controls, then drains messages posted
/// by that hook until the dialog ends or the queue is empty. If the guest hook
/// does not end the dialog, `comdlg32` closes it cleanly with
/// `CDERR_DIALOGFAILURE` instead of blocking.
unsafe extern "win64" fn headless_save_dialog_bridge(
    hdlg: HWND,
    msg: u32,
    _wp: WPARAM,
    _lp: LPARAM,
) -> LRESULT {
    if msg != wm::INITDIALOG || hdlg.is_null() {
        return 0;
    }
    window::ShowWindow(hdlg, SW_SHOWNORMAL);
    let mut qmsg = MSG::default();
    for _ in 0..64 {
        if !window::exists(hdlg as usize) || window::IsWindowVisible(hdlg) == FALSE {
            break;
        }
        if message::PeekMessageW(&mut qmsg, null_mut(), 0, 0, PM_REMOVE) == FALSE {
            break;
        }
        if qmsg.message == wm::QUIT {
            message::PostQuitMessage(qmsg.wparam as i32);
            break;
        }
        if dialog::IsDialogMessageW(hdlg, &mut qmsg) == FALSE {
            message::TranslateMessage(&qmsg);
            message::DispatchMessageW(&qmsg);
        }
    }
    1
}

/// Executes the retail `IAttachmentExecute::Save` post-save step when a guest
/// COM server is registered for `CLSID_AttachmentServices`. Passes fresh
/// disposable argument buffers (never the caller's private destination
/// snapshot) and validates every COM slot in a single read before dispatch.
/// Rollback on failure is performed by the caller via `PinnedNewFile::rollback`.
unsafe fn run_attachment_execute_save(dst_snapshot_z: &[u16], restricted: bool) -> HRESULT {
    let clsid = CLSID_ATTACHMENT_SERVICES;
    let iid = IID_IATTACHMENT_EXECUTE;
    let mut p_ae: *mut c_void = null_mut();
    let hr_co = CoCreateInstance(
        (&clsid as *const Guid).cast::<u8>(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        (&iid as *const Guid).cast::<u8>(),
        &mut p_ae,
    );
    if hr_co == REGDB_E_CLASSNOTREG || hr_co == CLASS_E_CLASSNOTAVAILABLE {
        return S_OK;
    }
    if hr_co < 0 {
        return hr_co;
    }
    if p_ae.is_null() {
        return E_FAIL;
    }
    let _ae_guard = ComReleaseGuard(p_ae);

    let oe_client = GUID_OE_CLIENT;
    let hr_guid = checked_com_call(
        p_ae,
        SLOT_AE_SET_CLIENT_GUID,
        &[&oe_client as *const Guid as u64],
    );
    if hr_guid < 0 {
        return hr_guid;
    }

    let client_title = to_wide_z("Internet Mail and News");
    let hr_title = checked_com_call(
        p_ae,
        SLOT_AE_SET_CLIENT_TITLE,
        &[client_title.as_ptr() as u64],
    );
    if hr_title < 0 {
        return E_FAIL;
    }

    // Hand a disposable copy to the guest COM callback; never reuse it afterwards.
    let cb_path_z = dst_snapshot_z.to_vec();
    let hr_path = checked_com_call(p_ae, SLOT_AE_SET_LOCAL_PATH, &[cb_path_z.as_ptr() as u64]);
    if hr_path < 0 {
        return hr_path;
    }

    if restricted {
        let source = to_wide_z("about:internet");
        let target = match resolve_checked_com_method(p_ae, SLOT_AE_SET_SOURCE) {
            Ok(t) => t,
            Err(hr) => return hr,
        };
        let _ = crate::call_guest8(target, p_ae as u64, source.as_ptr() as u64, 0, 0, 0, 0, 0, 0);
    }

    checked_com_call(p_ae, SLOT_AE_SAVE, &[])
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

/// Retail `HrSaveAttachmentAs` (ord #41, RVA `0x8daa0`).
///
/// Opens a real guest-local Save As dialog seeded with `lpAttach->szFileName`
/// and `LAST_OPEN_DIR`, saves either the MIME body part or file-backed
/// attachment into a strictly new local guest file pinned by private file
/// descriptor, and runs any guest-registered `IAttachmentExecute::Save()`
/// validation with identity-checked rollback on failure.
pub unsafe extern "win64" fn HrSaveAttachmentAs(
    hwnd: HWND,
    p_msg: LPVOID,
    p_attach: LPVOID,
    f_restricted: BOOL,
) -> HRESULT {
    if p_msg.is_null() {
        return E_INVALIDARG;
    }
    let Some(attach) = capture_attachment(p_attach) else {
        return E_INVALIDARG;
    };
    let owner_before = match capture_valid_owner(hwnd) {
        Ok(o) => o,
        Err(hr) => return hr,
    };

    let depth = SAVE_DIALOG_DEPTH.with(|d| d.get());
    if depth >= MAX_SAVE_DIALOG_DEPTH {
        return E_FAIL;
    }
    SAVE_DIALOG_DEPTH.with(|d| d.set(depth + 1));
    let _depth_guard = DepthGuard;

    let Some(src_len) = attach.sz_file_name.iter().position(|&u| u == 0) else {
        return E_INVALIDARG;
    };
    let Ok(src_str) = String::from_utf16(&attach.sz_file_name[..src_len]) else {
        return E_INVALIDARG;
    };

    if !attach.h_attach.is_null() {
        if resolve_checked_com_method(p_msg, SLOT_MSG_BIND_TO_OBJECT).is_err() {
            return E_INVALIDARG;
        }
    } else if !src_str.is_empty() && parse_local_guest_path(&src_str).is_none() {
        return E_ACCESSDENIED;
    }

    let mut src_file_z = [0u16; MAX_PATH_WCHARS];
    src_file_z[..src_len].copy_from_slice(&attach.sz_file_name[..src_len]);
    src_file_z[src_len] = 0;

    let mut dst_file_buf = src_file_z;

    // Derive default extension from lpAttach->szFileName (past leading '.').
    let mut def_ext_z: Vec<u16> = Vec::new();
    let ext_ptr = PathFindExtensionW(src_file_z.as_ptr());
    if !ext_ptr.is_null() && ptr::read_unaligned(ext_ptr) != 0 {
        let after_dot = ext_ptr.add(1);
        let mut ext_units = Vec::new();
        for i in 0..=MAX_DEF_EXT_WCHARS {
            let u = ptr::read_unaligned(after_dot.add(i));
            if u == 0 {
                break;
            }
            ext_units.push(u);
        }
        if is_valid_def_ext(&ext_units) {
            ext_units.push(0);
            def_ext_z = ext_units;
        }
    }

    // Retail resource 0x494 ("All Files (*.*)\0*.*\0\0") and 0x493 ("Save Attachment As").
    let mut filter_w: Vec<u16> = "All Files (*.*)".encode_utf16().collect();
    filter_w.push(0);
    filter_w.extend("*.*".encode_utf16());
    filter_w.push(0);
    filter_w.push(0);
    let title_w = to_wide_z("Save Attachment As");

    let mut ofn = [0u8; OFN_SIZE_MODERN];
    let mut flags = OFN_SAVE_ATTACH_FLAGS;
    let use_headless_bridge = !interactive() && misc::has_modal_driver();
    let hook_proc = if use_headless_bridge {
        flags |= OFN_ENABLEHOOK;
        user32::register_typed_host_wndproc(headless_save_dialog_bridge)
    } else {
        0
    };

    ptr::write_unaligned(ofn.as_mut_ptr() as *mut u32, OFN_SIZE_MODERN as u32);
    ptr::write_unaligned(ofn.as_mut_ptr().add(OFN_OFF_OWNER) as *mut HWND, hwnd);
    ptr::write_unaligned(
        ofn.as_mut_ptr().add(OFN_OFF_FILTER) as *mut *const u16,
        filter_w.as_ptr(),
    );
    ptr::write_unaligned(ofn.as_mut_ptr().add(OFN_OFF_FILTER_INDEX) as *mut u32, 1u32);
    ptr::write_unaligned(
        ofn.as_mut_ptr().add(OFN_OFF_FILE) as *mut *mut u16,
        dst_file_buf.as_mut_ptr(),
    );
    ptr::write_unaligned(
        ofn.as_mut_ptr().add(OFN_OFF_MAXFILE) as *mut u32,
        MAX_PATH_WCHARS as u32,
    );
    ptr::write_unaligned(
        ofn.as_mut_ptr().add(OFN_OFF_TITLE) as *mut *const u16,
        title_w.as_ptr(),
    );
    ptr::write_unaligned(ofn.as_mut_ptr().add(OFN_OFF_FLAGS) as *mut u32, flags);
    if !def_ext_z.is_empty() {
        ptr::write_unaligned(
            ofn.as_mut_ptr().add(OFN_OFF_DEFEXT) as *mut *const u16,
            def_ext_z.as_ptr(),
        );
    } else {
        ptr::write_unaligned(
            ofn.as_mut_ptr().add(OFN_OFF_DEFEXT) as *mut *const u16,
            null(),
        );
    }
    if hook_proc != 0 {
        ptr::write_unaligned(ofn.as_mut_ptr().add(OFN_OFF_HOOK) as *mut usize, hook_proc);
    }

    if HrAthGetFileNameW(ofn.as_mut_ptr(), FALSE) != S_OK {
        return HR_USER_CANCEL;
    }

    // Revalidate the owner HWND after the modal dialog returns.
    if !revalidate_owner(hwnd, &owner_before) {
        return HR_USER_CANCEL;
    }

    // Reject unterminated/invalid destination paths and snapshot into private
    // immutable storage detached from the OPENFILENAME buffer.
    let Some(dst_len) = dst_file_buf.iter().position(|&u| u == 0) else {
        return E_INVALIDARG;
    };
    if dst_len == 0 {
        return HR_USER_CANCEL;
    }
    let Ok(dst_win) = String::from_utf16(&dst_file_buf[..dst_len]) else {
        return E_INVALIDARG;
    };
    if parse_local_guest_path(&dst_win).is_none() {
        return E_ACCESSDENIED;
    }
    let dst_snapshot_z = to_wide_z(&dst_win);

    let payload = if attach.h_attach.is_null() {
        if src_str.is_empty() {
            return HR_ATTACH_FILE_NOT_FOUND;
        }
        match read_local_guest_source(&src_str) {
            Ok(bytes) => bytes,
            Err(hr) => return hr,
        }
    } else {
        match read_mime_body_bytes(p_msg, attach.h_attach, &dst_snapshot_z) {
            Ok(bytes) => bytes,
            Err(hr) => return hr,
        }
    };

    if !revalidate_owner(hwnd, &owner_before) {
        return HR_USER_CANCEL;
    }
    let pinned = match PinnedNewFile::create(&dst_win, &payload) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let hr_ae = run_attachment_execute_save(&pinned.win_path_z, f_restricted != FALSE);
    if hr_ae < 0 {
        pinned.rollback();
    } else if !revalidate_owner(hwnd, &owner_before) {
        pinned.rollback();
        return HR_USER_CANCEL;
    } else if !pinned.still_bound() {
        return E_ACCESSDENIED;
    }
    hr_ae
}

/// Retail `HrDoAttachmentVerb` (ord #33, RVA `0x8d230`).
///
/// Dispatches `AV_SAVEAS (1)` to [`HrSaveAttachmentAs`] for genuine guest-local
/// saving via the real Save As dialog, returns retail `E_NOTIMPL` for
/// `AV_PROPERTIES (3)`, and honestly refuses `AV_OPEN (0)` and `AV_PRINT (2)`
/// with `E_NOTIMPL` (no host shell execution or printing).
pub unsafe extern "win64" fn HrDoAttachmentVerb(
    hwnd: HWND,
    u_verb: ULONG,
    p_msg: LPVOID,
    p_attach: LPVOID,
    f_restricted: BOOL,
    _f_use_aes: BOOL,
) -> HRESULT {
    if u_verb == AV_PROPERTIES {
        return E_NOTIMPL;
    }
    if p_attach.is_null() || !guest::valid(p_attach as usize, size_of::<AttachData>(), false) {
        return E_INVALIDARG;
    }
    match u_verb {
        AV_SAVEAS => HrSaveAttachmentAs(hwnd, p_msg, p_attach, f_restricted),
        AV_OPEN | AV_PRINT => {
            let Some(attach) = capture_attachment(p_attach) else {
                return E_INVALIDARG;
            };
            if !attach.h_attach.is_null() && p_msg.is_null() {
                return E_INVALIDARG;
            }
            E_NOTIMPL
        }
        _ => E_INVALIDARG,
    }
}

// ---------------------------------------------------------------------------
// Native unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use crate::types::TRUE;
    use super::super::{
        HrAttachDataFromBodyPart, HrAttachDataFromFile, HrFreeAttachData,
        HrGetLastOpenFileDirectoryW, MimeOleCreateMessage, MimeOleCreateVirtualStream,
    };
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw, IID_IClassFactory, IID_IUnknown};
    use crate::kernel32::file::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::misc::comdlg32::CommDlgExtendedError;
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use crate::strings::from_wide;
    use crate::user32::misc::{
        CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT,
    };
    use crate::user32::{ws, TEST_SERIAL};
    use std::cell::RefCell;
    use std::mem::offset_of;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};

    const IDOK: i32 = 1;
    const IDCANCEL: i32 = 2;
    const EDT1: i32 = 0x0480;
    const STC1: i32 = 0x0440;
    const CDERR_DIALOGFAILURE: u32 = 0xFFFF;

    #[derive(Clone)]
    enum HookAction {
        AcceptPath(String),
        DestroyOwnerAndAccept(String),
        CancelButton,
        CloseWindow,
        DoNothing,
    }

    struct HookPlan {
        action: HookAction,
        owner_to_check: HWND,
        fired: bool,
        captured_caption: String,
        captured_edit: String,
        captured_dir: String,
        owner_disabled: bool,
    }

    impl HookPlan {
        fn new(action: HookAction, owner_to_check: HWND) -> Self {
            Self {
                action,
                owner_to_check,
                fired: false,
                captured_caption: String::new(),
                captured_edit: String::new(),
                captured_dir: String::new(),
                owner_disabled: false,
            }
        }
    }

    thread_local! {
        static TEST_HOOK: RefCell<Option<HookPlan>> = const { RefCell::new(None) };
    }

    struct LastOpenDirGuard;
    impl Drop for LastOpenDirGuard {
        fn drop(&mut self) {
            super::super::retail::set_last_open_dir(Vec::new());
        }
    }

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_isolated_outside_dir(tag: &str) -> TempDirGuard {
        static SEQ: AtomicU32 = AtomicU32::new(1);
        loop {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "pf-attach307-{tag}-{}-{n}",
                std::process::id()
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return TempDirGuard(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("failed to create isolated temp dir: {e}"),
            }
        }
    }

    unsafe fn read_hwnd_text(hwnd: HWND) -> String {
        let mut buf = [0u16; 512];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..(n as usize).min(buf.len() - 1)])
    }

    unsafe fn read_dlg_text(hdlg: HWND, id: i32) -> String {
        let mut buf = [0u16; 512];
        let n = dialog::GetDlgItemTextW(hdlg, id, buf.as_mut_ptr(), buf.len() as i32) as usize;
        String::from_utf16_lossy(&buf[..n.min(buf.len() - 1)])
    }

    unsafe extern "win64" fn test_save_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = ptr::read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::WINDOWPOSCHANGED && window::IsWindowVisible(cwp.hwnd as HWND) != FALSE {
                let hdlg = cwp.hwnd as HWND;
                if !dialog::GetDlgItem(hdlg, EDT1).is_null() && !dialog::GetDlgItem(hdlg, IDOK).is_null() {
                    let action_and_owner = TEST_HOOK.with(|slot| {
                        let mut guard = slot.borrow_mut();
                        let plan = guard.as_mut()?;
                        if plan.fired {
                            return None;
                        }
                        plan.fired = true;
                        plan.captured_caption = read_hwnd_text(hdlg);
                        plan.captured_edit = read_dlg_text(hdlg, EDT1);
                        plan.captured_dir = read_dlg_text(hdlg, STC1);
                        plan.owner_disabled = !plan.owner_to_check.is_null()
                            && window::IsWindowEnabled(plan.owner_to_check) == FALSE;
                        Some((plan.action.clone(), plan.owner_to_check))
                    });
                    if let Some((act, owner_hwnd)) = action_and_owner {
                        match act {
                            HookAction::AcceptPath(target) => {
                                let wide = to_wide_z(&target);
                                dialog::SetDlgItemTextW(hdlg, EDT1, wide.as_ptr());
                                let ok_btn = dialog::GetDlgItem(hdlg, IDOK);
                                message::PostMessageW(ok_btn, wm::BM_CLICK, 0, 0);
                            }
                            HookAction::DestroyOwnerAndAccept(target) => {
                                if !owner_hwnd.is_null() {
                                    let _ = window::DestroyWindow(owner_hwnd);
                                }
                                let wide = to_wide_z(&target);
                                dialog::SetDlgItemTextW(hdlg, EDT1, wide.as_ptr());
                                let ok_btn = dialog::GetDlgItem(hdlg, IDOK);
                                message::PostMessageW(ok_btn, wm::BM_CLICK, 0, 0);
                            }
                            HookAction::CancelButton => {
                                let cancel_btn = dialog::GetDlgItem(hdlg, IDCANCEL);
                                message::PostMessageW(cancel_btn, wm::BM_CLICK, 0, 0);
                            }
                            HookAction::CloseWindow => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                            }
                            HookAction::DoNothing => {}
                        }
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe fn with_save_hook<R>(plan: HookPlan, f: impl FnOnce() -> R) -> (R, HookPlan) {
        TEST_HOOK.with(|slot| *slot.borrow_mut() = Some(plan));
        let ptr = test_save_hook as *const () as usize;
        crate::register_native_va(ptr as u64, ptr);
        let hhk = SetWindowsHookExW(misc::WH_CALLWNDPROC, ptr, null_mut(), GetCurrentThreadId());
        assert_ne!(hhk, 0);
        let result = f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        let captured = TEST_HOOK.with(|slot| slot.borrow_mut().take().unwrap());
        (result, captured)
    }

    unsafe fn create_owner_window() -> HWND {
        let cls = to_wide_z("Static");
        let title = to_wide_z("AttachOwner");
        let h = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            ws::POPUP,
            0,
            0,
            120,
            40,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        h
    }

    unsafe fn build_mime_message(raw_rfc822: &[u8]) -> (LPVOID, HBODY) {
        let mut msg: LPVOID = null_mut();
        let mut vstm: LPVOID = null_mut();
        assert_eq!(MimeOleCreateMessage(null_mut(), &mut msg), S_OK);
        assert_eq!(MimeOleCreateVirtualStream(&mut vstm), S_OK);
        let mut written = 0u32;
        assert_eq!(
            com_call_slot_raw(
                vstm,
                4,
                &[
                    raw_rfc822.as_ptr() as u64,
                    raw_rfc822.len() as u64,
                    &mut written as *mut u32 as u64,
                ],
            )
            .unwrap() as HRESULT,
            S_OK
        );
        let mut new_pos = 0u64;
        assert_eq!(
            com_call_slot_raw(vstm, 5, &[0u64, 0u64, &mut new_pos as *mut u64 as u64]).unwrap()
                as HRESULT,
            S_OK
        );
        // IPersistStreamInit::Load is slot 5 on IMimeMessage.
        assert_eq!(
            com_call_slot_raw(msg, 5, &[vstm as u64]).unwrap() as HRESULT,
            S_OK
        );
        let _ = com_call_release(vstm);
        let mut h_root: HBODY = null_mut();
        // IMimeMessageTree::GetBody(IBL_ROOT=0, NULL, &h_root) is slot 19.
        assert_eq!(
            com_call_slot_raw(msg, 19, &[0u64, 0u64, &mut h_root as *mut HBODY as u64]).unwrap()
                as HRESULT,
            S_OK
        );
        assert!(!h_root.is_null());
        (msg, h_root)
    }

    #[test]
    fn abi_validation_and_headless_refusal() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _mount = path::tests::temp_mount(r"Q:\");
        let _last_dir_guard = LastOpenDirGuard;
        super::super::retail::set_last_open_dir(to_wide_z(r"Q:\").into_iter().take(3).collect());

        let _: unsafe extern "win64" fn(HWND, LPVOID, LPVOID, BOOL) -> HRESULT =
            HrSaveAttachmentAs;
        let _: unsafe extern "win64" fn(HWND, ULONG, LPVOID, LPVOID, BOOL, BOOL) -> HRESULT =
            HrDoAttachmentVerb;

        assert_eq!(size_of::<AttachData>(), 0x640);
        assert_eq!(offset_of!(AttachData, sz_file_name), 0x410);
        assert_eq!(offset_of!(AttachData, h_attach), 0x630);
        assert_eq!(offset_of!(AttachData, f_safe), 0x638);
        assert!(!crate::macos::active());

        unsafe {
            let mut attach: AttachData = std::mem::zeroed();
            let fake_msg = 0x1000usize as LPVOID;

            // Negative argument checks.
            assert_eq!(
                HrSaveAttachmentAs(null_mut(), null_mut(), &mut attach as *mut AttachData as LPVOID, FALSE),
                E_INVALIDARG
            );
            assert_eq!(
                HrSaveAttachmentAs(null_mut(), fake_msg, null_mut(), FALSE),
                E_INVALIDARG
            );
            assert_eq!(
                HrSaveAttachmentAs(null_mut(), fake_msg, 0x1234usize as LPVOID, FALSE),
                E_INVALIDARG
            );
            assert_eq!(
                HrSaveAttachmentAs(
                    0xDEAD_BEEFusize as HWND,
                    fake_msg,
                    &mut attach as *mut AttachData as LPVOID,
                    FALSE
                ),
                HR_USER_CANCEL
            );

            // Unterminated sz_file_name must be rejected with E_INVALIDARG.
            let mut unterminated: AttachData = std::mem::zeroed();
            unterminated.sz_file_name.fill(b'a' as u16);
            assert_eq!(
                HrSaveAttachmentAs(
                    null_mut(),
                    fake_msg,
                    &mut unterminated as *mut AttachData as LPVOID,
                    FALSE
                ),
                E_INVALIDARG
            );

            // Invalid COM pMsg with non-null hAttach must fail checked COM validation.
            let mut bad_body_attach: AttachData = std::mem::zeroed();
            bad_body_attach.h_attach = 0x1usize as HBODY;
            assert_eq!(
                HrSaveAttachmentAs(
                    null_mut(),
                    fake_msg,
                    &mut bad_body_attach as *mut AttachData as LPVOID,
                    FALSE
                ),
                E_INVALIDARG
            );

            // HrDoAttachmentVerb ABI & honest host-verb refusal.
            assert_eq!(
                HrDoAttachmentVerb(null_mut(), AV_PROPERTIES, null_mut(), null_mut(), FALSE, FALSE),
                E_NOTIMPL
            );
            assert_eq!(
                HrDoAttachmentVerb(null_mut(), AV_SAVEAS, fake_msg, null_mut(), FALSE, FALSE),
                E_INVALIDARG
            );
            assert_eq!(
                HrDoAttachmentVerb(null_mut(), AV_OPEN, fake_msg, 0x1234usize as LPVOID, FALSE, FALSE),
                E_INVALIDARG
            );
            assert_eq!(
                HrDoAttachmentVerb(
                    null_mut(),
                    AV_OPEN,
                    fake_msg,
                    &mut attach as *mut AttachData as LPVOID,
                    TRUE,
                    TRUE
                ),
                E_NOTIMPL
            );
            assert_eq!(
                HrDoAttachmentVerb(
                    null_mut(),
                    AV_PRINT,
                    fake_msg,
                    &mut attach as *mut AttachData as LPVOID,
                    FALSE,
                    FALSE
                ),
                E_NOTIMPL
            );
            assert_eq!(
                HrDoAttachmentVerb(
                    null_mut(),
                    99,
                    fake_msg,
                    &mut attach as *mut AttachData as LPVOID,
                    FALSE,
                    FALSE
                ),
                E_INVALIDARG
            );

            // Headless without hook driver must never auto-accept.
            assert_eq!(
                HrSaveAttachmentAs(
                    null_mut(),
                    fake_msg,
                    &mut attach as *mut AttachData as LPVOID,
                    FALSE
                ),
                HR_USER_CANCEL
            );
            assert_eq!(CommDlgExtendedError(), CDERR_DIALOGFAILURE);
            assert_eq!(
                HrDoAttachmentVerb(
                    null_mut(),
                    AV_SAVEAS,
                    fake_msg,
                    &mut attach as *mut AttachData as LPVOID,
                    FALSE,
                    FALSE
                ),
                HR_USER_CANCEL
            );
            assert_eq!(CommDlgExtendedError(), CDERR_DIALOGFAILURE);
        }
    }

    #[test]
    fn save_attachment_as_and_verb_saveas_mime_and_file_via_real_dialog() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mount = path::tests::temp_mount(r"Q:\");
        let root = mount.root.clone();
        std::fs::create_dir_all(root.join("out")).unwrap();
        let outside = make_isolated_outside_dir("outside");
        let _last_dir_guard = LastOpenDirGuard;

        unsafe {
            super::super::retail::set_last_open_dir(to_wide_z(r"Q:\").into_iter().take(3).collect());
            let owner = create_owner_window();

            // 1. MIME HTML attachment via HrSaveAttachmentAs -> MOTW + body + LAST_OPEN_DIR.
            let raw_html = concat!(
                "MIME-Version: 1.0\r\n",
                "Content-Type: text/html; name=\"report.html\"\r\n",
                "Content-Disposition: attachment; filename=\"report.html\"\r\n",
                "\r\n",
                "<html><body>saved-307</body></html>"
            );
            let (msg_html, h_html) = build_mime_message(raw_html.as_bytes());
            let mut body_attach: LPVOID = null_mut();
            assert_eq!(
                HrAttachDataFromBodyPart(msg_html, h_html, &mut body_attach, TRUE),
                S_OK
            );

            let (hr, cap) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\out\saved.html".into()), owner),
                || HrSaveAttachmentAs(owner, msg_html, body_attach, FALSE),
            );
            assert_eq!(hr, S_OK);
            assert!(cap.fired);
            assert_eq!(cap.captured_caption, "Save Attachment As");
            assert_eq!(cap.captured_edit, "report.html");
            assert!(cap.captured_dir.eq_ignore_ascii_case(r"Q:\"));
            assert!(cap.owner_disabled);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);

            let saved_html = std::fs::read(root.join("out/saved.html")).unwrap();
            assert!(saved_html.starts_with(MOTW_ASCII));
            assert!(saved_html.ends_with(b"<html><body>saved-307</body></html>"));

            let mut last_dir = [0u16; MAX_PATH_WCHARS];
            assert_eq!(
                HrGetLastOpenFileDirectoryW(MAX_PATH_WCHARS as i32, last_dir.as_mut_ptr()),
                S_OK
            );
            assert!(from_wide(last_dir.as_ptr()).eq_ignore_ascii_case(r"Q:\out"));

            // 2. Same MIME body saved as .txt via HrDoAttachmentVerb(AV_SAVEAS) -> raw bytes.
            let (hr_verb, cap_verb) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\out\plain.txt".into()), owner),
                || HrDoAttachmentVerb(owner, AV_SAVEAS, msg_html, body_attach, FALSE, FALSE),
            );
            assert_eq!(hr_verb, S_OK);
            assert!(cap_verb.fired);
            assert_eq!(
                std::fs::read(root.join("out/plain.txt")).unwrap(),
                b"<html><body>saved-307</body></html>"
            );

            // 2b. No overwriting: preexisting file must not be overwritten.
            std::fs::write(root.join("out/preexisting.txt"), b"KEEP-PREEXISTING").unwrap();
            let (hr_exist, _) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\out\preexisting.txt".into()), owner),
                || HrSaveAttachmentAs(owner, msg_html, body_attach, FALSE),
            );
            assert!(hr_exist < 0);
            assert_eq!(
                std::fs::read(root.join("out/preexisting.txt")).unwrap(),
                b"KEEP-PREEXISTING"
            );
            assert_eq!(
                PinnedNewFile::create(r"Q:\out\preexisting.txt", b"OVERWRITE").err(),
                Some(HR_FILE_EXISTS)
            );
            assert_eq!(
                std::fs::read(root.join("out/preexisting.txt")).unwrap(),
                b"KEEP-PREEXISTING"
            );

            // 2c. Owner destroyed during modal dialog -> revalidated after dialog, no write.
            let ephemeral_owner = create_owner_window();
            let (hr_dead_owner, cap_dead) = with_save_hook(
                HookPlan::new(
                    HookAction::DestroyOwnerAndAccept(r"Q:\out\orphan.txt".into()),
                    ephemeral_owner,
                ),
                || HrSaveAttachmentAs(ephemeral_owner, msg_html, body_attach, FALSE),
            );
            assert_eq!(hr_dead_owner, HR_USER_CANCEL);
            assert!(cap_dead.fired);
            assert!(!root.join("out/orphan.txt").exists());

            // 3. Cancel button and WM_CLOSE return HR_USER_CANCEL and write no file.
            let (hr_cancel, cap_cancel) = with_save_hook(
                HookPlan::new(HookAction::CancelButton, owner),
                || HrSaveAttachmentAs(owner, msg_html, body_attach, FALSE),
            );
            assert_eq!(hr_cancel, HR_USER_CANCEL);
            assert!(cap_cancel.fired);

            let (hr_close, cap_close) = with_save_hook(
                HookPlan::new(HookAction::CloseWindow, owner),
                || HrDoAttachmentVerb(owner, AV_SAVEAS, msg_html, body_attach, FALSE, FALSE),
            );
            assert_eq!(hr_close, HR_USER_CANCEL);
            assert!(cap_close.fired);

            // 4. Unrelated WH_CALLWNDPROC hook (no-op) must never hang.
            let (hr_noop, cap_noop) = with_save_hook(
                HookPlan::new(HookAction::DoNothing, owner),
                || HrSaveAttachmentAs(owner, msg_html, body_attach, FALSE),
            );
            assert_eq!(hr_noop, HR_USER_CANCEL);
            assert!(cap_noop.fired);

            // 5. File-backed attachment from unaligned (+1) AttachData buffer.
            std::fs::write(root.join("source.bin"), b"FILE-PAYLOAD-307").unwrap();
            let src_w = to_wide_z(r"Q:\source.bin");
            let mut file_attach: LPVOID = null_mut();
            assert_eq!(
                HrAttachDataFromFile(null_mut(), src_w.as_ptr(), &mut file_attach),
                S_OK
            );
            let mut unaligned_buf = vec![0u8; size_of::<AttachData>() + 4];
            ptr::copy_nonoverlapping(
                file_attach as *const u8,
                unaligned_buf.as_mut_ptr().add(1),
                size_of::<AttachData>(),
            );
            let unaligned_ptr = unaligned_buf.as_mut_ptr().add(1) as LPVOID;

            let (hr_copy, cap_copy) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\out\copied.bin".into()), owner),
                || HrSaveAttachmentAs(owner, msg_html, unaligned_ptr, FALSE),
            );
            assert_eq!(hr_copy, S_OK);
            assert_eq!(cap_copy.captured_edit, "source.bin");
            assert_eq!(
                std::fs::read(root.join("out/copied.bin")).unwrap(),
                b"FILE-PAYLOAD-307"
            );

            // 6. Missing source file -> HR_ATTACH_FILE_NOT_FOUND (0x80041055).
            let missing_w = to_wide_z(r"Q:\missing.bin");
            let mut missing_attach: LPVOID = null_mut();
            assert_eq!(
                HrAttachDataFromFile(null_mut(), missing_w.as_ptr(), &mut missing_attach),
                S_OK
            );
            let (hr_missing, _) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\out\never.bin".into()), owner),
                || HrSaveAttachmentAs(owner, msg_html, missing_attach, FALSE),
            );
            assert_eq!(hr_missing, HR_ATTACH_FILE_NOT_FOUND);
            assert!(!root.join("out/never.bin").exists());

            // 7. Restricted paths: host root Z:, UNC, volume GUID, symlinks & mount escapes.
            for rejected in [
                r"Z:\nonexistent_pf_attach307.bin",
                r"\\server\share\file.bin",
                r"\\?\Q:\out\nt_prefix.bin",
                r"\??\Q:\out\nt_obj.bin",
                r"\\?\Volume{00000000-0000-0000-0000-000000000001}\file.bin",
                r"Q:\out\..\escape.bin",
                r"Q:\out\CON.txt",
                r"Q:\out\ads.txt:stream",
                r"Q:\out\%TEMP%\x.txt",
            ] {
                assert!(parse_local_guest_path(rejected).is_none(), "{rejected}");
                assert_eq!(
                    PinnedNewFile::create(rejected, b"NO").err(),
                    Some(E_ACCESSDENIED),
                    "{rejected}"
                );
            }

            // Host root Z: as file-backed source is refused.
            let mut z_attach: AttachData = std::mem::zeroed();
            let z_w = to_wide_z(r"Z:\nonexistent_pf_attach307.bin");
            z_attach.sz_file_name[..z_w.len()].copy_from_slice(&z_w);
            assert_eq!(
                HrSaveAttachmentAs(
                    owner,
                    msg_html,
                    &mut z_attach as *mut AttachData as LPVOID,
                    FALSE
                ),
                E_ACCESSDENIED
            );

            // Symlink source & symlink directory/leaf destination escapes are refused.
            let secret_outside = outside.0.join("secret.bin");
            std::fs::write(&secret_outside, b"OUTSIDE-SECRET").unwrap();
            symlink(&secret_outside, root.join("link_src.bin")).unwrap();
            symlink(&outside.0, root.join("link_dir")).unwrap();
            symlink(&secret_outside, root.join("out/leaf_link.bin")).unwrap();

            assert_eq!(read_local_guest_source(r"Q:\link_src.bin"), Err(E_ACCESSDENIED));
            assert_eq!(
                PinnedNewFile::create(r"Q:\link_dir\escaped.bin", b"NO").err(),
                Some(E_ACCESSDENIED)
            );
            assert!(!outside.0.join("escaped.bin").exists());
            assert!(PinnedNewFile::create(r"Q:\out\leaf_link.bin", b"NO").is_err());
            assert_eq!(std::fs::read(&secret_outside).unwrap(), b"OUTSIDE-SECRET");

            assert_eq!(HrFreeAttachData(missing_attach), S_OK);
            assert_eq!(HrFreeAttachData(file_attach), S_OK);
            assert_eq!(HrFreeAttachData(body_attach), S_OK);
            let _ = com_call_release(msg_html);
            let _ = window::DestroyWindow(owner);
        }
    }

    // Mock CLSID_AttachmentServices / IAttachmentExecute COM server for native
    // protocol parity & rollback replacement testing.
    #[allow(dead_code)]
    #[repr(C)]
    struct MockClassFactory {
        vtbl: *const usize,
        refs: AtomicU32,
    }

    #[allow(dead_code)]
    #[repr(C)]
    struct MockAttachmentExecute {
        vtbl: *const usize,
        refs: AtomicU32,
    }

    #[derive(Clone, Default)]
    enum SaveSideEffect {
        #[default]
        None,
        ReplaceWithFile(PathBuf, Vec<u8>),
        ReplaceWithSymlink(PathBuf, PathBuf),
    }

    static AE_GUID_OK: AtomicU32 = AtomicU32::new(0);
    static AE_TITLE_CALLS: AtomicU32 = AtomicU32::new(0);
    static AE_PATH_CALLS: AtomicU32 = AtomicU32::new(0);
    static AE_SOURCE_INTERNET: AtomicU32 = AtomicU32::new(0);
    static AE_SAVE_CALLS: AtomicU32 = AtomicU32::new(0);
    static AE_SAVE_RESULT: AtomicI32 = AtomicI32::new(0);
    static AE_CORRUPT_VTBL_ON_PATH: AtomicU32 = AtomicU32::new(0);
    static AE_LIVE_REFS: AtomicU32 = AtomicU32::new(0);

    fn ae_save_effect() -> &'static Mutex<SaveSideEffect> {
        static CELL: OnceLock<Mutex<SaveSideEffect>> = OnceLock::new();
        CELL.get_or_init(|| Mutex::new(SaveSideEffect::None))
    }

    fn ae_tamper_path() -> &'static Mutex<Option<Vec<u16>>> {
        static CELL: OnceLock<Mutex<Option<Vec<u16>>>> = OnceLock::new();
        CELL.get_or_init(|| Mutex::new(None))
    }

    unsafe extern "win64" fn mock_ae_qi(
        self_: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_INVALIDARG;
        }
        *ppv = null_mut();
        if !riid.is_null() {
            let g = ptr::read_unaligned(riid);
            if g == IID_IUnknown || g == IID_IATTACHMENT_EXECUTE {
                mock_ae_addref(self_);
                *ppv = self_;
                return S_OK;
            }
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_ae_addref(self_: *mut c_void) -> u32 {
        let obj = &*(self_ as *const MockAttachmentExecute);
        AE_LIVE_REFS.fetch_add(1, Ordering::SeqCst);
        obj.refs.fetch_add(1, Ordering::SeqCst) + 1
    }

    unsafe extern "win64" fn mock_ae_release(self_: *mut c_void) -> u32 {
        let obj = &*(self_ as *const MockAttachmentExecute);
        AE_LIVE_REFS.fetch_sub(1, Ordering::SeqCst);
        let prev = obj.refs.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            drop(Box::from_raw(self_ as *mut MockAttachmentExecute));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn mock_ae_set_title(_self: *mut c_void, title: *const u16) -> HRESULT {
        if !title.is_null() && ptr::read_unaligned(title) != 0 {
            AE_TITLE_CALLS.fetch_add(1, Ordering::SeqCst);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_ae_set_guid(_self: *mut c_void, g: *const Guid) -> HRESULT {
        if !g.is_null() && ptr::read_unaligned(g) == GUID_OE_CLIENT {
            AE_GUID_OK.fetch_add(1, Ordering::SeqCst);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_ae_set_path(self_: *mut c_void, path: *const u16) -> HRESULT {
        if !path.is_null() && ptr::read_unaligned(path) != 0 {
            AE_PATH_CALLS.fetch_add(1, Ordering::SeqCst);
            if let Some(tamper) = ae_tamper_path().lock().unwrap().clone() {
                let mut cur_len = 0usize;
                while ptr::read_unaligned(path.add(cur_len)) != 0 {
                    cur_len += 1;
                }
                if tamper.len() <= cur_len + 1 {
                    let dst = path as *mut u16;
                    for (i, &u) in tamper.iter().enumerate() {
                        ptr::write_unaligned(dst.add(i), u);
                    }
                }
            }
        }
        if AE_CORRUPT_VTBL_ON_PATH.load(Ordering::SeqCst) != 0 {
            (*(self_ as *mut MockAttachmentExecute)).vtbl = 0x100usize as *const usize;
        }
        S_OK
    }

    unsafe extern "win64" fn mock_ae_set_source(_self: *mut c_void, src: *const u16) -> HRESULT {
        if !src.is_null() && from_wide(src) == "about:internet" {
            AE_SOURCE_INTERNET.fetch_add(1, Ordering::SeqCst);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_ae_save(_self: *mut c_void) -> HRESULT {
        AE_SAVE_CALLS.fetch_add(1, Ordering::SeqCst);
        let effect = ae_save_effect().lock().unwrap().clone();
        match effect {
            SaveSideEffect::None => {}
            SaveSideEffect::ReplaceWithFile(target, payload) => {
                let _ = std::fs::remove_file(&target);
                std::fs::write(&target, &payload).unwrap();
            }
            SaveSideEffect::ReplaceWithSymlink(target, dest) => {
                let _ = std::fs::remove_file(&target);
                symlink(&dest, &target).unwrap();
            }
        }
        AE_SAVE_RESULT.load(Ordering::SeqCst)
    }

    unsafe extern "win64" fn mock_ae_noop(_self: *mut c_void) -> HRESULT {
        E_NOTIMPL
    }

    fn mock_ae_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
        VTBL.get_or_init(|| {
            let qi = mock_ae_qi as *const () as usize;
            let ar = mock_ae_addref as *const () as usize;
            let rel = mock_ae_release as *const () as usize;
            let title = mock_ae_set_title as *const () as usize;
            let guid_fn = mock_ae_set_guid as *const () as usize;
            let path_fn = mock_ae_set_path as *const () as usize;
            let src_fn = mock_ae_set_source as *const () as usize;
            let save_fn = mock_ae_save as *const () as usize;
            let noop = mock_ae_noop as *const () as usize;
            for f in [qi, ar, rel, title, guid_fn, path_fn, src_fn, save_fn, noop] {
                crate::register_native_va(f as u64, f);
            }
            [
                qi, ar, rel, title, guid_fn, path_fn, noop, noop, src_fn, noop, noop, save_fn,
                noop, noop,
            ]
        })
        .as_ptr()
    }

    unsafe extern "win64" fn mock_cf_qi(
        self_: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_INVALIDARG;
        }
        *ppv = null_mut();
        if !riid.is_null() {
            let g = ptr::read_unaligned(riid);
            if g == IID_IUnknown || g == IID_IClassFactory {
                mock_cf_addref(self_);
                *ppv = self_;
                return S_OK;
            }
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_cf_addref(self_: *mut c_void) -> u32 {
        let cf = &*(self_ as *const MockClassFactory);
        cf.refs.fetch_add(1, Ordering::SeqCst) + 1
    }

    unsafe extern "win64" fn mock_cf_release(self_: *mut c_void) -> u32 {
        let cf = &*(self_ as *const MockClassFactory);
        cf.refs.fetch_sub(1, Ordering::SeqCst).saturating_sub(1)
    }

    unsafe extern "win64" fn mock_cf_create(
        _self: *mut c_void,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() {
            return 0x8004_0110u32 as i32;
        }
        let obj = Box::into_raw(Box::new(MockAttachmentExecute {
            vtbl: mock_ae_vtbl(),
            refs: AtomicU32::new(1),
        }));
        AE_LIVE_REFS.fetch_add(1, Ordering::SeqCst);
        let hr = mock_ae_qi(obj.cast(), riid, ppv);
        mock_ae_release(obj.cast());
        hr
    }

    unsafe extern "win64" fn mock_cf_lock(_self: *mut c_void, _lock: BOOL) -> HRESULT {
        S_OK
    }

    fn mock_cf_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        VTBL.get_or_init(|| {
            let qi = mock_cf_qi as *const () as usize;
            let ar = mock_cf_addref as *const () as usize;
            let rel = mock_cf_release as *const () as usize;
            let create = mock_cf_create as *const () as usize;
            let lock = mock_cf_lock as *const () as usize;
            for f in [qi, ar, rel, create, lock] {
                crate::register_native_va(f as u64, f);
            }
            [qi, ar, rel, create, lock]
        })
        .as_ptr()
    }

    #[test]
    fn attachment_execute_protocol_and_rollback() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mount = path::tests::temp_mount(r"Q:\");
        let root = mount.root.clone();
        let _last_dir_guard = LastOpenDirGuard;

        unsafe {
            super::super::retail::set_last_open_dir(to_wide_z(r"Q:\").into_iter().take(3).collect());
            let raw = concat!(
                "MIME-Version: 1.0\r\n",
                "Content-Type: text/plain; name=\"memo.txt\"\r\n",
                "Content-Disposition: attachment; filename=\"memo.txt\"\r\n",
                "\r\n",
                "AES-CHECK"
            );
            let (msg, h_root) = build_mime_message(raw.as_bytes());
            let mut attach: LPVOID = null_mut();
            assert_eq!(HrAttachDataFromBodyPart(msg, h_root, &mut attach, TRUE), S_OK);

            let mut cf = MockClassFactory {
                vtbl: mock_cf_vtbl(),
                refs: AtomicU32::new(1),
            };
            let mut cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    (&CLSID_ATTACHMENT_SERVICES as *const Guid).cast::<u8>(),
                    (&mut cf as *mut MockClassFactory).cast(),
                    CLSCTX_INPROC_SERVER,
                    1,
                    &mut cookie,
                ),
                S_OK
            );

            // Reset counters & side effects.
            AE_GUID_OK.store(0, Ordering::SeqCst);
            AE_TITLE_CALLS.store(0, Ordering::SeqCst);
            AE_PATH_CALLS.store(0, Ordering::SeqCst);
            AE_SOURCE_INTERNET.store(0, Ordering::SeqCst);
            AE_SAVE_CALLS.store(0, Ordering::SeqCst);
            AE_SAVE_RESULT.store(S_OK, Ordering::SeqCst);
            AE_CORRUPT_VTBL_ON_PATH.store(0, Ordering::SeqCst);
            AE_LIVE_REFS.store(0, Ordering::SeqCst);
            *ae_save_effect().lock().unwrap() = SaveSideEffect::None;
            *ae_tamper_path().lock().unwrap() = None;

            // 1. Restricted save: SetSource("about:internet") + Save() -> S_OK.
            let (hr1, _) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\allowed.txt".into()), null_mut()),
                || HrSaveAttachmentAs(null_mut(), msg, attach, TRUE),
            );
            assert_eq!(hr1, S_OK);
            assert_eq!(AE_GUID_OK.load(Ordering::SeqCst), 1);
            assert_eq!(AE_TITLE_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(AE_PATH_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(AE_SOURCE_INTERNET.load(Ordering::SeqCst), 1);
            assert_eq!(AE_SAVE_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(AE_LIVE_REFS.load(Ordering::SeqCst), 0);
            assert_eq!(std::fs::read(root.join("allowed.txt")).unwrap(), b"AES-CHECK");

            // 2. Unrestricted save: SetSource skipped.
            let (hr2, _) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\unrestricted.txt".into()), null_mut()),
                || HrSaveAttachmentAs(null_mut(), msg, attach, FALSE),
            );
            assert_eq!(hr2, S_OK);
            assert_eq!(AE_SOURCE_INTERNET.load(Ordering::SeqCst), 1);
            assert_eq!(AE_SAVE_CALLS.load(Ordering::SeqCst), 2);
            assert_eq!(AE_LIVE_REFS.load(Ordering::SeqCst), 0);

            // 3. Save() failure deletes our pinned file and returns the failure HRESULT.
            AE_SAVE_RESULT.store(E_ACCESSDENIED, Ordering::SeqCst);
            let blocked_w = to_wide_z(r"Q:\blocked.txt");
            let (hr3, _) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\blocked.txt".into()), null_mut()),
                || HrSaveAttachmentAs(null_mut(), msg, attach, TRUE),
            );
            assert_eq!(hr3, E_ACCESSDENIED);
            assert_eq!(GetFileAttributesW(blocked_w.as_ptr()), INVALID_FILE_ATTRIBUTES);
            assert_eq!(AE_LIVE_REFS.load(Ordering::SeqCst), 0);

            // 4. Rollback replacement regression: COM Save() replaces the saved
            //    file with an unrelated user file before failing; rollback MUST
            //    NOT unlink the replacement file.
            let replaced_host = root.join("replaced.txt");
            *ae_save_effect().lock().unwrap() = SaveSideEffect::ReplaceWithFile(
                replaced_host.clone(),
                b"USER-REPLACEMENT-KEEP".to_vec(),
            );
            AE_SAVE_RESULT.store(E_ACCESSDENIED, Ordering::SeqCst);
            let (hr_rep, _) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\replaced.txt".into()), null_mut()),
                || HrSaveAttachmentAs(null_mut(), msg, attach, TRUE),
            );
            assert_eq!(hr_rep, E_ACCESSDENIED);
            assert_eq!(
                std::fs::read(&replaced_host).unwrap(),
                b"USER-REPLACEMENT-KEEP"
            );
            assert_eq!(AE_LIVE_REFS.load(Ordering::SeqCst), 0);

            // A successful Save callback cannot publish another file as ours.
            let substituted = root.join("substituted.txt");
            *ae_save_effect().lock().unwrap() =
                SaveSideEffect::ReplaceWithFile(substituted.clone(), b"KEEP".to_vec());
            AE_SAVE_RESULT.store(S_OK, Ordering::SeqCst);
            let (hr, _) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\substituted.txt".into()), null_mut()),
                || HrSaveAttachmentAs(null_mut(), msg, attach, FALSE),
            );
            assert_eq!(hr, E_ACCESSDENIED);
            assert_eq!(std::fs::read(substituted).unwrap(), b"KEEP");

            // 5. Rollback symlink substitution regression: COM Save() replaces
            //    the saved file with a symlink to a preexisting user file; rollback
            //    must unlink neither the symlink nor its target.
            let innocent_host = root.join("innocent.txt");
            std::fs::write(&innocent_host, b"INNOCENT-USER-FILE").unwrap();
            let sym_host = root.join("sym_replaced.txt");
            *ae_save_effect().lock().unwrap() =
                SaveSideEffect::ReplaceWithSymlink(sym_host.clone(), innocent_host.clone());
            AE_SAVE_RESULT.store(E_ACCESSDENIED, Ordering::SeqCst);
            let (hr_sym, _) = with_save_hook(
                HookPlan::new(
                    HookAction::AcceptPath(r"Q:\sym_replaced.txt".into()),
                    null_mut(),
                ),
                || HrSaveAttachmentAs(null_mut(), msg, attach, FALSE),
            );
            assert_eq!(hr_sym, E_ACCESSDENIED);
            assert!(std::fs::symlink_metadata(&sym_host)
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(std::fs::read(&innocent_host).unwrap(), b"INNOCENT-USER-FILE");
            *ae_save_effect().lock().unwrap() = SaveSideEffect::None;

            // 6. Mutable callback path tamper regression: SetLocalPath overwrites
            //    the LPCWSTR buffer with a preexisting user file path before Save()
            //    fails; the preexisting user file stays untouched while our pinned
            //    destination file is rolled back.
            let victim_host = root.join("victim.txt");
            std::fs::write(&victim_host, b"PRECIOUS-USER-FILE").unwrap();
            *ae_tamper_path().lock().unwrap() = Some(to_wide_z(r"Q:\victim.txt"));
            AE_SAVE_RESULT.store(E_ACCESSDENIED, Ordering::SeqCst);
            let (hr_tamper, _) = with_save_hook(
                HookPlan::new(
                    HookAction::AcceptPath(r"Q:\tamper_long_target.txt".into()),
                    null_mut(),
                ),
                || HrSaveAttachmentAs(null_mut(), msg, attach, FALSE),
            );
            *ae_tamper_path().lock().unwrap() = None;
            assert_eq!(hr_tamper, E_ACCESSDENIED);
            assert_eq!(std::fs::read(&victim_host).unwrap(), b"PRECIOUS-USER-FILE");
            assert!(!root.join("tamper_long_target.txt").exists());
            assert_eq!(AE_LIVE_REFS.load(Ordering::SeqCst), 0);

            // 7. Corrupted vtable mid-callback is caught before jumping into Save()
            //    and our newly created file is rolled back.
            AE_SAVE_RESULT.store(S_OK, Ordering::SeqCst);
            AE_CORRUPT_VTBL_ON_PATH.store(1, Ordering::SeqCst);
            let save_calls_before = AE_SAVE_CALLS.load(Ordering::SeqCst);
            let (hr4, _) = with_save_hook(
                HookPlan::new(HookAction::AcceptPath(r"Q:\corrupt.txt".into()), null_mut()),
                || HrSaveAttachmentAs(null_mut(), msg, attach, FALSE),
            );
            AE_CORRUPT_VTBL_ON_PATH.store(0, Ordering::SeqCst);
            assert!(hr4 < 0);
            assert_eq!(AE_SAVE_CALLS.load(Ordering::SeqCst), save_calls_before);
            assert!(!root.join("corrupt.txt").exists());

            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            assert_eq!(HrFreeAttachData(attach), S_OK);
            let _ = com_call_release(msg);
        }
    }
}
