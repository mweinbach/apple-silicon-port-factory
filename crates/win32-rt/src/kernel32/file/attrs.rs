//! DOS attributes. Adapted from Wine 12.0-rc2,
//! dlls/ntdll/unix/file.c (fd_set_file_info and get_file_info).
//! Copyright 1993 Erik Bos, 1996, 2004 Alexandre Julliard, 2003 Eric Pouech.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Keep hidden/system and the shell's directory read-only marker in this
//! process. Never write host Finder metadata or make the directory unwritable.
//! Use the mounted file identity so case aliases, handles, renames and hard
//! links all see the same bits. Birth time guards against inode reuse.

use super::*;

pub(super) const MASK: u32 = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;

type Identity = (u64, u64);
type Birth = (i64, i64);

struct Attributes {
    birth: Birth,
    flags: u32,
}

static OVERRIDES: OnceLock<Mutex<HashMap<Identity, Attributes>>> = OnceLock::new();

// A Windows link is typed at creation, even when dangling. POSIX links
// have no such bit. Keep the distinction on the link inode, never the target.
type LinkKinds = HashMap<Identity, (Birth, bool)>;
static LINK_KINDS: OnceLock<Mutex<LinkKinds>> = OnceLock::new();

pub(super) fn remember_link(host: &Path, directory: bool) {
    if let Ok(m) = host.symlink_metadata() {
        if m.is_symlink() {
            LINK_KINDS
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .unwrap()
                .insert((m.dev(), m.ino()), (birth(&m), directory));
        }
    }
}

pub(super) fn forget_link(st: &libc::stat) {
    if let Some(table) = LINK_KINDS.get() {
        table
            .lock()
            .unwrap()
            .remove(&(st.st_dev as u64, st.st_ino as u64));
    }
}

pub(super) fn link_is_directory(host: &Path, m: &std::fs::Metadata) -> bool {
    if let Some(table) = LINK_KINDS.get() {
        if let Some((born, directory)) = table.lock().unwrap().get(&(m.dev(), m.ino())) {
            if *born == birth(m) {
                return *directory;
            }
        }
    }
    // Pre-existing host links have no Windows type. Only inspect a target
    // visible inside the same guest mount.
    path::to_win(host)
        .and_then(|win| mounted_path(host, &win).ok())
        .is_some_and(|actual| actual.is_dir())
}

pub(super) fn entry(host: &Path, m: &std::fs::Metadata, name: &str) -> u32 {
    let mut flags = meta_attrs(m, name);
    if m.is_symlink() {
        flags |= FILE_ATTRIBUTE_REPARSE_POINT;
        if link_is_directory(host, m) {
            flags = (flags & !FILE_ATTRIBUTE_ARCHIVE) | FILE_ATTRIBUTE_DIRECTORY;
        }
    }
    flags
}

fn birth(m: &std::fs::Metadata) -> Birth {
    #[cfg(target_vendor = "apple")]
    {
        (m.st_birthtime(), m.st_birthtime_nsec())
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = m;
        (0, 0)
    }
}

fn mask(is_dir: bool) -> u32 {
    if is_dir {
        MASK | FILE_ATTRIBUTE_READONLY
    } else {
        MASK
    }
}

fn overlay(id: Identity, created: Birth, defaults: u32) -> u32 {
    if let Some(table) = OVERRIDES.get() {
        if let Some(entry) = table.lock().unwrap().get(&id) {
            if created == entry.birth {
                return (defaults & !mask(defaults & FILE_ATTRIBUTE_DIRECTORY != 0)) | entry.flags;
            }
        }
    }
    defaults
}

pub(super) fn for_metadata(m: &std::fs::Metadata, defaults: u32) -> u32 {
    if OVERRIDES.get().is_none() {
        return defaults;
    }
    overlay((m.dev(), m.ino()), birth(m), defaults)
}

pub(super) fn for_stat(st: &libc::stat, defaults: u32) -> u32 {
    #[cfg(target_vendor = "apple")]
    let created = (st.st_birthtime as i64, st.st_birthtime_nsec as i64);
    #[cfg(not(target_vendor = "apple"))]
    let created = (0, 0);
    overlay((st.st_dev as u64, st.st_ino as u64), created, defaults)
}

pub(super) fn before_timestamp_change(file: &File) -> Option<std::fs::Metadata> {
    let table = OVERRIDES.get()?;
    let metadata = file.metadata().ok()?;
    let key = (metadata.dev(), metadata.ino());
    let present = table.lock().unwrap().contains_key(&key);
    present.then_some(metadata)
}

