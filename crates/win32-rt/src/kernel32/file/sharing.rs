//! Windows share-mode arbitration across guest CreateFile and CRT opens.
//! Adapted from Wine 12.0-rc2 server/fd.c (check_sharing).
//! Copyright 2000, 2003 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Reservations live in this process only. They describe a single file
//! object, retained by its duplicates, and are made on opened descriptors
//! before any destructive operation. Path spellings never identify a file.

use super::*;
pub(crate) mod staging;

use std::os::fd::BorrowedFd;

const READ: u8 = 1;
const WRITE: u8 = 2;
const DELETE: u8 = 4;
const ALL: u8 = READ | WRITE | DELETE;

type Identity = (u64, u64);

#[derive(Default)]
struct OpenFiles {
    uses: [usize; 3],
    denies: [usize; 3],
    ranges: Arc<ranges::State>,
}

static SHARES: OnceLock<Mutex<HashMap<Identity, OpenFiles>>> = OnceLock::new();

/// Opaque, retained by every descriptor wrapping the same open file object.
#[derive(Debug)]
pub(crate) struct FileShareLease {
    id: Identity,
    access: u8,
    deny: u8,
    pub(super) ranges: Option<Arc<ranges::State>>,
    temporary: OnceLock<Temporary>,
}

// The CRT's O_TEMPORARY file may have both CRT descriptors and Win32
// wrappers. A pinned fd in their common lease prevents inode reuse even
// if the last wrapper closes its own descriptor before dropping the lease.
#[derive(Debug)]
pub(crate) struct Temporary {
    file: File,
    guest: String,
    original: PathBuf,
}

impl Temporary {
    fn check(&self, id: Identity) -> Result<(), u32> {
        let denied = err::ERROR_ACCESS_DENIED;
        let host = path::to_host(&self.guest).ok_or(denied)?;
        if path::is_protected_fd(self.file.as_raw_fd())
            || path::is_protected_host_remove_or_rename(&host)
            || attrs::mounted_path(&host, &self.guest)? != self.original
        {
            return Err(denied);
        }
        let named = host.symlink_metadata().map_err(|_| denied)?;
        let open = self.file.metadata().map_err(|_| denied)?;
        if !named.is_file()
            || (named.dev(), named.ino()) != id
            || !open.is_file()
            || (open.dev(), open.ino()) != id
        {
            return Err(denied);
        }
        attrs::validate_open_file(&self.file, &self.guest, &open)
    }

    fn remove_if_same(&self, id: Identity) {
        use std::os::unix::ffi::OsStrExt;
        let Some(parent) = self.original.parent() else {
            return;
        };
        let Some(name) = self.original.file_name() else {
            return;
        };
        let Ok(name) = std::ffi::CString::new(name.as_bytes()) else {
            return;
        };
        let Ok(dir) = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(parent)
        else {
            return;
        };
        if self.check(id).is_err() || attrs::live_path(&dir, &self.guest).as_deref() != Ok(parent) {
            return;
        }
        // Pin the directory for the final metadata check and unlink.
        // Never unlink a replacement symlink or follow a changed parent.
        unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            if libc::fstatat(
                dir.as_raw_fd(),
                name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            ) == 0
                && st.st_mode & libc::S_IFMT == libc::S_IFREG
                && (st.st_dev as u64, st.st_ino as u64) == id
            {
                libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0);
            }
        }
    }
}

