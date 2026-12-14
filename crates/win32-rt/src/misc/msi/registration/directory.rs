// SPDX-License-Identifier: LGPL-2.1-or-later
// MsiCreateAndVerifyInstallerDirectory adapted from Wine 12.0-rc2
// dlls/msi/msi.c and msipriv.h, copyright 2002–2005 Mike McCormack for
// CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Verify the Installer directory on an explicitly mounted private drive.
//! The guest Windows directory must already exist on that drive. Never
//! initialize a prefix, use the default layout, or create a parent.

use super::*;
use crate::kernel32::sysinfo::WINDOWS_DIR;
use crate::path;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path};

const INSTALLER_DIR: &str = "Installer";

fn prefix(base: &Path, target: &Path) -> bool {
    let mut tail = target.components();
    base.components().all(|c| {
        tail.next()
            .is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(c.as_os_str()))
    })
}

fn allowed_root(root: &Path, home: &Path, default: &Path) -> bool {
    root.is_absolute()
        && root.parent().is_some()
        && !root.components().any(|c| matches!(c, Component::ParentDir))
        && !prefix(root, home)
        && !prefix(root, default)
        && !prefix(default, root)
}

// Enumerate the pinned directory, not a path that could be redirected
// between checks. Reject links, files and ambiguous case-folded names.
fn directory_name(parent: &File, name: &str) -> Option<String> {
    struct Entries(*mut libc::DIR);
    impl Drop for Entries {
        fn drop(&mut self) {
            unsafe { libc::closedir(self.0) };
        }
    }
    let fd = parent.try_clone().ok()?.into_raw_fd();
    let entries = unsafe { libc::fdopendir(fd) };
    if entries.is_null() {
        // fdopendir takes ownership only on success.
        drop(unsafe { File::from_raw_fd(fd) });
        return None;
    }
    let entries = Entries(entries);
    let mut found = None;
    loop {
        let entry = unsafe {
            *libc::__error() = 0;
            libc::readdir(entries.0)
        };
        if entry.is_null() {
            if unsafe { *libc::__error() } != 0 {
                return None;
            }
            return Some(found.unwrap_or_else(|| name.to_owned()));
        }
        // readdir owns the name until the next call on this descriptor.
        let leaf = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if leaf.to_bytes().eq_ignore_ascii_case(name.as_bytes()) {
            if found.is_some() || unsafe { (*entry).d_type } != libc::DT_DIR {
                return None;
            }
            found = Some(leaf.to_str().ok()?.to_owned());
        }
    }
}

fn private(dir: &File) -> bool {
    let Ok(meta) = dir.metadata() else {
        return false;
    };
    meta.is_dir()
        && meta.uid() == unsafe { libc::geteuid() }
        && meta.mode() & 0o022 == 0
        && !path::is_protected_fd(dir.as_raw_fd())
}

fn open_child(parent: &File, name: &CStr) -> Option<File> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return None;
    }
    let dir = unsafe { File::from_raw_fd(fd) };
    private(&dir).then_some(dir)
}

fn verify() -> Option<()> {
    let (drive, folder) = WINDOWS_DIR.split_once('\\')?;
    let mounts = path::list_mounts();
    let (_, root) = mounts
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(drive))?;
    let home = std::env::home_dir()?.canonicalize().ok()?;
    let default = path::default_translator_root();
    let default = default.canonicalize().unwrap_or(default);
    if !allowed_root(root, &home, &default) {
        return None;
    }
    // O_NOFOLLOW_ANY also covers the mount anchor and its ancestors.
    let base = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
        .open(root)
        .ok()?;
    if !private(&base) {
        return None;
    }
    let name = directory_name(&base, folder)?;
    let windows = root.join(&name);
    let guest = format!(r"{WINDOWS_DIR}\{INSTALLER_DIR}");
    if mounts.iter().any(|(name, host)| {
        (name.eq_ignore_ascii_case(WINDOWS_DIR) && *host != windows)
            || name.eq_ignore_ascii_case(&guest)
    }) {
        return None;
    }
    let parent = open_child(&base, &CString::new(name).ok()?)?;
    let leaf = directory_name(&parent, INSTALLER_DIR)?;
    if path::is_protected_host_open_for_write(&windows.join(&leaf)) {
        return None;
    }
    let name = CString::new(leaf).ok()?;
    let result = unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) };
    if result != 0 && std::io::Error::last_os_error().kind() != ErrorKind::AlreadyExists {
        return None;
    }
    // EEXIST alone does not prove that the object is a usable directory.
    open_child(&parent, &name).map(drop)
}