// Darwin updates birth time too when mtime is moved before it. Follow the
// same pinned descriptor across that operation without reviving stale entries.
pub(super) fn refresh_birth(file: &File, old: &std::fs::Metadata) {
    let (Some(table), Ok(now)) = (OVERRIDES.get(), file.metadata()) else {
        return;
    };
    let key = (old.dev(), old.ino());
    if key == (now.dev(), now.ino()) {
        if let Some(attrs) = table.lock().unwrap().get_mut(&key) {
            if attrs.birth == birth(old) {
                attrs.birth = birth(&now);
            }
        }
    }
}

pub(super) fn remember(m: &std::fs::Metadata, flags: u32, name: &str) {
    let flags = flags & mask(m.is_dir());
    // An explicit clear must override the dot-name default, even when
    // another hard link is the name used for SetFileAttributes.
    let explicit = flags != 0
        || name
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|s| s.starts_with('.'))
        || (!m.is_dir() && m.nlink() > 1)
        || (m.is_dir() && m.mode() & 0o200 == 0);
    if !explicit && OVERRIDES.get().is_none() {
        return;
    }
    let id = (m.dev(), m.ino());
    let mut table = OVERRIDES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap();
    if explicit {
        table.insert(
            id,
            Attributes {
                birth: birth(m),
                flags,
            },
        );
    } else {
        table.remove(&id);
    }
}

pub(super) fn mount(name: &str) -> Result<(String, PathBuf), u32> {
    let absolute = super::guest_dos_target(path::absolute(name)).to_ascii_uppercase();
    let (prefix, root) = path::list_mounts()
        .into_iter()
        .find_map(|(prefix, mount)| {
            let tail = absolute.strip_prefix(&prefix.to_ascii_uppercase())?;
            (tail.is_empty() || tail.starts_with('\\')).then_some((prefix, mount))
        })
        .ok_or(err::ERROR_ACCESS_DENIED)?;
    let root = std::fs::canonicalize(root).map_err(|_| err::ERROR_ACCESS_DENIED)?;
    Ok((prefix, root))
}

pub(super) fn mounted_path(host: &Path, name: &str) -> Result<PathBuf, u32> {
    let target = std::fs::canonicalize(host).map_err(|e| match e.raw_os_error() {
        Some(libc::ENOENT) | Some(libc::ENOTDIR) => not_found_err(host),
        _ => io_err(&e),
    })?;
    let (_, root) = mount(name)?;
    if !target.starts_with(&root) || path::is_protected_host_write(&target) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(target)
}

pub(super) fn live_path(file: &File, name: &str) -> Result<PathBuf, u32> {
    #[cfg(target_vendor = "apple")]
    let live = unsafe {
        use std::os::unix::ffi::OsStrExt;
        let mut buf = [0_u8; libc::PATH_MAX as usize];
        if libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) < 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let end = buf
            .iter()
            .position(|&c| c == 0)
            .ok_or(err::ERROR_ACCESS_DENIED)?;
        PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..end]))
    };
    #[cfg(not(target_vendor = "apple"))]
    let live = {
        let _ = file;
        host_path(name)?
    };
    mounted_path(&live, name)
}

pub(super) fn validate_open_file(
    file: &File,
    name: &str,
    m: &std::fs::Metadata,
) -> Result<(), u32> {
    let target = live_path(file, name)?;
    let check = target.metadata().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if check.dev() != m.dev() || check.ino() != m.ino() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(())
}