impl FileShareLease {
    pub(crate) fn prepare_delete_on_close(
        &self,
        fd: BorrowedFd<'_>,
        host: &Path,
        guest_name: &str,
    ) -> Result<Temporary, u32> {
        if self.access & DELETE == 0
            || !host.symlink_metadata().is_ok_and(|m| m.is_file())
            || path::is_protected_host_remove_or_rename(host)
        {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let guest = path::absolute(guest_name);
        let temporary = Temporary {
            file: File::from(fd.try_clone_to_owned().map_err(|e| io_err(&e))?),
            original: attrs::mounted_path(host, &guest)?,
            guest,
        };
        temporary.check(self.id)?;
        Ok(temporary)
    }

    pub(crate) fn arm_delete_on_close(&self, temporary: Temporary) -> Result<(), u32> {
        if self.access & DELETE == 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        temporary.check(self.id)?;
        self.temporary
            .set(temporary)
            .map_err(|_| err::ERROR_INVALID_PARAMETER)
    }
}

impl Drop for FileShareLease {
    fn drop(&mut self) {
        // Keep delete access reserved during validation, without holding
        // the global share table lock across path or descriptor operations.
        if let Some(temporary) = self.temporary.get() {
            temporary.remove_if_same(self.id);
        }
        if self.access == 0 {
            return;
        }
        let Some(table) = SHARES.get() else { return };
        let mut table = table.lock().unwrap();
        if let Some(open) = table.get_mut(&self.id) {
            for i in 0..3 {
                open.uses[i] -= usize::from(self.access & (1 << i) != 0);
                open.denies[i] -= usize::from(self.deny & (1 << i) != 0);
            }
            if open.uses == [0; 3] {
                table.remove(&self.id);
            }
        }
    }
}

fn access_mask(access: u32) -> u8 {
    const GENERIC_EXECUTE: u32 = 0x2000_0000;
    const FILE_EXECUTE: u32 = 0x20;
    let mut bits = 0;
    if access & (GENERIC_READ | GENERIC_EXECUTE | GENERIC_ALL | FILE_READ_DATA | FILE_EXECUTE) != 0
    {
        bits |= READ;
    }
    if access & (GENERIC_WRITE | GENERIC_ALL | FILE_WRITE_DATA | FILE_APPEND_DATA) != 0 {
        bits |= WRITE;
    }
    if access & (GENERIC_ALL | DELETE_ACCESS) != 0 {
        bits |= DELETE;
    }
    bits
}

fn acquire(id: Identity, access: u8, share: u8) -> Result<Arc<FileShareLease>, u32> {
    acquire_for(id, access, share, None)
}

fn acquire_for(
    id: Identity,
    access: u8,
    share: u8,
    image_source: Option<&FileShareLease>,
) -> Result<Arc<FileShareLease>, u32> {
    // SEC_IMAGE derives read access from the caller's live file object.
    // Only that object's deny-read may be discounted. Keep the new read
    // lease independent so its deny-write/delete survives CloseHandle.
    let own_deny = match image_source {
        Some(src) if src.id == id && src.access & READ != 0 && access == READ && share == READ => {
            usize::from(src.deny & READ != 0)
        }
        Some(_) => return Err(err::ERROR_ACCESS_DENIED),
        None => 0,
    };
    let deny = !share & ALL;
    // An attributes-only handle neither imposes nor consumes data rights.
    let ranges = if access != 0 {
        let mut table = SHARES
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap();
        let open = table.entry(id).or_default();
        for i in 0..3 {
            if (access & (1 << i) != 0 && open.denies[i] > if i == 0 { own_deny } else { 0 })
                || (deny & (1 << i) != 0 && open.uses[i] != 0)
            {
                return Err(err::ERROR_SHARING_VIOLATION);
            }
        }
        for i in 0..3 {
            open.uses[i] += usize::from(access & (1 << i) != 0);
            open.denies[i] += usize::from(deny & (1 << i) != 0);
        }
        Some(Arc::clone(&open.ranges))
    } else {
        None
    };
    Ok(Arc::new(FileShareLease {
        id,
        access,
        deny,
        ranges,
        temporary: OnceLock::new(),
    }))
}

/// Snapshot data/delete leases for callers checking exclusive use.
/// A metadata-only handle used to query the file does not count as use.
pub(crate) fn is_file_in_use(file: &File) -> Result<bool, u32> {
    let info = file.metadata().map_err(|e| io_err(&e))?;
    if !info.is_file() {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let key = (info.dev(), info.ino());
    Ok(SHARES.get().is_some_and(|table| {
        table
            .lock()
            .unwrap()
            .get(&key)
            .is_some_and(|open| open.uses != [0; 3])
    }))
}

/// Borrow the existing fd. Never duplicate, close or change its position.
pub(crate) fn reserve_file_share(
    fd: BorrowedFd<'_>,
    access: u32,
    share: u32,
) -> Result<Arc<FileShareLease>, u32> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0 {
        return Err(errno_to_win32(last_errno()));
    }
    let bits = if st.st_mode & libc::S_IFMT == libc::S_IFREG {
        access_mask(access)
    } else {
        0
    };
    acquire((st.st_dev as u64, st.st_ino as u64), bits, share as u8)
}

/// Delete/rename checks name the directory entry itself. A symbolic link
/// can be removed independently from leases on its target.
pub(super) fn reserve_delete(host: &Path) -> Result<Option<Arc<FileShareLease>>, u32> {
    match host.symlink_metadata() {
        Ok(m) if m.is_file() => acquire((m.dev(), m.ino()), DELETE, ALL).map(Some),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err(&e)),
    }
}

