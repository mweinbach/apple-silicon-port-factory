//! Scoped local implementation of `kernel32!PrivMoveFileIdentityW`.
//!
//! Contract and flag definitions follow ReactOS
//! `dll/win32/kernel32/client/file/move.c` and
//! `dll/win32/kernel32/include/kernel32.h`:
//! - `PRIV_DELETE_ON_SUCCESS` (`0x1`): delete the source file after identity
//!   transfer succeeds.
//! - `PRIV_ALLOW_NON_TRACKABLE` (`0x2`): allow completing without Distributed
//!   Link Tracking (`TrkWks`) / NTFS object-ID transfer.
//!
//! Supported subset: two distinct existing regular guest VFS files with flag
//! `2` (`PRIV_ALLOW_NON_TRACKABLE`) or `3` (`PRIV_ALLOW_NON_TRACKABLE |
//! PRIV_DELETE_ON_SUCCESS`). Copies creation time onto the validated
//! destination descriptor via Darwin `fsetattrlist(ATTR_CMN_CRTIME)` without
//! replacing destination bytes or other timestamps, verifies the resulting
//! birth time exactly, refreshes `file::attrs` birth-time tracking, and
//! deletes the pinned source file only after transfer succeeds for flag `3`.
//!
//! Unsupported cases (tracking-required flags `0`/`1`, unknown flags, missing
//! files, symlinks, directories, devices, same-inode/hard-link aliases,
//! out-of-mount or protected paths, or non-Apple hosts without `fsetattrlist`)
//! fail cleanly without mutating either file.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::guest;
use crate::types::{err, BOOL, LPCWSTR, TRUE};

#[cfg(target_vendor = "apple")]
use crate::kernel32::file;
#[cfg(target_vendor = "apple")]
use crate::path;
#[cfg(target_vendor = "apple")]
use crate::types::{errno_to_win32, last_errno};
#[cfg(target_vendor = "apple")]
use std::fs::File;
#[cfg(target_vendor = "apple")]
use std::os::fd::AsFd;
#[cfg(target_vendor = "apple")]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
#[cfg(target_vendor = "apple")]
use std::os::unix::io::AsRawFd;
#[cfg(target_vendor = "apple")]
use std::path::Path;

pub(super) const PRIV_DELETE_ON_SUCCESS: u32 = 0x0000_0001;
pub(super) const PRIV_ALLOW_NON_TRACKABLE: u32 = 0x0000_0002;
const KNOWN_FLAGS: u32 = PRIV_DELETE_ON_SUCCESS | PRIV_ALLOW_NON_TRACKABLE;

const MAX_GUEST_PATH_WCHARS: usize = 32_768;

#[cfg(target_vendor = "apple")]
const DELETE_ACCESS: u32 = 0x0001_0000;
#[cfg(target_vendor = "apple")]
const FILE_SHARE_ALL: u32 = 0x0000_0007;

#[cfg(target_vendor = "apple")]
const ATTR_BIT_MAP_COUNT: u16 = 5;
#[cfg(target_vendor = "apple")]
const ATTR_CMN_CRTIME: u32 = 0x0000_0200;

#[cfg(target_vendor = "apple")]
#[repr(C)]
struct AttrList {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

#[cfg(target_vendor = "apple")]
extern "C" {
    fn fsetattrlist(
        fd: libc::c_int,
        attr_list: *mut std::ffi::c_void,
        attr_buf: *mut std::ffi::c_void,
        attr_buf_size: libc::size_t,
        options: libc::c_uint,
    ) -> libc::c_int;
}

unsafe fn read_guest_path(ptr: LPCWSTR) -> Result<String, u32> {
    let units = guest::wide(ptr, MAX_GUEST_PATH_WCHARS)?;
    String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_NAME)
}

