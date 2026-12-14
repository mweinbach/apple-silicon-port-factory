//! Historical Windows NT 4.0 / 2000 / XP / Server 2003 `shell32.dll`
//! `RealShellExecute{A,W}` and `RealShellExecuteEx{A,W}` exports replacing the
//! 4 corresponding Wine 12 stub rows in `db/wine12_exports.tsv`:
//!   - `RealShellExecuteA` (named)
//!   - `RealShellExecuteW` (named)
//!   - `RealShellExecuteExA` (named)
//!   - `RealShellExecuteExW` (named)
//!
//! # Corroborated Win64 ABI & historical contract
//! - Signatures corroborated across historical Windows NT 4.0 / 2000 / XP /
//!   Server 2003 `shell32.dll` (`shlexec` / `shellp.h`), Geoff Chappell's
//!   `shell32.dll` export tables (1.30+), and ReactOS
//!   `dll/win32/shell32/shlexec.cpp` + `sdk/include/reactos/undocshell.h` +
//!   `modules/rostests/apitests/shell32/RealShellExecuteEx.cpp`:
//!   - `HINSTANCE WINAPI RealShellExecuteA(HWND hwnd, LPCSTR lpOperation, LPCSTR lpFile, LPCSTR lpParameters, LPCSTR lpDirectory, LPSTR lpReturn, LPCSTR lpTitle, LPVOID lpReserved, INT nShow, LPHANDLE lphProcess)`
//!   - `HINSTANCE WINAPI RealShellExecuteW(HWND hwnd, LPCWSTR lpOperation, LPCWSTR lpFile, LPCWSTR lpParameters, LPCWSTR lpDirectory, LPWSTR lpReturn, LPCWSTR lpTitle, LPVOID lpReserved, INT nShow, LPHANDLE lphProcess)`
//!   - `HINSTANCE WINAPI RealShellExecuteExA(..., DWORD dwFlags)` (11 args)
//!   - `HINSTANCE WINAPI RealShellExecuteExW(..., DWORD dwFlags)` (11 args)
//! - `RealShellExecute{A,W}` delegate to `RealShellExecuteEx{A,W}` with
//!   `dwFlags = 0`.
//! - `dwFlags` bits:
//!   - `0x0000_0001` (`EXEC_SEPARATE_VDM` -> `SEE_MASK_FLAG_SEPVDM`; no-op for
//!     PE32+ 64-bit guest executables, which run natively without NTVDM).
//!   - `0x0000_0002` (`EXEC_NO_CONSOLE` -> `SEE_MASK_NO_CONSOLE`; suppresses
//!     `CREATE_NEW_CONSOLE`).
//!   - Any unknown bit fails with `ERROR_INVALID_FLAGS` (`1004`).
//! - `nShow` uses the low 16 bits as `STARTUPINFOW.wShowWindow` with
//!   `STARTF_USESHOWWINDOW` (Win64 stack slot #9 at `[sp+0x00]`, followed by
//!   8-byte-aligned `lphProcess` at `[sp+0x08]` and `dwFlags` at `[sp+0x10]`).
//! - `lpReturn` (historical Win16 output slot) and `lpReserved` are preserved
//!   untouched and never dereferenced.
//! - Return contract: `> 32` (`42`, standard Windows `ShellExecute` `hInstApp`)
//!   on genuine launch success; `<= 32` (`SE_ERR_*` code) with `SetLastError`
//!   populated on failure. When `lphProcess` is non-NULL and writable, it
//!   receives the newly launched child process `HANDLE` (caller-owned via
//!   `CloseHandle`) on success, or `NULL` on failure. When `lphProcess` is
//!   NULL, both child process and primary thread handles are closed cleanly.
//!
//! # Guest-local security boundary
//! - Restricts execution strictly to legitimate guest-local PE32+ (`AMD64`,
//!   non-DLL `IMAGE_FILE_EXECUTABLE_IMAGE`) `.exe` files launched through the
//!   runtime's pinned `CreateProcessW` guest-runner path.
//! - Rejects URI/protocol schemes, shell namespace paths, UNC/network paths,
//!   Win32 device/NT prefixes, host-root mounts (`Z:\`), symlink traversal or
//!   symlink targets (`O_NOFOLLOW` + canonical mount containment), non-`.exe`
//!   documents/scripts/shortcuts, directories, `"runas"` elevation, and
//!   unsupported verbs. Never executes host binaries or opens host apps.

use super::wine_dialog::{self as ui, read_text};
use super::wine_paths::{checked_host, local_component, local_mount, writable};
use super::{ERROR_FILENAME_EXCED_RANGE, ERROR_NO_ASSOCIATION, SE_ERR_NOASSOC};
use crate::kernel32::process::CreateProcessW;
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::kernel32::threads::CloseHandle;
use crate::process::{get_env, try_config};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::ptr::null_mut;

const EXEC_SEPARATE_VDM: DWORD = 0x0000_0001;
const EXEC_NO_CONSOLE: DWORD = 0x0000_0002;
const EXEC_VALID_FLAGS: DWORD = EXEC_SEPARATE_VDM | EXEC_NO_CONSOLE;

const SE_ERR_FNF: usize = 2;
const SE_ERR_PNF: usize = 3;
const SE_ERR_ACCESSDENIED: usize = 5;
const SE_ERR_OOM: usize = 8;
const SE_ERR_BAD_FORMAT: usize = 11;
const SE_ERR_SHARE: usize = 26;
const SE_ERR_DLLNOTFOUND: usize = 32;
const SE_SUCCESS_HINSTANCE: usize = 42;

const ERROR_DIRECTORY: u32 = 267;
const ERROR_DLL_NOT_FOUND: u32 = 1157;

const STARTF_USESHOWWINDOW: u32 = 0x0000_0001;
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SW_HIDE: u16 = 0;