/// Keep operations relative to an open, in-mount directory. An ordinary
/// path lookup followed by unlink/rename could follow a new parent symlink.
struct Entry {
    parent: File,
    leaf: std::ffi::CString,
}

impl Entry {
    fn open(guest: &str, host: &Path) -> Result<Self, u32> {
        use std::os::unix::ffi::OsStrExt;
        let deny = err::ERROR_ACCESS_DENIED;
        if guest.is_empty() {
            return Err(err::ERROR_PATH_NOT_FOUND);
        }
        let full = path::absolute(guest);
        if path::is_protected_host_remove_or_rename(host)
            || path::device_name(guest).is_some()
            || full
                .trim_end_matches('\\')
                .eq_ignore_ascii_case(path::cwd().trim_end_matches('\\'))
        {
            return Err(deny);
        }
        let name = host.file_name().ok_or(deny)?;
        let leaf = std::ffi::CString::new(name.as_bytes()).map_err(|_| err::ERROR_INVALID_NAME)?;
        let parent = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(host.parent().ok_or(deny)?)
            .map_err(|e| match e.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTDIR) => err::ERROR_PATH_NOT_FOUND,
                _ => io_err(&e),
            })?;
        // A mount root has no parent inside that mount. This also rejects
        // a symlink in an intermediate component that escapes the drive.
        let live = attrs::live_path(&parent, &full)?;
        if path::is_protected_host_remove_or_rename(&live.join(name)) {
            return Err(deny);
        }
        Ok(Self { parent, leaf })
    }

    fn stat(&self) -> Result<libc::stat, u32> {
        unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            if libc::fstatat(
                self.parent.as_raw_fd(),
                self.leaf.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            ) != 0
            {
                return Err(errno_to_win32(last_errno()));
            }
            Ok(st)
        }
    }
}

/// Wine kernelbase/file.c opens the entry for DELETE with
/// FILE_OPEN_REPARSE_POINT, so unlink a symbolic link, never its target.
pub(super) fn remove(guest: &str, directory: bool) -> Result<(), u32> {
    remove_checked(guest, directory, None, None)
}

/// A progress callback can move either path or substitute a symbolic
/// link. Delete only the still-named file whose descriptor was retained.
pub(super) fn remove_pinned(guest: &str, file: &File) -> Result<(), u32> {
    if path::is_protected_fd(file.as_raw_fd()) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let info = file.metadata().map_err(|e| io_err(&e))?;
    attrs::validate_open_file(file, guest, &info)?;
    remove_checked(guest, false, Some((info.dev(), info.ino())), None)
}

/// The original descriptor still pins the inode during FileObj::drop.
/// Refuse a moved parent, replaced mount, link or different file at the
/// same name. The last close cannot report a retryable delete failure.
pub(super) fn delete_on_close(file: &FileObj) -> Result<(), u32> {
    if !matches!(file.kind, FileKind::Disk | FileKind::Dir)
        || file.host_path.is_none()
        || file.win_path.is_empty()
        || file.is_protected_native()
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let info = file.file().metadata().map_err(|e| io_err(&e))?;
    attrs::validate_open_file(file.file(), &file.win_path, &info)?;
    remove_checked(
        &file.win_path,
        file.kind == FileKind::Dir,
        Some((info.dev(), info.ino())),
        Some(file),
    )
}