/// Apply read-only changes to the pinned regular file only. A path-based
/// chmod could affect a different inode after a concurrent rename.
pub(super) fn set(file: &File, flags: u32, name: &str) -> Result<(), u32> {
    if path::is_protected_fd(file.as_raw_fd()) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let m = file.metadata().map_err(|e| io_err(&e))?;
    validate_open_file(file, name, &m)?;
    if m.is_file() {
        let mode = m.mode() & 0o7777;
        let new_mode = if flags & FILE_ATTRIBUTE_READONLY != 0 {
            mode & !0o222
        } else {
            mode | 0o200
        };
        if mode != new_mode {
            file.set_permissions(std::fs::Permissions::from_mode(new_mode))
                .map_err(|e| io_err(&e))?;
        }
    } else if !m.is_dir() {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    remember(&m, flags, name);
    Ok(())
}

pub(super) fn set_at(host: &Path, flags: u32, name: &str) -> Result<(), u32> {
    let target = mounted_path(host, name)?;
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(&target)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::ENOENT) | Some(libc::ENOTDIR) => not_found_err(host),
            _ => io_err(&e),
        })?;
    set(&file, flags, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reparse_information_and_removal_obey_link_type_even_if_target_is_missing() {
        let dir = std::env::temp_dir().join(format!("port-link-info-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\type-links", &dir);
        let src = dir.join("source");
        std::fs::create_dir(&src).unwrap();
        let data = to_wide_z(r"Q:\type-links\data");
        let folder = to_wide_z(r"Q:\type-links\folder");
        let target = to_wide_z("source");
        unsafe {
            assert_eq!(CreateSymbolicLinkW(data.as_ptr(), target.as_ptr(), 0), 1);
            assert_eq!(CreateSymbolicLinkW(folder.as_ptr(), target.as_ptr(), 1), 1);
            let mask = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT;
            assert_eq!(
                GetFileAttributesW(data.as_ptr()) & mask,
                FILE_ATTRIBUTE_REPARSE_POINT
            );
            assert_eq!(GetFileAttributesW(folder.as_ptr()) & mask, mask);
            assert_eq!(DeleteFileW(folder.as_ptr()), FALSE);
            assert_eq!(RemoveDirectoryW(data.as_ptr()), FALSE);
            assert!(src.is_dir());
            std::fs::remove_dir(&src).unwrap();
            for (path, directory) in [(&folder, true), (&data, false)] {
                let mut result = [0xadu8; 38];
                let out = result.as_mut_ptr().add(1);
                assert_eq!(GetFileAttributesExW(path.as_ptr(), 1, out), FALSE);
                assert_eq!(result, [0xad; 38]);
                assert_eq!(GetFileAttributesExW(path.as_ptr(), 0, out), TRUE);
                let flags = out.cast::<u32>().read_unaligned();
                assert_ne!(flags & FILE_ATTRIBUTE_REPARSE_POINT, 0);
                assert_eq!(flags & FILE_ATTRIBUTE_DIRECTORY != 0, directory);
                assert_eq!(out.add(28).cast::<u64>().read_unaligned(), 0);
                assert_eq!((result[0], result[37]), (0xad, 0xad));
                assert_eq!(
                    MoveFileExW(path.as_ptr(), path.as_ptr(), MOVEFILE_COPY_ALLOWED),
                    TRUE
                );
            }
            assert_eq!(DeleteFileW(data.as_ptr()), TRUE);
            assert_eq!(RemoveDirectoryW(folder.as_ptr()), TRUE);
            assert_eq!(MoveFileW(data.as_ptr(), data.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn file_times_keep_negative_unix_seconds_and_omit_or_reject_unsupported_inputs() {
        use std::ptr::{null, null_mut};
        let dir = std::env::temp_dir().join(format!("port-time-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\timestamps", &dir);
        let win = to_wide_z(r"Q:\timestamps\value");
        std::fs::write(dir.join("value"), b"time").unwrap();
        unsafe {
            let open = |mask| {
                CreateFileW(
                    win.as_ptr(),
                    mask,
                    7,
                    null_mut(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                )
            };
            let read = open(GENERIC_READ);
            let write = open(FILE_WRITE_ATTRIBUTES);
            assert_ne!(read, INVALID_HANDLE_VALUE);
            assert_ne!(write, INVALID_HANDLE_VALUE);
            let mut raw = [0xa5u8; 18];
            let before = raw.as_mut_ptr().add(1).cast::<FILETIME>();
            let after = raw.as_mut_ptr().add(9).cast::<FILETIME>();
            let first = unix_to_filetime(-1, 999_999_900);
            let second = unix_to_filetime(-1_000_000_000, 123_456_700);
            before.write_unaligned(FILETIME::from_u64(first));
            after.write_unaligned(FILETIME::from_u64(second));
            assert_eq!(SetFileTime(read, null(), before, after), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(SetFileTime(write, null(), before, after), TRUE);
            before.write_unaligned(FILETIME::from_u64(u64::MAX));
            after.write_unaligned(FILETIME::from_u64(0));
            assert_eq!(SetFileTime(write, null(), before, after), TRUE);
            after.write_unaligned(FILETIME::from_u64(1));
            before.write_unaligned(FILETIME::from_u64(EPOCH_DIFF_100NS));
            assert_eq!(SetFileTime(write, null(), before, after), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetFileTime(read, null_mut(), before, after), TRUE);
            assert_eq!(before.read_unaligned().to_u64(), first);
            assert_eq!(after.read_unaligned().to_u64(), second);
            assert_eq!((raw[0], raw[17]), (0xa5, 0xa5));
            assert!(handles::close(write));
            assert!(handles::close(read));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mounted_dos_attributes_follow_the_inode_and_preserve_directory_permissions() {
        let dir = std::env::temp_dir().join(format!("port-dos-attrs-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\dos-attrs", &dir);
        let outside = dir.with_extension("unmounted");
        std::fs::File::create_new(&outside).unwrap();
        let outside_mode = outside.metadata().unwrap().mode();
        std::os::unix::fs::symlink(&outside, dir.join("escape")).unwrap();
        let folder = dir.join("folder");
        std::fs::create_dir(&folder).unwrap();
        let original_mode = folder.metadata().unwrap().mode();
        let folder_name = to_wide_z(r"Q:\dos-attrs\folder");
        let first = to_wide_z(r"Q:\dos-attrs\first");
        let alias = to_wide_z(r"Q:\dos-attrs\alias");
        let destination = to_wide_z(r"Q:\dos-attrs\copy");
        unsafe {
            assert_eq!(
                SetFileAttributesA(b"Q:\\dos-attrs\\escape\0".as_ptr(), FILE_ATTRIBUTE_READONLY),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(outside.metadata().unwrap().mode(), outside_mode);
            assert_eq!(
                SetFileAttributesW(folder_name.as_ptr(), MASK | FILE_ATTRIBUTE_READONLY),
                TRUE
            );
            assert_eq!(folder.metadata().unwrap().mode(), original_mode);
            assert_eq!(
                GetFileAttributesW(folder_name.as_ptr()),
                FILE_ATTRIBUTE_DIRECTORY | MASK | FILE_ATTRIBUTE_READONLY
            );
            std::fs::rename(&folder, dir.join("renamed")).unwrap();
            assert_eq!(
                GetFileAttributesA(b"Q:\\dos-attrs\\renamed\0".as_ptr()),
                FILE_ATTRIBUTE_DIRECTORY | MASK | FILE_ATTRIBUTE_READONLY
            );
            std::fs::create_dir(&folder).unwrap();
            assert_eq!(
                GetFileAttributesW(folder_name.as_ptr()),
                FILE_ATTRIBUTE_DIRECTORY
            );
            assert_eq!(
                SetFileAttributesA(
                    b"Q:\\dos-attrs\\renamed\0".as_ptr(),
                    FILE_ATTRIBUTE_DIRECTORY
                ),
                TRUE
            );
            assert_eq!(
                GetFileAttributesA(b"Q:\\dos-attrs\\renamed\0".as_ptr()),
                FILE_ATTRIBUTE_DIRECTORY
            );

            let h = CreateFileW(
                first.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                3,
                std::ptr::null_mut(),
                CREATE_NEW,
                MASK,
                std::ptr::null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(
                CreateHardLinkW(alias.as_ptr(), first.as_ptr(), std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(GetFileAttributesW(alias.as_ptr()) & MASK, MASK);
            assert_eq!(
                SetFileAttributesW(alias.as_ptr(), FILE_ATTRIBUTE_SYSTEM),
                TRUE
            );
            assert_eq!(
                GetFileAttributesW(first.as_ptr()) & MASK,
                FILE_ATTRIBUTE_SYSTEM
            );
            let mut basic = [0u8; 42];
            let info = basic.as_mut_ptr().add(1);
            assert_eq!(GetFileInformationByHandleEx(h, 0, info, 40), TRUE);
            assert_eq!(
                info.add(32).cast::<u32>().read_unaligned() & MASK,
                FILE_ATTRIBUTE_SYSTEM
            );
            basic.fill(0);
            // Force a write time before the fixture was created.
            info.add(16)
                .cast::<u64>()
                .write_unaligned(unix_to_filetime(1_000_000_000, 0));
            info.add(32)
                .cast::<u32>()
                .write_unaligned(FILE_ATTRIBUTE_HIDDEN);
            assert_eq!(SetFileInformationByHandle(h, 0, info, 40), TRUE);
            assert_eq!(
                GetFileAttributesW(alias.as_ptr()) & MASK,
                FILE_ATTRIBUTE_HIDDEN
            );
            assert_eq!(CopyFileW(alias.as_ptr(), destination.as_ptr(), TRUE), TRUE);
            assert_eq!(
                GetFileAttributesW(destination.as_ptr()) & MASK,
                FILE_ATTRIBUTE_HIDDEN
            );
            assert_eq!(
                SetFileAttributesW(destination.as_ptr(), FILE_ATTRIBUTE_NORMAL),
                TRUE
            );
            assert_eq!(GetFileAttributesW(destination.as_ptr()) & MASK, 0);
            assert_eq!(
                GetFileAttributesW(first.as_ptr()) & MASK,
                FILE_ATTRIBUTE_HIDDEN
            );
            assert!(handles::close(h));
        }
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_file(outside).unwrap();
    }
}