const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_EXECUTABLE_IMAGE: u16 = 0x0002;
const IMAGE_FILE_DLL: u16 = 0x2000;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;

const MAX_VERB_CHARS: usize = 256;
const MAX_PATH_INPUT_CHARS: usize = 4096;
const MAX_CMDLINE_CHARS: usize = 32_768;
const MAX_PATH_SEARCH_DIRS: usize = 64;

struct ResolvedLaunch {
    win_exe: String,
    _image: ImagePin,
    cmdline: String,
    win_cwd: String,
    title: Option<String>,
    show: u16,
    creation_flags: u32,
}

fn map_win32_to_se_err(code: u32) -> usize {
    match code {
        err::ERROR_FILE_NOT_FOUND => SE_ERR_FNF,
        err::ERROR_PATH_NOT_FOUND
        | ERROR_DIRECTORY
        | err::ERROR_INVALID_NAME
        | ERROR_FILENAME_EXCED_RANGE => SE_ERR_PNF,
        err::ERROR_ACCESS_DENIED
        | err::ERROR_NOACCESS
        | err::ERROR_INVALID_WINDOW_HANDLE
        | err::ERROR_INVALID_FLAGS
        | err::ERROR_INVALID_PARAMETER
        | err::ERROR_NOT_SUPPORTED
        | err::ERROR_PRIVILEGE_NOT_HELD => SE_ERR_ACCESSDENIED,
        err::ERROR_NOT_ENOUGH_MEMORY | err::ERROR_OUTOFMEMORY => SE_ERR_OOM,
        11 | err::ERROR_BAD_EXE_FORMAT => SE_ERR_BAD_FORMAT,
        err::ERROR_SHARING_VIOLATION => SE_ERR_SHARE,
        ERROR_NO_ASSOCIATION => SE_ERR_NOASSOC,
        ERROR_DLL_NOT_FOUND => SE_ERR_DLLNOTFOUND,
        _ => SE_ERR_ACCESSDENIED,
    }
}

unsafe fn fail_out(out_process: *mut HANDLE, code: u32) -> HINSTANCE {
    if !out_process.is_null() && writable(out_process, 1) {
        out_process.write_unaligned(null_mut());
    }
    set_last_error(code);
    map_win32_to_se_err(code) as HINSTANCE
}

unsafe fn read_optional_text(
    ptr: *const u8,
    wide: bool,
    limit: usize,
) -> Result<Option<String>, DWORD> {
    if ptr.is_null() {
        Ok(None)
    } else {
        read_text(ptr, wide, limit).map(Some)
    }
}

fn strip_optional_outer_quotes(raw: &str) -> Result<&str, DWORD> {
    let trimmed = raw.trim_matches([' ', '\t']);
    let inner = if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].trim_matches([' ', '\t'])
    } else {
        trimmed
    };
    if inner.contains('"') {
        return Err(err::ERROR_INVALID_NAME);
    }
    Ok(inner)
}

fn validate_verb(verb: Option<&str>) -> Result<(), DWORD> {
    let Some(v) = verb else {
        return Ok(());
    };
    let trimmed = v.trim_matches([' ', '\t']);
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("open") {
        Ok(())
    } else if trimmed.eq_ignore_ascii_case("runas") {
        Err(err::ERROR_ACCESS_DENIED)
    } else {
        Err(ERROR_NO_ASSOCIATION)
    }
}

fn has_control_or_wildcard_chars(s: &str) -> bool {
    s.chars()
        .any(|c| (c as u32) < 0x20 || matches!(c, '*' | '?' | '<' | '>' | '|'))
}

fn is_unc_or_device_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    matches!(bytes, [b'\\' | b'/', b'\\' | b'/', ..])
        || matches!(bytes, [b'\\', b'?', b'?', b'\\', ..])
}

/// Reject URI schemes, shell namespace paths, UNC/device prefixes, and
/// alternate data stream colons before any path normalization.
fn validate_path_syntax(s: &str, allow_uri_noassoc: bool) -> Result<(), DWORD> {
    if is_unc_or_device_prefix(s) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if has_control_or_wildcard_chars(s) {
        return Err(err::ERROR_INVALID_NAME);
    }
    if s.starts_with("::") {
        return Err(if allow_uri_noassoc {
            ERROR_NO_ASSOCIATION
        } else {
            err::ERROR_INVALID_NAME
        });
    }
    if s.contains("://") {
        return Err(if allow_uri_noassoc {
            ERROR_NO_ASSOCIATION
        } else {
            err::ERROR_INVALID_NAME
        });
    }
    for (idx, _) in s.match_indices(':') {
        let is_drive_colon = idx == 1 && s.as_bytes()[0].is_ascii_alphabetic();
        if !is_drive_colon {
            let before = &s[..idx];
            let looks_like_scheme = allow_uri_noassoc
                && idx > 1
                && !before.contains(['\\', '/'])
                && before.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
            return Err(if looks_like_scheme {
                ERROR_NO_ASSOCIATION
            } else {
                err::ERROR_INVALID_NAME
            });
        }
    }
    Ok(())
}

fn all_components_local(abs_win: &str) -> bool {
    let bytes = abs_win.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return false;
    }
    abs_win[3..]
        .split('\\')
        .filter(|c| !c.is_empty())
        .all(local_component)
}

fn validate_guest_local_dir(abs_win: &str) -> Result<(), DWORD> {
    if !all_components_local(abs_win) {
        return Err(err::ERROR_INVALID_NAME);
    }
    let (_, mount_root) = local_mount(abs_win)?;
    let host = checked_host(abs_win, false)?;
    let meta = host.symlink_metadata().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ERROR_DIRECTORY,
        _ => err::ERROR_ACCESS_DENIED,
    })?;
    if meta.file_type().is_symlink() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if !meta.is_dir() {
        return Err(ERROR_DIRECTORY);
    }
    let canon_mount = mount_root.canonicalize().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    let canon_dir = host.canonicalize().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if !canon_dir.starts_with(&canon_mount) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(())
}