pub(in crate::kernel32) unsafe fn move_file_identity(
    old_file_name: LPCWSTR,
    new_file_name: LPCWSTR,
    flags: u32,
) -> BOOL {
    if old_file_name.is_null() || new_file_name.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if flags & !KNOWN_FLAGS != 0 {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if flags & PRIV_ALLOW_NON_TRACKABLE == 0 {
        // No host Distributed Link Tracking service / NTFS object-ID transfer.
        return guest::fail(err::ERROR_NOT_SUPPORTED);
    }
    let old_path = match read_guest_path(old_file_name) {
        Ok(s) => s,
        Err(code) => return guest::fail(code),
    };
    let new_path = match read_guest_path(new_file_name) {
        Ok(s) => s,
        Err(code) => return guest::fail(code),
    };
    match move_file_identity_impl(&old_path, &new_path, flags) {
        Ok(()) => TRUE,
        Err(code) => guest::fail(code),
    }
}

#[cfg(not(target_vendor = "apple"))]
fn move_file_identity_impl(_old_path: &str, _new_path: &str, _flags: u32) -> Result<(), u32> {
    Err(err::ERROR_NOT_SUPPORTED)
}

#[cfg(target_vendor = "apple")]
struct OpenedGuestFile {
    win_abs: String,
    file: File,
    meta: std::fs::Metadata,
    stat: libc::stat,
}

#[cfg(target_vendor = "apple")]
fn map_errno(code: i32) -> u32 {
    if code == libc::ENOTSUP || code == libc::EOPNOTSUPP || code == libc::ELOOP {
        return err::ERROR_NOT_SUPPORTED;
    }
    errno_to_win32(code)
}

#[cfg(target_vendor = "apple")]
fn map_io_err(e: &std::io::Error) -> u32 {
    e.raw_os_error()
        .map(map_errno)
        .unwrap_or(err::ERROR_INVALID_FUNCTION)
}

#[cfg(target_vendor = "apple")]
fn not_found_err(host: &Path) -> u32 {
    if host.parent().map_or(true, |d| d.is_dir()) {
        err::ERROR_FILE_NOT_FOUND
    } else {
        err::ERROR_PATH_NOT_FOUND
    }
}

#[cfg(target_vendor = "apple")]
fn map_path_io_err(host: &Path, e: &std::io::Error) -> u32 {
    match e.raw_os_error() {
        Some(libc::ENOENT | libc::ENOTDIR) => not_found_err(host),
        Some(other) => map_errno(other),
        None => err::ERROR_INVALID_FUNCTION,
    }
}

#[cfg(target_vendor = "apple")]
fn is_special_device_path(raw: &str) -> bool {
    if path::is_volume_guid_path(raw) {
        return true;
    }
    let up = raw.replace('/', "\\").to_ascii_uppercase();
    up.starts_with(r"\\.\")
        || up.starts_with(r"\\?\PIPE\")
        || up.starts_with(r"\\?\MAILSLOT\")
}

#[cfg(target_vendor = "apple")]
fn fstat_fd(fd: libc::c_int) -> Result<libc::stat, u32> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(map_errno(last_errno()));
    }
    Ok(st)
}

#[cfg(target_vendor = "apple")]
fn exact_birth_time(st: &libc::stat) -> Option<libc::timespec> {
    let sec = st.st_birthtime as i64;
    let nsec = st.st_birthtime_nsec as i64;
    // APFS wraps negative birth times and file::meta_times falls back to ctime
    // when st_birthtime == 0, so require a positive Unix birth timestamp.
    if sec <= 0 || !(0..1_000_000_000).contains(&nsec) {
        return None;
    }
    Some(libc::timespec {
        tv_sec: sec as libc::time_t,
        tv_nsec: nsec as libc::c_long,
    })
}

#[cfg(target_vendor = "apple")]
fn set_birth_time(fd: libc::c_int, ts: libc::timespec) -> Result<(), u32> {
    let mut alist = AttrList {
        bitmapcount: ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: ATTR_CMN_CRTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut value = ts;
    let rc = unsafe {
        fsetattrlist(
            fd,
            (&mut alist as *mut AttrList).cast(),
            (&mut value as *mut libc::timespec).cast(),
            std::mem::size_of::<libc::timespec>(),
            0,
        )
    };
    if rc != 0 {
        return Err(map_errno(last_errno()));
    }
    Ok(())
}

#[cfg(target_vendor = "apple")]
fn open_regular_guest_file(raw_guest: &str, for_delete: bool) -> Result<OpenedGuestFile, u32> {
    if raw_guest.is_empty() {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    if path::device_name(raw_guest).is_some() || is_special_device_path(raw_guest) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let win_abs = path::absolute(raw_guest);
    let host = file::host_path(&win_abs)?;
    if path::is_protected_host_write(&host)
        || (for_delete && path::is_protected_host_remove_or_rename(&host))
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let sym = std::fs::symlink_metadata(&host).map_err(|e| map_path_io_err(&host, &e))?;
    if sym.file_type().is_symlink() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if !sym.is_file() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&host)
        .map_err(|e| map_path_io_err(&host, &e))?;
    if path::is_protected_fd(file.as_raw_fd()) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let meta = file.metadata().map_err(|e| map_io_err(&e))?;
    let stat = fstat_fd(file.as_raw_fd())?;
    if !meta.is_file() || (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if (stat.st_dev as u64, stat.st_ino as u64) != (meta.dev(), meta.ino()) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    super::attrs::validate_open_file(&file, &win_abs, &meta)?;
    if for_delete
        && (meta.mode() & 0o200 == 0
            || win_abs
                .trim_end_matches('\\')
                .eq_ignore_ascii_case(path::cwd().trim_end_matches('\\')))
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(OpenedGuestFile {
        win_abs,
        file,
        meta,
        stat,
    })
}

#[cfg(target_vendor = "apple")]
fn move_file_identity_impl(old_path: &str, new_path: &str, flags: u32) -> Result<(), u32> {
    let delete_on_success = flags & PRIV_DELETE_ON_SUCCESS != 0;
    let src = open_regular_guest_file(old_path, delete_on_success)?;
    let dst = open_regular_guest_file(new_path, false)?;

    // Reject same file, case-insensitive aliases, and hard links to the same inode.
    if (src.meta.dev(), src.meta.ino()) == (dst.meta.dev(), dst.meta.ino()) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }

    let src_birth = exact_birth_time(&src.stat).ok_or(err::ERROR_NOT_SUPPORTED)?;
    let dst_old_birth = exact_birth_time(&dst.stat);

    // Preflight DELETE share compatibility before mutating destination metadata.
    let _src_delete_lease = if delete_on_success {
        Some(file::reserve_file_share(
            src.file.as_fd(),
            DELETE_ACCESS,
            FILE_SHARE_ALL,
        )?)
    } else {
        None
    };

    set_birth_time(dst.file.as_raw_fd(), src_birth)?;
    let after_stat = fstat_fd(dst.file.as_raw_fd())?;
    let applied = exact_birth_time(&after_stat);
    if applied.map(|t| (t.tv_sec, t.tv_nsec)) != Some((src_birth.tv_sec, src_birth.tv_nsec)) {
        if let Some(prev) = dst_old_birth {
            let _ = set_birth_time(dst.file.as_raw_fd(), prev);
        }
        super::attrs::refresh_birth(&dst.file, &dst.meta);
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    super::attrs::refresh_birth(&dst.file, &dst.meta);

    if delete_on_success {
        if let Err(code) = super::sharing::remove_pinned(&src.win_abs, &src.file) {
            if let Some(prev) = dst_old_birth {
                let dst_after_meta = dst.file.metadata().ok();
                if set_birth_time(dst.file.as_raw_fd(), prev).is_ok() {
                    if let Some(ref mid) = dst_after_meta {
                        super::attrs::refresh_birth(&dst.file, mid);
                    }
                }
            }
            return Err(code);
        }
    }

    Ok(())
}

#[cfg(all(test, target_vendor = "apple"))]
mod tests {
    use crate::kernel32::legacy_ext::PrivMoveFileIdentityW;
    use super::*;
    use crate::kernel32::file::{
        CreateFileW, CreateHardLinkW, GetFileAttributesW, GetFileTime, SetFileAttributesW,
        SetFileTime, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
        INVALID_FILE_ATTRIBUTES, INVALID_HANDLE_VALUE,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::strings::to_wide_z;
    use crate::teb;
    use crate::types::{unix_to_filetime, FALSE, FILETIME, HANDLE};
    use std::ptr::{null, null_mut};

    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0000_0100;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_RW_DELETE: u32 = 0x0000_0007;
    const OPEN_EXISTING: u32 = 3;

    fn write_unaligned_wide(buf: &mut [u8], offset: usize, text: &str) -> LPCWSTR {
        let units = to_wide_z(text);
        for (i, unit) in units.into_iter().enumerate() {
            let pos = offset + i * 2;
            buf[pos..pos + 2].copy_from_slice(&unit.to_le_bytes());
        }
        buf.as_ptr().wrapping_add(offset).cast()
    }

    unsafe fn query_times(win_path: &str) -> (u64, u64) {
        let w = to_wide_z(win_path);
        let h: HANDLE = CreateFileW(
            w.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_RW_DELETE,
            null_mut(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE, "open {win_path}");
        let mut c = FILETIME::default();
        let mut wtime = FILETIME::default();
        assert_eq!(GetFileTime(h, &mut c, null_mut(), &mut wtime), TRUE);
        assert_eq!(CloseHandle(h), TRUE);
        (c.to_u64(), wtime.to_u64())
    }

    unsafe fn set_write_time(win_path: &str, ft: u64) {
        let w = to_wide_z(win_path);
        let h: HANDLE = CreateFileW(
            w.as_ptr(),
            FILE_WRITE_ATTRIBUTES,
            FILE_SHARE_RW_DELETE,
            null_mut(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE, "open write attrs {win_path}");
        let val = FILETIME::from_u64(ft);
        assert_eq!(SetFileTime(h, null(), null(), &val), TRUE);
        assert_eq!(CloseHandle(h), TRUE);
    }

    #[test]
    fn priv_move_file_identity_copies_birth_time_preserves_bytes_attrs_and_deletes_safely() {
        let mount = crate::path::tests::temp_mount(r"Q:\priv-id-pos");
        let src_host = mount.root.join("src.bin");
        let dst_host = mount.root.join("dst.bin");
        let dst2_host = mount.root.join("dst2.bin");
        let newer_host = mount.root.join("newer.bin");
        std::fs::write(&src_host, b"source-bytes-only").unwrap();
        std::fs::write(&dst_host, b"destination-bytes-preserved").unwrap();
        std::fs::write(&dst2_host, b"second-destination-bytes").unwrap();
        std::fs::write(&newer_host, b"newer-source-bytes").unwrap();

        let src_win = r"Q:\priv-id-pos\src.bin";
        let dst_win = r"Q:\priv-id-pos\dst.bin";
        let dst2_win = r"Q:\priv-id-pos\dst2.bin";
        let newer_win = r"Q:\priv-id-pos\newer.bin";

        unsafe {
            // Pull src's birth time back to 2020-01-01 via write time (Darwin pulls birth time).
            let older_ft = unix_to_filetime(1_577_836_800, 123_456_700);
            set_write_time(src_win, older_ft);

            let (src_c, _) = query_times(src_win);
            let (dst_c_before, dst_w_before) = query_times(dst_win);
            let (dst2_c_before, dst2_w_before) = query_times(dst2_win);
            let (newer_c, _) = query_times(newer_win);
            assert_eq!(src_c, older_ft);
            assert_ne!(src_c, dst_c_before);
            assert_ne!(src_c, dst2_c_before);
            assert_ne!(src_c, newer_c);

            // Set hidden + system DOS attribute overrides on dst before changing its birth time.
            let dst_w = to_wide_z(dst_win);
            let dos_mask = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
            assert_eq!(SetFileAttributesW(dst_w.as_ptr(), dos_mask), TRUE);
            assert_eq!(GetFileAttributesW(dst_w.as_ptr()) & dos_mask, dos_mask);

            // Flag 2 (PRIV_ALLOW_NON_TRACKABLE) with unaligned UTF-16 pointers.
            let mut raw_src = [0xaau8; 160];
            let mut raw_dst = [0xbbu8; 160];
            let odd_src = write_unaligned_wide(&mut raw_src, 1, src_win);
            let odd_dst = write_unaligned_wide(&mut raw_dst, 1, dst_win);
            assert_eq!(
                PrivMoveFileIdentityW(odd_src, odd_dst, PRIV_ALLOW_NON_TRACKABLE),
                TRUE
            );
            assert_eq!(std::fs::read(&src_host).unwrap(), b"source-bytes-only");
            assert_eq!(
                std::fs::read(&dst_host).unwrap(),
                b"destination-bytes-preserved"
            );
            let (dst_c_after, dst_w_after) = query_times(dst_win);
            assert_eq!(dst_c_after, src_c);
            assert_eq!(dst_w_after, dst_w_before);
            // Birth-time refresh must preserve attrs::OVERRIDES on dst.
            assert_eq!(GetFileAttributesW(dst_w.as_ptr()) & dos_mask, dos_mask);

            // Move birth time forward (later than dst's current birth time) without altering mtime.
            let newer_w = to_wide_z(newer_win);
            assert_eq!(
                PrivMoveFileIdentityW(newer_w.as_ptr(), dst_w.as_ptr(), PRIV_ALLOW_NON_TRACKABLE),
                TRUE
            );
            let (dst_c_fwd, dst_w_fwd) = query_times(dst_win);
            assert_eq!(dst_c_fwd, newer_c);
            assert_eq!(dst_w_fwd, dst_w_before);
            assert_eq!(
                std::fs::read(&dst_host).unwrap(),
                b"destination-bytes-preserved"
            );
            assert_eq!(GetFileAttributesW(dst_w.as_ptr()) & dos_mask, dos_mask);

            // Flag 3 (PRIV_ALLOW_NON_TRACKABLE | PRIV_DELETE_ON_SUCCESS):
            // copies creation time to dst2, preserves dst2 bytes, and deletes src.
            let src_w = to_wide_z(src_win);
            let dst2_w = to_wide_z(dst2_win);
            assert_eq!(
                PrivMoveFileIdentityW(
                    src_w.as_ptr(),
                    dst2_w.as_ptr(),
                    PRIV_ALLOW_NON_TRACKABLE | PRIV_DELETE_ON_SUCCESS
                ),
                TRUE
            );
            assert!(!src_host.exists());
            assert_eq!(GetFileAttributesW(src_w.as_ptr()), INVALID_FILE_ATTRIBUTES);
            assert_eq!(
                std::fs::read(&dst2_host).unwrap(),
                b"second-destination-bytes"
            );
            let (dst2_c_after, dst2_w_after) = query_times(dst2_win);
            assert_eq!(dst2_c_after, src_c);
            assert_eq!(dst2_w_after, dst2_w_before);
        }
    }

    #[test]
    fn priv_move_file_identity_rejects_unsupported_and_unsafe_cases_without_mutation() {
        let mount = crate::path::tests::temp_mount(r"Q:\priv-id-neg");
        let outside = crate::path::tests::temp_mount(r"R:\priv-id-out");

        let src_host = mount.root.join("src.bin");
        let dst_host = mount.root.join("dst.bin");
        let ro_host = mount.root.join("readonly.bin");
        let sub_dir = mount.root.join("folder");
        let out_file = outside.root.join("victim.bin");

        std::fs::write(&src_host, b"src-keep").unwrap();
        std::fs::write(&dst_host, b"dst-keep").unwrap();
        std::fs::write(&ro_host, b"ro-keep").unwrap();
        std::fs::create_dir(&sub_dir).unwrap();
        std::fs::write(&out_file, b"outside-keep").unwrap();
        std::os::unix::fs::symlink(&src_host, mount.root.join("leaf-link")).unwrap();
        std::os::unix::fs::symlink(&outside.root, mount.root.join("escape-dir")).unwrap();

        let src_win = r"Q:\priv-id-neg\src.bin";
        let dst_win = r"Q:\priv-id-neg\dst.bin";
        let ro_win = r"Q:\priv-id-neg\readonly.bin";
        let hard_win = r"Q:\priv-id-neg\hard.bin";
        let dir_win = r"Q:\priv-id-neg\folder";
        let link_win = r"Q:\priv-id-neg\leaf-link";
        let escape_win = r"Q:\priv-id-neg\escape-dir\victim.bin";
        let missing_win = r"Q:\priv-id-neg\missing.bin";

        let src_w = to_wide_z(src_win);
        let dst_w = to_wide_z(dst_win);
        let ro_w = to_wide_z(ro_win);
        let hard_w = to_wide_z(hard_win);
        let dir_w = to_wide_z(dir_win);
        let link_w = to_wide_z(link_win);
        let escape_w = to_wide_z(escape_win);
        let missing_w = to_wide_z(missing_win);
        let empty_w = to_wide_z("");
        let nul_w = to_wide_z("NUL");
        let raw_unix_w = to_wide_z(&src_host.to_string_lossy());

        unsafe {
            let older_ft = unix_to_filetime(1_577_836_800, 0);
            set_write_time(src_win, older_ft);
            set_write_time(ro_win, older_ft);

            let (dst_c0, dst_w0) = query_times(dst_win);
            let (out_c0, _) = query_times(r"R:\priv-id-out\victim.bin");
            assert_ne!(older_ft, dst_c0);
            assert_ne!(older_ft, out_c0);

            // Null / inaccessible pointers and unknown flags.
            assert_eq!(PrivMoveFileIdentityW(null(), dst_w.as_ptr(), 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                PrivMoveFileIdentityW(usize::MAX as LPCWSTR, dst_w.as_ptr(), 2),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                PrivMoveFileIdentityW(src_w.as_ptr(), dst_w.as_ptr(), 0x100),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Tracking-required flags 0 and 1 must fail without mutation.
            for flags in [0u32, PRIV_DELETE_ON_SUCCESS] {
                assert_eq!(
                    PrivMoveFileIdentityW(src_w.as_ptr(), dst_w.as_ptr(), flags),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert!(src_host.exists());
                assert_eq!(query_times(dst_win), (dst_c0, dst_w0));
            }

            // Empty, device, raw host path, and missing files.
            assert_eq!(PrivMoveFileIdentityW(empty_w.as_ptr(), dst_w.as_ptr(), 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_PATH_NOT_FOUND);
            assert_eq!(PrivMoveFileIdentityW(nul_w.as_ptr(), dst_w.as_ptr(), 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                PrivMoveFileIdentityW(raw_unix_w.as_ptr(), dst_w.as_ptr(), 2),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_PATH_NOT_FOUND);
            assert_eq!(
                PrivMoveFileIdentityW(src_w.as_ptr(), missing_w.as_ptr(), 2),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            // Same file and hard-link alias to same inode must fail even with delete flag.
            assert_eq!(CreateHardLinkW(hard_w.as_ptr(), src_w.as_ptr(), null_mut()), TRUE);
            assert_eq!(PrivMoveFileIdentityW(src_w.as_ptr(), src_w.as_ptr(), 3), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(PrivMoveFileIdentityW(src_w.as_ptr(), hard_w.as_ptr(), 3), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(src_host.exists());

            // Directory, leaf symlink, and mount-escaping directory symlink.
            assert_eq!(PrivMoveFileIdentityW(dir_w.as_ptr(), dst_w.as_ptr(), 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(PrivMoveFileIdentityW(src_w.as_ptr(), dir_w.as_ptr(), 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(PrivMoveFileIdentityW(link_w.as_ptr(), dst_w.as_ptr(), 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(PrivMoveFileIdentityW(src_w.as_ptr(), escape_w.as_ptr(), 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(query_times(r"R:\priv-id-out\victim.bin").0, out_c0);
            assert_eq!(std::fs::read(&out_file).unwrap(), b"outside-keep");

            // Read-only source with flag 3 must fail before mutating dst.
            assert_eq!(SetFileAttributesW(ro_w.as_ptr(), FILE_ATTRIBUTE_READONLY), TRUE);
            assert_eq!(PrivMoveFileIdentityW(ro_w.as_ptr(), dst_w.as_ptr(), 3), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert!(ro_host.exists());
            assert_eq!(query_times(dst_win), (dst_c0, dst_w0));
            assert_eq!(
                SetFileAttributesW(ro_w.as_ptr(), file::FILE_ATTRIBUTE_NORMAL),
                TRUE
            );

            // Source open without FILE_SHARE_DELETE with flag 3 must fail before mutating dst.
            let lock_h = CreateFileW(
                src_w.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(lock_h, INVALID_HANDLE_VALUE);
            assert_eq!(PrivMoveFileIdentityW(src_w.as_ptr(), dst_w.as_ptr(), 3), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert!(src_host.exists());
            assert_eq!(query_times(dst_win), (dst_c0, dst_w0));
            assert_eq!(CloseHandle(lock_h), TRUE);

            // Verify dst and src bytes remained completely untouched across all failures.
            assert_eq!(std::fs::read(&src_host).unwrap(), b"src-keep");
            assert_eq!(std::fs::read(&dst_host).unwrap(), b"dst-keep");
        }
    }
}