pub unsafe extern "win64" fn MsiCreateAndVerifyInstallerDirectory(reserved: u32) -> u32 {
    if reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let _pin = match install137::ContextPin::acquire(true) {
        Ok(pin) => pin,
        Err(error) => return error,
    };
    if verify().is_some() {
        ERROR_SUCCESS
    } else {
        log::warn!("MSI requires an existing Windows directory on a private guest drive");
        ERROR_FUNCTION_FAILED
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::tests::scoped_mount_for_test;
    use std::fs;
    use std::os::unix::fs::{symlink, DirBuilderExt};

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(1);
            let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "pf-msi-drive-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            Self(root)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn run() -> u32 {
        unsafe { MsiCreateAndVerifyInstallerDirectory(0) }
    }

    #[test]
    fn creates_only_the_installer_child_on_an_explicit_private_c_drive() {
        let root = Temp::new();
        let windows = root.0.join("Windows");
        let target = windows.join(INSTALLER_DIR);
        let _drive = scoped_mount_for_test(r"C:\", &root.0);
        let _windows = scoped_mount_for_test(WINDOWS_DIR, &windows);
        assert_eq!(run(), ERROR_FUNCTION_FAILED);
        assert!(!windows.exists());
        fs::DirBuilder::new().mode(0o700).create(&windows).unwrap();
        assert_eq!(
            unsafe { MsiCreateAndVerifyInstallerDirectory(1) },
            ERROR_INVALID_PARAMETER
        );
        assert!(!target.exists());
        assert_eq!(run(), ERROR_SUCCESS);
        assert!(target.is_dir());
        assert_eq!(target.metadata().unwrap().mode() & 0o077, 0);
        fs::write(target.join("sentinel"), "keep").unwrap();
        assert_eq!(run(), ERROR_SUCCESS);
        assert_eq!(fs::read(target.join("sentinel")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(windows).unwrap().count(), 1);
    }

    #[test]
    fn refuses_aliases_files_and_symlinks_without_following_them() {
        let root = Temp::new();
        let other = Temp::new();
        let windows = root.0.join("Windows");
        let target = windows.join(INSTALLER_DIR);
        let _drive = scoped_mount_for_test(r"C:\", &root.0);
        let _windows = scoped_mount_for_test(WINDOWS_DIR, &windows);
        let alias = other.0.join("drive");
        symlink(&root.0, &alias).unwrap();
        {
            let _aliased_drive = scoped_mount_for_test(r"C:\", &alias);
            let _aliased_windows = scoped_mount_for_test(WINDOWS_DIR, &alias.join("Windows"));
            fs::DirBuilder::new().mode(0o700).create(&windows).unwrap();
            assert_eq!(run(), ERROR_FUNCTION_FAILED);
            assert!(!target.exists());
            fs::remove_dir(&windows).unwrap();
        }
        fs::remove_file(&alias).unwrap();
        symlink(&other.0, &windows).unwrap();
        assert_eq!(run(), ERROR_FUNCTION_FAILED);
        fs::remove_file(&windows).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&windows).unwrap();
        for guest in [WINDOWS_DIR, r"C:\Windows\Installer"] {
            let _redirect = scoped_mount_for_test(guest, &other.0);
            assert_eq!(run(), ERROR_FUNCTION_FAILED);
            assert!(!target.exists());
        }
        symlink(&other.0, &target).unwrap();
        assert_eq!(run(), ERROR_FUNCTION_FAILED);
        fs::remove_file(&target).unwrap();
        fs::write(&target, "keep").unwrap();
        assert_eq!(run(), ERROR_FUNCTION_FAILED);
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&other.0).unwrap().count(), 0);
    }

    #[test]
    fn rejects_shared_writable_directories_and_preserves_existing_spelling() {
        use std::os::unix::fs::PermissionsExt;

        let root = Temp::new();
        let windows = root.0.join("WINDOWS");
        let installer = windows.join("installer");
        let _drive = scoped_mount_for_test(r"C:\", &root.0);
        let _windows = scoped_mount_for_test(WINDOWS_DIR, &windows);
        fs::DirBuilder::new().mode(0o700).create(&windows).unwrap();
        for folder in [&root.0, &windows] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o720)).unwrap();
            assert_eq!(run(), ERROR_FUNCTION_FAILED);
            assert!(!installer.exists());
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&installer)
            .unwrap();
        fs::set_permissions(&installer, fs::Permissions::from_mode(0o722)).unwrap();
        assert_eq!(run(), ERROR_FUNCTION_FAILED);
        assert_eq!(installer.metadata().unwrap().mode() & 0o777, 0o722);
        fs::set_permissions(&installer, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(run(), ERROR_SUCCESS);
        let mut entries = fs::read_dir(windows).unwrap();
        assert_eq!(entries.next().unwrap().unwrap().file_name(), "installer");
        assert!(entries.next().is_none());
    }

    #[test]
    fn excludes_default_and_home_mounts_by_component() {
        let root = Temp::new();
        let home = root.0.join("Profile");
        let default = home.join("Default");
        for blocked in [
            Path::new("/"),
            root.0.as_path(),
            &home,
            &home.join("default"),
            &default.join("drive_c"),
            &root.0.join("extra/../Profile"),
        ] {
            assert!(!allowed_root(blocked, &home, &default));
        }
        assert!(allowed_root(&root.0.join("Profile2"), &home, &default));
    }
}