fn resolve_working_directory(dir_opt: Option<&str>) -> Result<String, DWORD> {
    if let Some(raw_dir) = dir_opt {
        let clean = strip_optional_outer_quotes(raw_dir)?;
        if !clean.is_empty() {
            validate_path_syntax(clean, false)?;
            let abs = crate::path::absolute(clean);
            validate_guest_local_dir(&abs).map_err(|e| match e {
                err::ERROR_PATH_NOT_FOUND | err::ERROR_FILE_NOT_FOUND => ERROR_DIRECTORY,
                other => other,
            })?;
            return Ok(abs);
        }
    }
    let cwd = crate::path::cwd();
    validate_guest_local_dir(&cwd)?;
    Ok(cwd)
}

fn join_win_dir(dir: &str, tail: &str) -> String {
    let base = dir.trim_end_matches(['\\', '/']);
    let sub = tail.trim_start_matches(['\\', '/']);
    if base.is_empty() {
        format!("\\{sub}")
    } else if sub.is_empty() {
        format!("{base}\\")
    } else {
        format!("{base}\\{sub}")
    }
}

fn win_parent_dir(path: &str) -> Option<String> {
    let norm = crate::path::normalize(path);
    let idx = norm.rfind('\\')?;
    let parent = &norm[..idx];
    if parent.len() == 2 && parent.as_bytes()[1] == b':' {
        Some(format!("{parent}\\"))
    } else if parent.is_empty() {
        None
    } else {
        Some(parent.to_string())
    }
}

fn is_exe_filename(name: &str) -> bool {
    name.len() > 4 && name.as_bytes()[name.len() - 4..].eq_ignore_ascii_case(b".exe")
}

pub(in crate::misc) struct ImagePin {
    _file: std::fs::File,
    _share: std::sync::Arc<crate::kernel32::file::FileShareLease>,
}