fn remove_checked(
    guest: &str,
    directory: bool,
    expected: Option<Identity>,
    closing: Option<&FileObj>,
) -> Result<(), u32> {
    if guest.is_empty() {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    dos::protect_root(guest)?;
    let host = host_path(guest)?;
    if closing.is_some_and(|file| file.host_path.as_ref() != Some(&host)) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let entry = Entry::open(guest, &host)?;
    let st = entry.stat()?;
    let kind = st.st_mode & libc::S_IFMT;
    let expected_kind = if directory {
        libc::S_IFDIR
    } else {
        libc::S_IFREG
    };
    let id = (st.st_dev as u64, st.st_ino as u64);
    if expected.is_some_and(|identity| kind != expected_kind || identity != id) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let link = kind == libc::S_IFLNK;
    let is_dir = kind == libc::S_IFDIR
        || (link && {
            let m = host.symlink_metadata().map_err(|e| io_err(&e))?;
            if (m.dev(), m.ino()) != (st.st_dev as u64, st.st_ino as u64) {
                return Err(err::ERROR_ACCESS_DENIED);
            }
            attrs::link_is_directory(&host, &m)
        });
    if directory != is_dir {
        return Err(if directory {
            267
        } else {
            err::ERROR_ACCESS_DENIED
        }); // ERROR_DIRECTORY
    }
    let _lease = if kind == libc::S_IFREG {
        if st.st_mode & 0o200 == 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        // FILE_FLAG_DELETE_ON_CLOSE already acquired DELETE before
        // creation. Do not reject the handle's own exclusive lease.
        if closing
            .and_then(|file| file.share.as_ref())
            .is_some_and(|lease| lease.id == id && lease.access & DELETE != 0)
        {
            None
        } else {
            Some(acquire(id, DELETE, ALL)?)
        }
    } else if is_dir || link {
        None
    } else {
        return Err(err::ERROR_ACCESS_DENIED);
    };
    let change = identity::LinkChange::capture(&host);
    let latest = entry.stat()?;
    if (st.st_dev, st.st_ino, st.st_mode) != (latest.st_dev, latest.st_ino, latest.st_mode)
        || path::is_protected_host_remove_or_rename(&host)
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let flags = if directory && !link {
        libc::AT_REMOVEDIR
    } else {
        0
    };
    if unsafe { libc::unlinkat(entry.parent.as_raw_fd(), entry.leaf.as_ptr(), flags) } != 0 {
        return Err(errno_to_win32(last_errno()));
    }
    if let Some(change) = change {
        change.commit(None);
    }
    if link {
        attrs::forget_link(&st);
    }
    Ok(())
}

/// Keep the no-replacement decision atomic with namespace mutation.
pub(super) fn rename(
    src: &str,
    from: &Path,
    dst: &str,
    to: &Path,
    replace: bool,
) -> Result<(), u32> {
    dos::protect_root(src)?;
    dos::protect_root(dst)?;
    let source = Entry::open(src, from)?;
    let destination = Entry::open(dst, to)?;
    let existing = match destination.stat() {
        Ok(_) if !replace => return Err(err::ERROR_ALREADY_EXISTS),
        Ok(st) => Some(st),
        Err(err::ERROR_FILE_NOT_FOUND) => None,
        Err(e) => return Err(e),
    };
    if existing
        .is_some_and(|st| st.st_mode & libc::S_IFMT == libc::S_IFREG && st.st_mode & 0o200 == 0)
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let flags = if replace { 0 } else { libc::RENAME_EXCL };
    let result = unsafe {
        libc::renameatx_np(
            source.parent.as_raw_fd(),
            source.leaf.as_ptr(),
            destination.parent.as_raw_fd(),
            destination.leaf.as_ptr(),
            flags,
        )
    };
    if result != 0 {
        let code = last_errno();
        return Err(if code == libc::EXDEV {
            17 // ERROR_NOT_SAME_DEVICE
        } else {
            errno_to_win32(code)
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn last_close_unlinks_only_the_original_entry_in_the_original_mount() {
        let root = std::env::temp_dir().join(format!("port-close-identity-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mount = root.join("mount");
        let sub = mount.join("sub");
        std::fs::create_dir(&mount).unwrap();
        std::fs::create_dir(&sub).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\close-id", &mount);
        let name = r"Q:\close-id\sub\item";
        let item = sub.join("item");
        let open = || {
            create_file_inner(
                name,
                GENERIC_READ | GENERIC_WRITE,
                0,
                CREATE_NEW,
                FILE_FLAG_DELETE_ON_CLOSE,
                0,
            )
            .unwrap()
        };
        let first = open();
        let duplicate = handles::duplicate(first).unwrap();
        assert!(handles::close(first));
        assert!(item.exists());
        assert!(handles::close(duplicate));
        assert!(!item.exists());

        let second = open();
        std::fs::rename(&item, sub.join("saved")).unwrap();
        std::fs::write(&item, b"new entry").unwrap();
        assert!(handles::close(second));
        assert_eq!(std::fs::read(&item).unwrap(), b"new entry");
        std::fs::remove_file(&item).unwrap();

        // Following this link would find the original open inode again.
        // The replacement directory entry must still be left alone.
        let third = open();
        let moved = sub.join("moved");
        std::fs::rename(&item, &moved).unwrap();
        std::os::unix::fs::symlink("moved", &item).unwrap();
        assert!(handles::close(third));
        assert!(item.is_symlink() && moved.is_file());
        std::fs::remove_file(&item).unwrap();

        let fourth = open();
        let outside = root.join("outside");
        std::fs::rename(&sub, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        assert!(handles::close(fourth));
        assert!(outside.join("item").is_file());
        std::fs::remove_file(&sub).unwrap();

        let empty = mount.join("empty");
        std::fs::create_dir(&empty).unwrap();
        let directory = create_file(
            r"Q:\close-id\empty",
            GENERIC_READ,
            OPEN_EXISTING,
            FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_BACKUP_SEMANTICS,
        )
        .unwrap();
        assert!(handles::close(directory));
        assert!(!empty.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn delete_rejects_readonly_empty_missing_and_escaped_entries() {
        let dir = std::env::temp_dir().join(format!("port-remove-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mounted = dir.join("mount");
        std::fs::create_dir(&mounted).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\removal", &mounted);
        let source = mounted.join("source");
        let target = mounted.join("target");
        std::fs::write(&source, b"source").unwrap();
        std::fs::write(&target, b"target").unwrap();
        std::fs::write(dir.join("sibling"), b"keep").unwrap();
        std::os::unix::fs::symlink(&dir, mounted.join("escape")).unwrap();
        let name = to_wide_z(r"Q:\removal\source");
        let dst = to_wide_z(r"Q:\removal\target");
        let denied = to_wide_z(r"Q:\removal\escape\sibling");
        let folder = to_wide_z(r"Q:\removal\directory");
        let root = to_wide_z(r"Q:\removal");
        unsafe {
            for empty in [std::ptr::null(), [0u16].as_ptr()] {
                assert_eq!(DeleteFileW(empty), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_PATH_NOT_FOUND);
                assert_eq!(RemoveDirectoryW(empty), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_PATH_NOT_FOUND);
            }
            assert_eq!(RemoveDirectoryW(folder.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(CreateDirectoryW(folder.as_ptr(), null_mut()), TRUE);
            assert_eq!(DeleteFileW(folder.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(RemoveDirectoryW(folder.as_ptr()), TRUE);
            assert_eq!(
                SetFileAttributesW(dst.as_ptr(), FILE_ATTRIBUTE_READONLY),
                TRUE
            );
            assert_eq!(DeleteFileW(dst.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                MoveFileExW(name.as_ptr(), dst.as_ptr(), MOVEFILE_REPLACE_EXISTING),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                SetFileAttributesW(dst.as_ptr(), FILE_ATTRIBUTE_NORMAL),
                TRUE
            );
            assert_eq!(MoveFileW(name.as_ptr(), dst.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(std::fs::read(&source).unwrap(), b"source");
            assert_eq!(std::fs::read(&target).unwrap(), b"target");
            assert_eq!(DeleteFileW(denied.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                MoveFileExW(name.as_ptr(), denied.as_ptr(), MOVEFILE_REPLACE_EXISTING),
                FALSE
            );
            assert_eq!(std::fs::read(dir.join("sibling")).unwrap(), b"keep");
            assert_eq!(DeleteFileW(dst.as_ptr()), TRUE);
            assert_eq!(MoveFileW(name.as_ptr(), dst.as_ptr()), TRUE);
            assert_eq!(std::fs::read(&target).unwrap(), b"source");
            assert_eq!(DeleteFileW(dst.as_ptr()), TRUE);
            std::fs::remove_file(mounted.join("escape")).unwrap();
            assert_eq!(RemoveDirectoryW(root.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert!(mounted.is_dir());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn temporary_lease_follows_duplicates_without_unlinking_replacements_or_symlinks() {
        let dir = std::env::temp_dir().join(format!("port-temporary-share-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\temp-share", &dir);
        let guest = r"Q:\temp-share\item";
        let host = dir.join("item");
        let access = GENERIC_READ | GENERIC_WRITE | DELETE_ACCESS;
        let create = || {
            let file = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&host)
                .unwrap();
            let lease = reserve_file_share(file.as_fd(), access, 7).unwrap();
            let pending = lease
                .prepare_delete_on_close(file.as_fd(), &host, guest)
                .unwrap();
            lease.arm_delete_on_close(pending).unwrap();
            (file, lease)
        };
        let (file, lease) = create();
        let wrapper = wrap_owned_fd_with_share(
            file.into(),
            FileKind::Disk,
            guest.into(),
            access,
            Some(Arc::clone(&lease)),
        );
        let duplicate = handles::duplicate(wrapper).unwrap();
        drop(lease);
        assert!(handles::close(wrapper));
        assert!(host.is_file());
        assert!(handles::close(duplicate));
        assert!(!host.exists());

        let (file, lease) = create();
        let moved = dir.join("moved");
        std::fs::rename(&host, &moved).unwrap();
        std::fs::write(&host, b"replacement").unwrap();
        drop(file);
        drop(lease);
        assert_eq!(std::fs::read(&host).unwrap(), b"replacement");
        assert!(moved.is_file());

        let link = dir.join("alias");
        std::os::unix::fs::symlink(&host, &link).unwrap();
        let file = File::open(&link).unwrap();
        let lease = reserve_file_share(file.as_fd(), access, 7).unwrap();
        assert_eq!(
            lease
                .prepare_delete_on_close(file.as_fd(), &link, r"Q:\temp-share\alias")
                .unwrap_err(),
            err::ERROR_ACCESS_DENIED
        );
        drop(file);
        drop(lease);
        assert!(link.is_symlink());
        assert_eq!(std::fs::read(&host).unwrap(), b"replacement");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn deny_modes_follow_duplicates_and_hardlinks_without_early_truncation() {
        let dir = std::env::temp_dir().join(format!("port-share-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\share-tests", &dir);
        let host = dir.join("source");
        std::fs::write(&host, b"preserve data").unwrap();
        std::fs::hard_link(&host, dir.join("alias")).unwrap();
        let name = to_wide_z(r"Q:\share-tests\source");
        let alias = to_wide_z(r"Q:\share-tests\alias");
        let renamed = to_wide_z(r"Q:\share-tests\renamed");
        unsafe {
            let open = |path: LPCWSTR, access, share, mode| {
                CreateFileW(path, access, share, null_mut(), mode, 0, null_mut())
            };
            let first = open(name.as_ptr(), GENERIC_READ, 1, OPEN_EXISTING);
            assert_ne!(first, INVALID_HANDLE_VALUE);
            let duplicate = handles::duplicate(first).unwrap();
            assert!(Arc::ptr_eq(
                &file_share_lease(first).unwrap(),
                &file_share_lease(duplicate).unwrap()
            ));
            assert_eq!(ReOpenFile(first, GENERIC_WRITE, 7, 0), INVALID_HANDLE_VALUE);
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert!(handles::close(first));
            assert!(file_share_lease(first).is_none());
            for disposition in [CREATE_ALWAYS, TRUNCATE_EXISTING, OPEN_ALWAYS, OPEN_EXISTING] {
                assert_eq!(
                    open(alias.as_ptr(), GENERIC_WRITE, 7, disposition),
                    INVALID_HANDLE_VALUE
                );
                assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            }
            assert_eq!(std::fs::read(&host).unwrap(), b"preserve data");
            assert_eq!(DeleteFileW(alias.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(MoveFileW(name.as_ptr(), renamed.as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert!(host.is_file() && dir.join("alias").is_file());
            // Both directions of sharing matter: this reader disallows
            // the already active read and must itself be refused.
            assert_eq!(
                open(alias.as_ptr(), GENERIC_READ, 0, OPEN_EXISTING),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            let second = open(alias.as_ptr(), GENERIC_READ, 7, OPEN_EXISTING);
            assert_ne!(second, INVALID_HANDLE_VALUE);
            let attributes = open(alias.as_ptr(), 0x80, 0, OPEN_EXISTING);
            assert_ne!(attributes, INVALID_HANDLE_VALUE);
            assert!(handles::close(duplicate));
            let writer = open(alias.as_ptr(), GENERIC_WRITE, 7, OPEN_EXISTING);
            assert_ne!(writer, INVALID_HANDLE_VALUE);
            assert_eq!(DeleteFileW(alias.as_ptr()), TRUE);
            assert!(!dir.join("alias").exists());
            assert_eq!(MoveFileW(name.as_ptr(), renamed.as_ptr()), TRUE);
            assert_eq!(
                std::fs::read(dir.join("renamed")).unwrap(),
                b"preserve data"
            );
            for h in [second, attributes, writer] {
                assert!(handles::close(h));
            }
            let exclusive = open(renamed.as_ptr(), GENERIC_WRITE, 0, TRUNCATE_EXISTING);
            assert_ne!(exclusive, INVALID_HANDLE_VALUE);
            assert_eq!(dir.join("renamed").metadata().unwrap().len(), 0);
            assert!(handles::close(exclusive));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn descriptor_share_lease_survives_wrapping_and_does_not_attach_to_a_replacement_file() {
        let dir = std::env::temp_dir().join(format!("port-share-fd-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\share-fd", &dir);
        let host = dir.join("current");
        std::fs::write(&host, b"one").unwrap();
        let file = File::open(&host).unwrap();
        assert_eq!(is_file_in_use(&file), Ok(false));
        let lease = reserve_file_share(file.as_fd(), GENERIC_READ, 0).unwrap();
        assert_eq!(is_file_in_use(&file), Ok(true));
        let raw = file.try_clone().unwrap();
        let wrapped = wrap_owned_fd_with_share(
            raw.into(),
            FileKind::Disk,
            r"Q:\share-fd\current".into(),
            GENERIC_READ,
            Some(lease),
        );
        assert_eq!(
            create_file(r"Q:\share-fd\current", GENERIC_READ, OPEN_EXISTING, 0),
            Err(err::ERROR_SHARING_VIOLATION)
        );
        // Simulate an external host replacing a path with an unrelated inode.
        std::fs::rename(&host, dir.join("old")).unwrap();
        std::fs::write(&host, b"two").unwrap();
        assert_eq!(is_file_in_use(&file), Ok(true));
        assert_eq!(is_file_in_use(&File::open(&host).unwrap()), Ok(false));
        let new = create_file(r"Q:\share-fd\current", GENERIC_WRITE, OPEN_EXISTING, 0).unwrap();
        assert_eq!(
            create_file(r"Q:\share-fd\old", GENERIC_READ, OPEN_EXISTING, 0),
            Err(err::ERROR_SHARING_VIOLATION)
        );
        assert!(handles::close(wrapped));
        assert_eq!(is_file_in_use(&file), Ok(false));
        let old = create_file(r"Q:\share-fd\old", GENERIC_READ, OPEN_EXISTING, 0).unwrap();
        assert!(handles::close(old));
        assert!(handles::close(new));
        drop(file);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