fn verify_pe64_executable(host: &Path) -> Result<ImagePin, DWORD> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(host)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => err::ERROR_FILE_NOT_FOUND,
            _ => err::ERROR_ACCESS_DENIED,
        })?;
    // Deny guest writes and replacement from validation through CreateProcessW.
    let share = crate::kernel32::file::reserve_file_share(file.as_fd(), 0x8000_0000, 1)?;
    let meta = file.metadata().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    let named = host.symlink_metadata().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if !meta.is_file() || (meta.dev(), meta.ino()) != (named.dev(), named.ino()) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let file_len = meta.len();
    if file_len < 0x40 {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let mut dos = [0u8; 0x40];
    file.read_exact(&mut dos)
        .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    if &dos[0..2] != b"MZ" {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let lfanew = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as u64;
    let Some(hdr_end) = lfanew.checked_add(26) else {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    };
    if lfanew < 0x40 || hdr_end > file_len {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    file.seek(SeekFrom::Start(lfanew))
        .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    let mut nt = [0u8; 26];
    file.read_exact(&mut nt)
        .map_err(|_| err::ERROR_BAD_EXE_FORMAT)?;
    if &nt[0..4] != b"PE\0\0" {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let machine = u16::from_le_bytes([nt[4], nt[5]]);
    let opt_size = u16::from_le_bytes([nt[20], nt[21]]);
    let characteristics = u16::from_le_bytes([nt[22], nt[23]]);
    let opt_magic = u16::from_le_bytes([nt[24], nt[25]]);
    if machine != IMAGE_FILE_MACHINE_AMD64
        || opt_size < 0x70
        || (characteristics & IMAGE_FILE_EXECUTABLE_IMAGE) == 0
        || (characteristics & IMAGE_FILE_DLL) != 0
        || opt_magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC
    {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    Ok(ImagePin { _file: file, _share: share })
}

/// Validate one normalized absolute guest path candidate as a legitimate
/// guest-local PE32+ `.exe`.
pub(in crate::misc) fn validate_guest_exe_candidate(abs_win: &str) -> Result<(String, ImagePin), DWORD> {
    if !all_components_local(abs_win) {
        return Err(err::ERROR_INVALID_NAME);
    }
    let (_, mount_root) = local_mount(abs_win)?;
    let host = checked_host(abs_win, false)?;
    let meta = host.symlink_metadata().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => err::ERROR_FILE_NOT_FOUND,
        _ => err::ERROR_ACCESS_DENIED,
    })?;
    if meta.file_type().is_symlink() || meta.is_dir() || !meta.is_file() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let canon_mount = mount_root.canonicalize().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    let canon_exe = host.canonicalize().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if !canon_exe.starts_with(&canon_mount) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let leaf = abs_win.rsplit('\\').next().unwrap_or("");
    if !is_exe_filename(leaf) {
        return Err(ERROR_NO_ASSOCIATION);
    }
    Ok((abs_win.to_string(), verify_pe64_executable(&host)?))
}

fn resolve_explicit_target(
    raw_file: &str,
    effective_dir: &str,
) -> Result<(String, ImagePin), DWORD> {
    let bytes = raw_file.as_bytes();
    let mut bases: Vec<String> = Vec::with_capacity(2);
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/') {
        bases.push(crate::path::normalize(raw_file));
    } else if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(err::ERROR_ACCESS_DENIED);
    } else if bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        bases.push(crate::path::absolute(raw_file));
    } else if matches!(bytes.first(), Some(b'\\' | b'/')) {
        let Some(drive) = effective_dir.get(..2) else {
            return Err(err::ERROR_INVALID_NAME);
        };
        bases.push(crate::path::normalize(&format!("{drive}{raw_file}")));
    } else {
        bases.push(crate::path::normalize(&join_win_dir(effective_dir, raw_file)));
        let cwd = crate::path::cwd();
        if !cwd.eq_ignore_ascii_case(effective_dir) {
            bases.push(crate::path::normalize(&join_win_dir(&cwd, raw_file)));
        }
    }

    let mut first_err: Option<DWORD> = None;
    for candidate in bases {
        let leaf = candidate.rsplit('\\').next().unwrap_or("");
        if leaf.is_empty() {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        if !leaf.contains('.') {
            let with_exe = format!("{candidate}.exe");
            match validate_guest_exe_candidate(&with_exe) {
                Ok(found) => return Ok(found),
                Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => {}
                Err(e) => return Err(e),
            }
        }
        match validate_guest_exe_candidate(&candidate) {
            Ok(found) => return Ok(found),
            Err(e @ (err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND)) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(first_err.unwrap_or(err::ERROR_FILE_NOT_FOUND))
}

fn push_unique_dir(dirs: &mut Vec<String>, candidate: String) {
    if dirs.len() >= MAX_PATH_SEARCH_DIRS {
        return;
    }
    if !dirs.iter().any(|d| d.eq_ignore_ascii_case(&candidate)) {
        dirs.push(candidate);
    }
}

fn resolve_bare_target(
    bare_name: &str,
    effective_dir: &str,
) -> Result<(String, ImagePin), DWORD> {
    if !local_component(bare_name) {
        return Err(err::ERROR_INVALID_NAME);
    }

    let mut search_dirs: Vec<String> = Vec::with_capacity(8);
    push_unique_dir(&mut search_dirs, effective_dir.to_string());
    push_unique_dir(&mut search_dirs, crate::path::cwd());
    if let Some(parent_dir) = try_config().and_then(|c| win_parent_dir(&c.exe_path)) {
        push_unique_dir(&mut search_dirs, parent_dir);
    }
    push_unique_dir(&mut search_dirs, SYSTEM_DIR.to_string());
    push_unique_dir(&mut search_dirs, WINDOWS_DIR.to_string());
    if let Some(path_env) = get_env("Path") {
        for raw in path_env.split(';') {
            let cleaned = raw.trim().trim_matches('"').trim();
            if cleaned.is_empty() || validate_path_syntax(cleaned, false).is_err() {
                continue;
            }
            let abs = crate::path::absolute(cleaned);
            if validate_guest_local_dir(&abs).is_ok() {
                push_unique_dir(&mut search_dirs, abs);
            }
        }
    }

    let has_dot = bare_name.contains('.');
    let names: Vec<String> = if has_dot {
        vec![bare_name.to_string()]
    } else {
        vec![format!("{bare_name}.exe"), bare_name.to_string()]
    };

    for dir in &search_dirs {
        if validate_guest_local_dir(dir).is_err() {
            continue;
        }
        for name in &names {
            let candidate = crate::path::normalize(&join_win_dir(dir, name));
            match validate_guest_exe_candidate(&candidate) {
                Ok(found) => return Ok(found),
                Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => continue,
                Err(e) => return Err(e),
            }
        }
    }
    Err(err::ERROR_FILE_NOT_FOUND)
}

fn resolve_target_executable(
    raw_file: &str,
    effective_dir: &str,
) -> Result<(String, ImagePin), DWORD> {
    let clean = strip_optional_outer_quotes(raw_file)?;
    if clean.is_empty() {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    validate_path_syntax(clean, true)?;
    let has_sep_or_drive = clean.contains(['\\', '/', ':']);
    if has_sep_or_drive {
        resolve_explicit_target(clean, effective_dir)
    } else {
        resolve_bare_target(clean, effective_dir)
    }
}

fn build_launch_plan(
    operation: Option<&str>,
    file: Option<&str>,
    parameters: Option<&str>,
    directory: Option<&str>,
    title: Option<String>,
    show: INT,
    flags: DWORD,
) -> Result<ResolvedLaunch, DWORD> {
    if (flags & !EXEC_VALID_FLAGS) != 0 {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    validate_verb(operation)?;
    let raw_file = file.ok_or(err::ERROR_FILE_NOT_FOUND)?;
    let win_cwd = resolve_working_directory(directory)?;
    let (win_exe, image) = resolve_target_executable(raw_file, &win_cwd)?;

    let cmdline = match parameters.filter(|p| !p.is_empty()) {
        Some(params) => format!("\"{win_exe}\" {params}"),
        None => format!("\"{win_exe}\""),
    };
    if cmdline.encode_utf16().count() >= MAX_CMDLINE_CHARS {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }

    let show_word = show as u16;
    let creation_flags = if show_word == SW_HIDE {
        CREATE_NO_WINDOW
    } else if (flags & EXEC_NO_CONSOLE) != 0 {
        0
    } else {
        CREATE_NEW_CONSOLE
    };

    Ok(ResolvedLaunch {
        win_exe,
        _image: image,
        cmdline,
        win_cwd,
        title,
        show: show_word,
        creation_flags,
    })
}

unsafe fn launch_via_create_process(plan: &ResolvedLaunch) -> Result<(HANDLE, HANDLE), DWORD> {
    let exe_w = to_wide_z(&plan.win_exe);
    let mut cmdline_w = to_wide_z(&plan.cmdline);
    let cwd_w = to_wide_z(&plan.win_cwd);
    let mut title_w = plan.title.as_deref().filter(|t| !t.is_empty()).map(to_wide_z);

    let mut si = [0u8; 104];
    si[0..4].copy_from_slice(&104u32.to_le_bytes());
    if let Some(ref mut tw) = title_w {
        si.as_mut_ptr()
            .add(16)
            .cast::<LPWSTR>()
            .write_unaligned(tw.as_mut_ptr());
    }
    si[60..64].copy_from_slice(&STARTF_USESHOWWINDOW.to_le_bytes());
    si[64..66].copy_from_slice(&plan.show.to_le_bytes());

    let mut pi = [0u8; 24];
    let ok = CreateProcessW(
        exe_w.as_ptr(),
        cmdline_w.as_mut_ptr(),
        null_mut(),
        null_mut(),
        FALSE,
        plan.creation_flags,
        null_mut(),
        cwd_w.as_ptr(),
        si.as_mut_ptr().cast(),
        pi.as_mut_ptr().cast(),
    );
    if ok == FALSE {
        return Err(last_error());
    }
    let h_proc = pi.as_ptr().cast::<HANDLE>().read_unaligned();
    let h_thread = pi.as_ptr().add(8).cast::<HANDLE>().read_unaligned();
    Ok((h_proc, h_thread))
}

unsafe fn execute_with_launcher<F>(
    hwnd: HWND,
    operation: *const u8,
    file: *const u8,
    parameters: *const u8,
    directory: *const u8,
    title: *const u8,
    wide: bool,
    show: INT,
    out_process: *mut HANDLE,
    flags: DWORD,
    launcher: F,
) -> HINSTANCE
where
    F: FnOnce(&ResolvedLaunch) -> Result<(HANDLE, HANDLE), DWORD>,
{
    if !out_process.is_null() && !writable(out_process, 1) {
        set_last_error(err::ERROR_NOACCESS);
        return SE_ERR_ACCESSDENIED as HINSTANCE;
    }
    if !ui::valid_owner(hwnd) {
        return fail_out(out_process, err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if (flags & !EXEC_VALID_FLAGS) != 0 {
        return fail_out(out_process, err::ERROR_INVALID_FLAGS);
    }

    let op_s = match read_optional_text(operation, wide, MAX_VERB_CHARS) {
        Ok(v) => v,
        Err(e) => return fail_out(out_process, e),
    };
    let file_s = match read_optional_text(file, wide, MAX_PATH_INPUT_CHARS) {
        Ok(v) => v,
        Err(e) => return fail_out(out_process, e),
    };
    let params_s = match read_optional_text(parameters, wide, MAX_CMDLINE_CHARS) {
        Ok(v) => v,
        Err(e) => return fail_out(out_process, e),
    };
    let dir_s = match read_optional_text(directory, wide, MAX_PATH_INPUT_CHARS) {
        Ok(v) => v,
        Err(e) => return fail_out(out_process, e),
    };
    let title_s = match read_optional_text(title, wide, MAX_CMDLINE_CHARS) {
        Ok(v) => v,
        Err(e) => return fail_out(out_process, e),
    };

    let plan = match build_launch_plan(
        op_s.as_deref(),
        file_s.as_deref(),
        params_s.as_deref(),
        dir_s.as_deref(),
        title_s,
        show,
        flags,
    ) {
        Ok(p) => p,
        Err(e) => return fail_out(out_process, e),
    };

    let (h_proc, h_thread) = match launcher(&plan) {
        Ok(pair) => pair,
        Err(e) => return fail_out(out_process, e),
    };

    if !h_thread.is_null() && h_thread != INVALID_HANDLE_VALUE {
        CloseHandle(h_thread);
    }
    if !out_process.is_null() {
        if !writable(out_process, 1) {
            if !h_proc.is_null() && h_proc != INVALID_HANDLE_VALUE {
                CloseHandle(h_proc);
            }
            set_last_error(err::ERROR_NOACCESS);
            return SE_ERR_ACCESSDENIED as HINSTANCE;
        }
        out_process.write_unaligned(h_proc);
    } else if !h_proc.is_null() && h_proc != INVALID_HANDLE_VALUE {
        CloseHandle(h_proc);
    }

    set_last_error(err::ERROR_SUCCESS);
    SE_SUCCESS_HINSTANCE as HINSTANCE
}

pub unsafe extern "win64" fn RealShellExecuteExW(
    hwnd: HWND,
    operation: LPCWSTR,
    file: LPCWSTR,
    parameters: LPCWSTR,
    directory: LPCWSTR,
    _return_buf: LPWSTR,
    title: LPCWSTR,
    _reserved: LPVOID,
    show: INT,
    out_process: *mut HANDLE,
    flags: DWORD,
) -> HINSTANCE {
    execute_with_launcher(
        hwnd,
        operation.cast(),
        file.cast(),
        parameters.cast(),
        directory.cast(),
        title.cast(),
        true,
        show,
        out_process,
        flags,
        |plan| launch_via_create_process(plan),
    )
}

pub unsafe extern "win64" fn RealShellExecuteW(
    hwnd: HWND,
    operation: LPCWSTR,
    file: LPCWSTR,
    parameters: LPCWSTR,
    directory: LPCWSTR,
    return_buf: LPWSTR,
    title: LPCWSTR,
    reserved: LPVOID,
    show: INT,
    out_process: *mut HANDLE,
) -> HINSTANCE {
    RealShellExecuteExW(
        hwnd,
        operation,
        file,
        parameters,
        directory,
        return_buf,
        title,
        reserved,
        show,
        out_process,
        0,
    )
}

pub unsafe extern "win64" fn RealShellExecuteExA(
    hwnd: HWND,
    operation: LPCSTR,
    file: LPCSTR,
    parameters: LPCSTR,
    directory: LPCSTR,
    _return_buf: LPSTR,
    title: LPCSTR,
    _reserved: LPVOID,
    show: INT,
    out_process: *mut HANDLE,
    flags: DWORD,
) -> HINSTANCE {
    execute_with_launcher(
        hwnd,
        operation,
        file,
        parameters,
        directory,
        title,
        false,
        show,
        out_process,
        flags,
        |plan| launch_via_create_process(plan),
    )
}

pub unsafe extern "win64" fn RealShellExecuteA(
    hwnd: HWND,
    operation: LPCSTR,
    file: LPCSTR,
    parameters: LPCSTR,
    directory: LPCSTR,
    return_buf: LPSTR,
    title: LPCSTR,
    reserved: LPVOID,
    show: INT,
    out_process: *mut HANDLE,
) -> HINSTANCE {
    RealShellExecuteExA(
        hwnd,
        operation,
        file,
        parameters,
        directory,
        return_buf,
        title,
        reserved,
        show,
        out_process,
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::CreateEventW;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::ptr::null;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    fn build_minimal_pe(machine: u16, characteristics: u16, opt_magic: u16) -> Vec<u8> {
        let mut buf = vec![0u8; 256];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        buf[0x40..0x44].copy_from_slice(b"PE\0\0");
        buf[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
        buf[0x54..0x56].copy_from_slice(&0x70u16.to_le_bytes());
        buf[0x56..0x58].copy_from_slice(&characteristics.to_le_bytes());
        buf[0x58..0x5A].copy_from_slice(&opt_magic.to_le_bytes());
        buf
    }

    #[test]
    fn resolves_and_orchestrates_guest_local_pe64_launches_and_handles() {
        let mount = ui::testing::Mount::new();
        let sub = mount.root.join("sub dir");
        fs::create_dir(&sub).unwrap();
        let work = mount.root.join("work cwd");
        fs::create_dir(&work).unwrap();

        let pe64 = build_minimal_pe(
            IMAGE_FILE_MACHINE_AMD64,
            IMAGE_FILE_EXECUTABLE_IMAGE,
            IMAGE_NT_OPTIONAL_HDR64_MAGIC,
        );
        fs::write(sub.join("tool app.exe"), &pe64).unwrap();
        fs::write(mount.root.join("bare_tool.exe"), &pe64).unwrap();

        unsafe {
            // 1. Wide quoted path with spaces + unaligned lphProcess + EXEC_NO_CONSOLE.
            let op_w = to_wide_z("open");
            let file_w = to_wide_z(r#""Q:\TestShell\sub dir\tool app.exe""#);
            let params_w = to_wide_z("--flag 123");
            let dir_w = to_wide_z(r"Q:\TestShell\work cwd");
            let title_w = to_wide_z("Child Title");
            let mut raw_out = [0xAAu8; 16];
            let out_ptr = raw_out.as_mut_ptr().add(1).cast::<HANDLE>();
            let mut captured_plan: Option<(String, String, String, Option<String>, u16, u32)> = None;
            let mut created_proc: HANDLE = null_mut();
            let mut created_thread: HANDLE = null_mut();

            let rc = execute_with_launcher(
                null_mut(),
                op_w.as_ptr().cast(),
                file_w.as_ptr().cast(),
                params_w.as_ptr().cast(),
                dir_w.as_ptr().cast(),
                title_w.as_ptr().cast(),
                true,
                1,
                out_ptr,
                EXEC_NO_CONSOLE,
                |plan| {
                    let target = std::fs::File::open(sub.join("tool app.exe")).unwrap();
                    assert!(matches!(
                        crate::kernel32::file::reserve_file_share(target.as_fd(), 0x4000_0000, 7),
                        Err(err::ERROR_SHARING_VIOLATION)
                    ));
                    captured_plan = Some((
                        plan.win_exe.clone(),
                        plan.cmdline.clone(),
                        plan.win_cwd.clone(),
                        plan.title.clone(),
                        plan.show,
                        plan.creation_flags,
                    ));
                    created_proc = CreateEventW(null_mut(), TRUE, FALSE, null());
                    created_thread = CreateEventW(null_mut(), TRUE, FALSE, null());
                    Ok((created_proc, created_thread))
                },
            );
            assert_eq!(rc as usize, SE_SUCCESS_HINSTANCE);
            assert_eq!(last_error(), err::ERROR_SUCCESS);
            let target = std::fs::File::open(sub.join("tool app.exe")).unwrap();
            assert!(crate::kernel32::file::reserve_file_share(target.as_fd(), 0x4000_0000, 7).is_ok());
            assert_eq!(raw_out[0], 0xAA);
            assert_eq!(raw_out[9], 0xAA);
            assert_eq!(out_ptr.read_unaligned(), created_proc);
            assert!(crate::handles::get(created_thread).is_none());
            assert!(crate::handles::get(created_proc).is_some());
            assert_eq!(CloseHandle(created_proc), TRUE);

            let (exe, cmd, cwd, title, show, cflags) = captured_plan.unwrap();
            assert_eq!(exe, r"Q:\TestShell\sub dir\tool app.exe");
            assert_eq!(cmd, r#""Q:\TestShell\sub dir\tool app.exe" --flag 123"#);
            assert_eq!(cwd, r"Q:\TestShell\work cwd");
            assert_eq!(title.as_deref(), Some("Child Title"));
            assert_eq!(show, 1);
            assert_eq!(cflags, 0);

            // 2. ANSI bare name without .exe resolved from lpDirectory, lphProcess == NULL
            //    must close both process and thread handles cleanly.
            let file_a = b"bare_tool\0";
            let dir_a = b"Q:\\TestShell\0";
            let mut proc_h: HANDLE = null_mut();
            let mut thread_h: HANDLE = null_mut();
            let mut got_cflags = 0u32;
            let rc = execute_with_launcher(
                null_mut(),
                null(),
                file_a.as_ptr(),
                null(),
                dir_a.as_ptr(),
                null(),
                false,
                5,
                null_mut(),
                EXEC_SEPARATE_VDM,
                |plan| {
                    assert_eq!(plan.win_exe, r"Q:\TestShell\bare_tool.exe");
                    assert_eq!(plan.cmdline, r#""Q:\TestShell\bare_tool.exe""#);
                    got_cflags = plan.creation_flags;
                    proc_h = CreateEventW(null_mut(), TRUE, FALSE, null());
                    thread_h = CreateEventW(null_mut(), TRUE, FALSE, null());
                    Ok((proc_h, thread_h))
                },
            );
            assert_eq!(rc as usize, SE_SUCCESS_HINSTANCE);
            assert_eq!(got_cflags, CREATE_NEW_CONSOLE);
            assert!(crate::handles::get(proc_h).is_none());
            assert!(crate::handles::get(thread_h).is_none());

            // 3. SW_HIDE sets CREATE_NO_WINDOW.
            let mut hide_cflags = 0u32;
            let rc = execute_with_launcher(
                null_mut(),
                null(),
                file_a.as_ptr(),
                null(),
                dir_a.as_ptr(),
                null(),
                false,
                0,
                null_mut(),
                0,
                |plan| {
                    hide_cflags = plan.creation_flags;
                    Ok((null_mut(), null_mut()))
                },
            );
            assert_eq!(rc as usize, SE_SUCCESS_HINSTANCE);
            assert_eq!(hide_cflags, CREATE_NO_WINDOW);
        }
    }

    #[test]
    fn rejects_non_local_non_pe64_bad_verbs_bad_flags_and_symlinks() {
        let mount = ui::testing::Mount::new();
        let pe64 = build_minimal_pe(
            IMAGE_FILE_MACHINE_AMD64,
            IMAGE_FILE_EXECUTABLE_IMAGE,
            IMAGE_NT_OPTIONAL_HDR64_MAGIC,
        );
        let pe32 = build_minimal_pe(0x014C, IMAGE_FILE_EXECUTABLE_IMAGE, 0x010B);
        let dll64 = build_minimal_pe(
            IMAGE_FILE_MACHINE_AMD64,
            IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_DLL,
            IMAGE_NT_OPTIONAL_HDR64_MAGIC,
        );

        let valid_exe = mount.root.join("ok.exe");
        fs::write(&valid_exe, &pe64).unwrap();
        fs::write(mount.root.join("pe32.exe"), &pe32).unwrap();
        fs::write(mount.root.join("lib.exe"), &dll64).unwrap();
        fs::write(mount.root.join("text.exe"), b"#!/bin/sh\necho hi\n").unwrap();
        fs::write(mount.root.join("note.txt"), b"hello").unwrap();
        fs::write(mount.root.join("run.bat"), b"@echo off\r\n").unwrap();
        let sub = mount.root.join("folder");
        fs::create_dir(&sub).unwrap();
        symlink(&valid_exe, mount.root.join("link.exe")).unwrap();
        symlink(&sub, mount.root.join("dirlink")).unwrap();

        unsafe {
            let dir_w = to_wide_z(r"Q:\TestShell");
            let ok_w = to_wide_z(r"Q:\TestShell\ok.exe");
            let sentinel = 0x55usize as HANDLE;

            // Bad flags on both RealShellExecuteExW and RealShellExecuteExA
            let mut out = sentinel;
            let rc = RealShellExecuteExW(
                null_mut(),
                null(),
                ok_w.as_ptr(),
                null(),
                dir_w.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                &mut out,
                0x4,
            );
            assert_eq!(rc as usize, SE_ERR_ACCESSDENIED);
            assert_eq!(last_error(), err::ERROR_INVALID_FLAGS);
            assert!(out.is_null());

            let ok_a = b"Q:\\TestShell\\ok.exe\0";
            let dir_a_init = b"Q:\\TestShell\0";
            let mut ret_a = *b"KEEP\0";
            out = sentinel;
            let rc = RealShellExecuteExA(
                null_mut(),
                null(),
                ok_a.as_ptr(),
                null(),
                dir_a_init.as_ptr(),
                ret_a.as_mut_ptr(),
                null(),
                null_mut(),
                1,
                &mut out,
                0x8000_0000,
            );
            assert_eq!(rc as usize, SE_ERR_ACCESSDENIED);
            assert_eq!(last_error(), err::ERROR_INVALID_FLAGS);
            assert!(out.is_null());
            assert_eq!(&ret_a, b"KEEP\0");

            // Invalid HWND
            out = sentinel;
            let rc = RealShellExecuteW(
                0x12345usize as HWND,
                null(),
                ok_w.as_ptr(),
                null(),
                dir_w.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                &mut out,
            );
            assert_eq!(rc as usize, SE_ERR_ACCESSDENIED);
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert!(out.is_null());

            // Disallowed verbs ("runas" -> ACCESS_DENIED, "print" -> NO_ASSOCIATION)
            let runas_w = to_wide_z("runas");
            out = sentinel;
            let rc = RealShellExecuteW(
                null_mut(),
                runas_w.as_ptr(),
                ok_w.as_ptr(),
                null(),
                dir_w.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                &mut out,
            );
            assert_eq!(rc as usize, SE_ERR_ACCESSDENIED);
            assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            assert!(out.is_null());

            let print_w = to_wide_z("print");
            out = sentinel;
            let rc = RealShellExecuteW(
                null_mut(),
                print_w.as_ptr(),
                ok_w.as_ptr(),
                null(),
                dir_w.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                &mut out,
            );
            assert_eq!(rc as usize, SE_ERR_NOASSOC);
            assert_eq!(last_error(), ERROR_NO_ASSOCIATION);
            assert!(out.is_null());

            // URI schemes, namespace, UNC, device paths, Z:\ host root, symlinks, non-exe, bad PE
            let cases: &[(&str, usize, u32)] = &[
                ("", SE_ERR_FNF, err::ERROR_FILE_NOT_FOUND),
                ("https://example.com/a.exe", SE_ERR_NOASSOC, ERROR_NO_ASSOCIATION),
                ("file:///bin/sh", SE_ERR_NOASSOC, ERROR_NO_ASSOCIATION),
                ("mailto:a@b.example", SE_ERR_NOASSOC, ERROR_NO_ASSOCIATION),
                ("ms-settings:apps", SE_ERR_NOASSOC, ERROR_NO_ASSOCIATION),
                ("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", SE_ERR_NOASSOC, ERROR_NO_ASSOCIATION),
                (r"\\server\share\app.exe", SE_ERR_ACCESSDENIED, err::ERROR_ACCESS_DENIED),
                ("//server/share/app.exe", SE_ERR_ACCESSDENIED, err::ERROR_ACCESS_DENIED),
                (r"\\?\Q:\TestShell\ok.exe", SE_ERR_ACCESSDENIED, err::ERROR_ACCESS_DENIED),
                (r"\??\Q:\TestShell\ok.exe", SE_ERR_ACCESSDENIED, err::ERROR_ACCESS_DENIED),
                (r"Q:\TestShell\ok.exe:ads", SE_ERR_PNF, err::ERROR_INVALID_NAME),
                (r#""Q:\TestShell\ok.exe" --inject"#, SE_ERR_PNF, err::ERROR_INVALID_NAME),
                (r"Q:\TestShell\note.txt", SE_ERR_NOASSOC, ERROR_NO_ASSOCIATION),
                (r"Q:\TestShell\run.bat", SE_ERR_NOASSOC, ERROR_NO_ASSOCIATION),
                (r"Q:\TestShell\folder", SE_ERR_ACCESSDENIED, err::ERROR_ACCESS_DENIED),
                (r"Q:\TestShell\link.exe", SE_ERR_ACCESSDENIED, err::ERROR_ACCESS_DENIED),
                (r"Q:\TestShell\pe32.exe", SE_ERR_BAD_FORMAT, err::ERROR_BAD_EXE_FORMAT),
                (r"Q:\TestShell\lib.exe", SE_ERR_BAD_FORMAT, err::ERROR_BAD_EXE_FORMAT),
                (r"Q:\TestShell\text.exe", SE_ERR_BAD_FORMAT, err::ERROR_BAD_EXE_FORMAT),
                (r"Q:\TestShell\missing.exe", SE_ERR_FNF, err::ERROR_FILE_NOT_FOUND),
            ];
            for &(target, expect_se, expect_err) in cases {
                let target_w = to_wide_z(target);
                out = sentinel;
                let rc = RealShellExecuteW(
                    null_mut(),
                    null(),
                    target_w.as_ptr(),
                    null(),
                    dir_w.as_ptr(),
                    null_mut(),
                    null(),
                    null_mut(),
                    1,
                    &mut out,
                );
                assert_eq!(rc as usize, expect_se, "target={target}");
                assert_eq!(last_error(), expect_err, "target={target}");
                assert!(out.is_null(), "target={target}");
            }

            // Symlink working directory rejected.
            let dirlink_w = to_wide_z(r"Q:\TestShell\dirlink");
            out = sentinel;
            let rc = RealShellExecuteW(
                null_mut(),
                null(),
                ok_w.as_ptr(),
                null(),
                dirlink_w.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                &mut out,
            );
            assert_eq!(rc as usize, SE_ERR_ACCESSDENIED);
            assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            assert!(out.is_null());

            // Missing working directory rejected with ERROR_DIRECTORY.
            let nodir_w = to_wide_z(r"Q:\TestShell\no_such_dir");
            out = sentinel;
            let rc = RealShellExecuteW(
                null_mut(),
                null(),
                ok_w.as_ptr(),
                null(),
                nodir_w.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                &mut out,
            );
            assert_eq!(rc as usize, SE_ERR_PNF);
            assert_eq!(last_error(), ERROR_DIRECTORY);
            assert!(out.is_null());

            // Invalid UTF-8 in A and lone UTF-16 surrogate in W rejected.
            let bad_utf8: &[u8] = &[0xFF, 0xFE, b'.', b'e', b'x', b'e', 0];
            let dir_a = b"Q:\\TestShell\0";
            out = sentinel;
            let rc = RealShellExecuteA(
                null_mut(),
                null(),
                bad_utf8.as_ptr(),
                null(),
                dir_a.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                &mut out,
            );
            assert!((rc as usize) <= 32);
            assert_eq!(last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
            assert!(out.is_null());

            let bad_utf16: &[u16] = &[0xD800, b'.' as u16, b'e' as u16, b'x' as u16, b'e' as u16, 0];
            out = sentinel;
            let rc = RealShellExecuteW(
                null_mut(),
                null(),
                bad_utf16.as_ptr(),
                null(),
                dir_w.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                &mut out,
            );
            assert!((rc as usize) <= 32);
            assert_eq!(last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
            assert!(out.is_null());

            // Unwritable lphProcess and unreadable lpFile fail cleanly with ERROR_NOACCESS.
            let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old = 0u32;
            assert_eq!(VirtualProtect(page, 4096, PAGE_READONLY, &mut old), TRUE);
            let rc = RealShellExecuteW(
                null_mut(),
                null(),
                ok_w.as_ptr(),
                null(),
                dir_w.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                page.cast(),
            );
            assert_eq!(rc as usize, SE_ERR_ACCESSDENIED);
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            assert_eq!(VirtualProtect(page, 4096, PAGE_NOACCESS, &mut old), TRUE);
            out = sentinel;
            let rc = RealShellExecuteW(
                null_mut(),
                null(),
                page.cast(),
                null(),
                dir_w.as_ptr(),
                null_mut(),
                null(),
                null_mut(),
                1,
                &mut out,
            );
            assert_eq!(rc as usize, SE_ERR_ACCESSDENIED);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert!(out.is_null());
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
        }
    }
}
