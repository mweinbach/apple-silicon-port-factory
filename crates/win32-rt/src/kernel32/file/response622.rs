//! Restricted synchronous output helper for caller-opened guest response files.
//!
//! Captures a caller-opened writable synchronous regular disk file on a fixed
//! guest mount, retaining the live handle generation (`Arc<FileObj>` + handle
//! value), file identity, and `FileShareLease` across waits without holding a
//! bare raw handle or reopening the path for writing. Revalidates handle
//! liveness, fixed mount containment, non-replacement path/inode identity, and
//! write permissions before every write, then writes at the current file
//! pointer with existing `WriteFile` semantics (including append mode and
//! byte-range lock arbitration) without extra truncation.

use super::*;
use std::ffi::{CString, OsStr};
use std::io::{Seek, Write};
use std::os::unix::ffi::OsStrExt;

const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const WRITE_ACCESS: u32 = GENERIC_ALL | GENERIC_WRITE | FILE_WRITE_DATA | FILE_APPEND_DATA;

struct VerifiedLocation {
    mount_root: PathBuf,
    canon_mount_root: PathBuf,
    mount_root_id: (u64, u64),
    live_path: PathBuf,
    parent_id: (u64, u64),
    file_id: (u64, u64),
}

/// Captured handle to a caller-opened writable synchronous regular disk file
/// on a fixed guest mount.
pub(crate) struct ResponseFile {
    handle: usize,
    // Drop the retained lease clone before `file` so the open fd pins the inode.
    _lease: Arc<FileShareLease>,
    file: Arc<FileObj>,
    mount_root: PathBuf,
    canon_mount_root: PathBuf,
    mount_root_id: (u64, u64),
    live_path: PathBuf,
    parent_id: (u64, u64),
    file_id: (u64, u64),
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ResponseFile>();
};

impl std::fmt::Debug for ResponseFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResponseFile")
            .field("handle", &self.handle)
            .field("file_id", &self.file_id)
            .finish_non_exhaustive()
    }
}

fn open_dir_nofollow(parent: Option<&File>, name: &Path) -> Result<File, u32> {
    let c_name =
        CString::new(name.as_os_str().as_bytes()).map_err(|_| err::ERROR_INVALID_NAME)?;
    let fd = unsafe {
        match parent {
            Some(dir) => libc::openat(
                dir.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            ),
            None => libc::open(
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            ),
        }
    };
    if fd < 0 {
        let code = last_errno();
        return Err(match code {
            libc::ELOOP => err::ERROR_ACCESS_DENIED,
            // Darwin can return ENOTDIR instead of ELOOP for a symlink
            // opened with O_DIRECTORY | O_NOFOLLOW. Never follow it to
            // distinguish a refused link from a non-directory component.
            libc::ENOTDIR => {
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                let dir = parent.map_or(libc::AT_FDCWD, AsRawFd::as_raw_fd);
                let rc = unsafe {
                    libc::fstatat(dir, c_name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW)
                };
                if rc == 0 && st.st_mode & libc::S_IFMT == libc::S_IFLNK {
                    err::ERROR_ACCESS_DENIED
                } else {
                    err::ERROR_PATH_NOT_FOUND
                }
            }
            _ => errno_to_win32(code),
        });
    }
    // SAFETY: `fd` is a freshly opened owned descriptor checked `>= 0` above.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn walk_and_stat_leaf(
    canon_mount_root: &Path,
    mount_root_id: (u64, u64),
    tail: &Path,
) -> Result<(File, (u64, u64), (u64, u64)), u32> {
    let mut comps: Vec<&OsStr> = Vec::new();
    for comp in tail.components() {
        match comp {
            std::path::Component::Normal(part) => comps.push(part),
            _ => return Err(err::ERROR_ACCESS_DENIED),
        }
    }
    let Some((&leaf_os, dirs)) = comps.split_last() else {
        return Err(err::ERROR_ACCESS_DENIED);
    };
    let mut dir = open_dir_nofollow(None, canon_mount_root)?;
    let root_meta = dir.metadata().map_err(|e| io_err(&e))?;
    if !root_meta.is_dir() || (root_meta.dev(), root_meta.ino()) != mount_root_id {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    for &part in dirs {
        dir = open_dir_nofollow(Some(&dir), Path::new(part))?;
    }
    let parent_meta = dir.metadata().map_err(|e| io_err(&e))?;
    if !parent_meta.is_dir() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let parent_id = (parent_meta.dev(), parent_meta.ino());
    let leaf = CString::new(leaf_os.as_bytes()).map_err(|_| err::ERROR_INVALID_NAME)?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            leaf.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        let code = last_errno();
        return Err(match code {
            libc::ENOENT => err::ERROR_FILE_NOT_FOUND,
            libc::ENOTDIR => err::ERROR_PATH_NOT_FOUND,
            _ => errno_to_win32(code),
        });
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok((dir, parent_id, (st.st_dev as u64, st.st_ino as u64)))
}

fn check_file_object(file: &FileObj) -> Result<Arc<FileShareLease>, u32> {
    match file.kind {
        FileKind::Disk => {}
        FileKind::Dir => return Err(err::ERROR_ACCESS_DENIED),
        FileKind::Device => return Err(err::ERROR_INVALID_FUNCTION),
        FileKind::Console | FileKind::Pipe | FileKind::Null => {
            return Err(err::ERROR_INVALID_HANDLE);
        }
    }
    if file.flags & FILE_FLAG_OVERLAPPED != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if file.access & WRITE_ACCESS == 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if !file.owned || file.host_path.is_none() || file.is_protected_native() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let fd = file.fd();
    if fd < 0 {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if path::is_protected_fd(fd) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let fl = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if fl < 0 {
        return Err(errno_to_win32(last_errno()));
    }
    if !matches!(fl & libc::O_ACCMODE, libc::O_WRONLY | libc::O_RDWR) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let lease = file.share.as_ref().cloned().ok_or(err::ERROR_ACCESS_DENIED)?;
    if lease.ranges.is_none() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(lease)
}

fn verify_location(file: &FileObj) -> Result<VerifiedLocation, u32> {
    let win = &file.win_path;
    if win.is_empty()
        || win.contains('%')
        || win.ends_with(['\\', '/'])
        || path::device_name(win).is_some()
        || path::is_unc_path(win)
        || path::is_volume_guid_path(win)
        || win.as_bytes().get(1..3) != Some(b":\\")
        || !win.as_bytes()[0].is_ascii_alphabetic()
        || win[2..].contains([':', '?', '*'])
        || !path::absolute(win).eq_ignore_ascii_case(win)
        || !guest_dos_target(win.to_owned()).eq_ignore_ascii_case(win)
        || path::is_removable(win)
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    dos::protect_root(win)?;

    let mount_root = path::fixed_mount_root(win).ok_or(err::ERROR_ACCESS_DENIED)?;
    if !mount_root.is_absolute() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let root_meta = mount_root
        .symlink_metadata()
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if !root_meta.is_dir() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let canon_mount_root =
        std::fs::canonicalize(&mount_root).map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if canon_mount_root.parent().is_none() {
        // Reject whole-host root mounts (such as Z:\ -> /).
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let canon_root_meta = canon_mount_root
        .symlink_metadata()
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if !canon_root_meta.is_dir()
        || (canon_root_meta.dev(), canon_root_meta.ino()) != (root_meta.dev(), root_meta.ino())
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mount_root_id = (canon_root_meta.dev(), canon_root_meta.ino());

    let stored_host = file.host_path.as_ref().ok_or(err::ERROR_ACCESS_DENIED)?;
    let mapped = host_path(win)?;
    if path::is_host_private_keystore_path(stored_host)
        || path::is_protected_host_write(stored_host)
        || path::is_host_private_keystore_path(&mapped)
        || path::is_protected_host_write(&mapped)
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mapped_tail = mapped
        .strip_prefix(&mount_root)
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;
    let stored_tail = stored_host
        .strip_prefix(&mount_root)
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;

    let (parent_dir, parent_id, named_id) =
        walk_and_stat_leaf(&canon_mount_root, mount_root_id, mapped_tail)?;
    if stored_tail != mapped_tail {
        let (_, stored_parent_id, stored_named_id) =
            walk_and_stat_leaf(&canon_mount_root, mount_root_id, stored_tail)?;
        if stored_parent_id != parent_id || stored_named_id != named_id {
            return Err(err::ERROR_ACCESS_DENIED);
        }
    }

    let open_meta = file.file().metadata().map_err(|e| io_err(&e))?;
    if !open_meta.is_file() || open_meta.nlink() == 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let file_id = (open_meta.dev(), open_meta.ino());
    if file_id != named_id {
        return Err(err::ERROR_ACCESS_DENIED);
    }

    let live_path = attrs::live_path(file.file(), win)?;
    if !live_path.starts_with(&canon_mount_root)
        || live_path == canon_mount_root
        || path::is_host_private_keystore_path(&live_path)
        || path::is_protected_host_write(&live_path)
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    #[cfg(target_vendor = "apple")]
    {
        let live_parent = attrs::live_path(&parent_dir, win)?;
        if !live_parent.starts_with(&canon_mount_root)
            || live_path.parent() != Some(live_parent.as_path())
        {
            return Err(err::ERROR_ACCESS_DENIED);
        }
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = parent_dir;
    }

    Ok(VerifiedLocation {
        mount_root,
        canon_mount_root,
        mount_root_id,
        live_path,
        parent_id,
        file_id,
    })
}

impl ResponseFile {
    /// Validate and capture a caller-opened writable synchronous regular disk
    /// file handle on a fixed guest mount.
    pub(crate) fn capture(h: HANDLE) -> Result<Self, u32> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        let file = get_file(h).ok_or(err::ERROR_INVALID_HANDLE)?;
        let lease = check_file_object(&file)?;
        let loc = verify_location(&file)?;
        if !get_file(h).is_some_and(|cur| Arc::ptr_eq(&cur, &file)) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        Ok(Self {
            handle: h as usize,
            _lease: lease,
            file,
            mount_root: loc.mount_root,
            canon_mount_root: loc.canon_mount_root,
            mount_root_id: loc.mount_root_id,
            live_path: loc.live_path,
            parent_id: loc.parent_id,
            file_id: loc.file_id,
        })
    }

    fn is_live_handle(&self) -> bool {
        get_file(self.handle as HANDLE).is_some_and(|cur| Arc::ptr_eq(&cur, &self.file))
    }

    fn revalidate(&self) -> Result<(), u32> {
        if !self.is_live_handle() {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        let lease = check_file_object(&self.file)?;
        if !Arc::ptr_eq(&lease, &self._lease) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let current = verify_location(&self.file)?;
        if current.mount_root != self.mount_root
            || current.canon_mount_root != self.canon_mount_root
            || current.mount_root_id != self.mount_root_id
            || current.live_path != self.live_path
            || current.parent_id != self.parent_id
            || current.file_id != self.file_id
        {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        Ok(())
    }

    /// Revalidate the captured handle and backing file identity, then write
    /// `bytes` synchronously at the current file pointer with `WriteFile`
    /// semantics (permissions, append mode, and byte-range locks) and no
    /// extra truncation.
    pub(crate) fn write(&self, bytes: &[u8]) -> Result<usize, u32> {
        self.revalidate()?;
        let io_scope =
            crate::hitch::Scope::enter(crate::hitch::ActKind::FileIo, bytes.len() as u64);
        let res = ranges::transfer(&self.file, None, bytes.len(), true, || {
            if bytes.is_empty() {
                return Ok(0);
            }
            if !self.is_live_handle() {
                return Err(std::io::Error::from_raw_os_error(libc::EBADF));
            }
            if self.file.is_protected_native() || path::is_protected_fd(self.file.fd()) {
                return Err(std::io::Error::from_raw_os_error(libc::EACCES));
            }
            let _pending = PendingIo::begin();
            let mut f = self.file.file();
            if self.file.append {
                f.seek(std::io::SeekFrom::End(0))?;
            }
            f.write_all(bytes).map(|()| bytes.len())
        });
        let elapsed_ns = io_scope.elapsed_ns();
        drop(io_scope);
        let put_bytes = res.as_ref().copied().unwrap_or(0) as u64;
        crate::hitch::record_file_io("WriteFile", &self.file.win_path, put_bytes, elapsed_ns);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::CloseHandle;
    use std::ptr::null_mut;

    #[test]
    fn create_always_generic_write_exclusive_and_pointer_semantics() {
        let mount = path::tests::temp_mount(r"Q:\resp622-basic");
        let host = mount.root.join("out.xml");
        std::fs::write(&host, b"stale-previous-contents").unwrap();
        let win = to_wide_z(r"Q:\resp622-basic\out.xml");
        unsafe {
            let h = CreateFileW(
                win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);

            let rf = ResponseFile::capture(h).unwrap();
            assert_eq!(
                CreateFileW(
                    win.as_ptr(),
                    GENERIC_READ,
                    7,
                    null_mut(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);

            assert_eq!(rf.write(b"hello "), Ok(6));
            assert_eq!(rf.write(b"world!"), Ok(6));
            assert_eq!(rf.write(&[]), Ok(0));

            // Seeking back overwrites in place without extra truncation.
            assert_eq!(SetFilePointer(h, 6, null_mut(), 0), 6);
            assert_eq!(rf.write(b"WER"), Ok(3));
            assert_eq!(SetFilePointer(h, 0, null_mut(), 1), 9);

            drop(rf);
            assert_eq!(CloseHandle(h), TRUE);
            assert_eq!(std::fs::read(&host).unwrap(), b"hello WERld!");

            // Append-only write access respects FileObj.append semantics.
            let h_append = CreateFileW(
                win.as_ptr(),
                FILE_APPEND_DATA,
                0,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_append, INVALID_HANDLE_VALUE);
            assert_eq!(SetFilePointer(h_append, 0, null_mut(), 0), 0);
            let rf_append = ResponseFile::capture(h_append).unwrap();
            assert_eq!(rf_append.write(b"++"), Ok(2));
            drop(rf_append);
            assert_eq!(CloseHandle(h_append), TRUE);
            assert_eq!(std::fs::read(&host).unwrap(), b"hello WERld!++");
        }
    }

    #[test]
    fn close_and_reuse_invalidates_captured_handle_and_retains_lease_until_drop() {
        let mount = path::tests::temp_mount(r"Q:\resp622-close");
        let first_host = mount.root.join("first.xml");
        let second_host = mount.root.join("second.xml");
        let first_win = to_wide_z(r"Q:\resp622-close\first.xml");
        let second_win = to_wide_z(r"Q:\resp622-close\second.xml");
        unsafe {
            let h1 = CreateFileW(
                first_win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h1, INVALID_HANDLE_VALUE);
            let dup = handles::duplicate(h1).unwrap();
            let rf = ResponseFile::capture(h1).unwrap();
            let rf_dup = ResponseFile::capture(dup).unwrap();
            assert_eq!(rf.write(b"init"), Ok(4));

            // Close the caller handle and open a fresh handle to another file.
            assert_eq!(CloseHandle(h1), TRUE);
            let h2 = CreateFileW(
                second_win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h2, INVALID_HANDLE_VALUE);
            assert_ne!(h1, h2);

            assert_eq!(ResponseFile::capture(h1).err(), Some(err::ERROR_INVALID_HANDLE));
            assert_eq!(rf.write(b"stale"), Err(err::ERROR_INVALID_HANDLE));
            assert_eq!(rf.write(&[]), Err(err::ERROR_INVALID_HANDLE));
            assert_eq!(std::fs::read(&second_host).unwrap(), b"");

            // The still-live duplicate generation remains valid until closed.
            assert_eq!(rf_dup.write(b"+dup"), Ok(4));
            assert_eq!(CloseHandle(dup), TRUE);
            assert_eq!(rf_dup.write(b"late"), Err(err::ERROR_INVALID_HANDLE));

            // Retained ResponseFile instances keep the original share lease pinned until drop.
            assert_eq!(
                CreateFileW(
                    first_win.as_ptr(),
                    GENERIC_READ,
                    7,
                    null_mut(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);

            drop(rf);
            drop(rf_dup);

            // Once dropped, the share lease clears and the file can be reopened.
            let verify = CreateFileW(
                first_win.as_ptr(),
                GENERIC_READ,
                7,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(verify, INVALID_HANDLE_VALUE);
            assert_eq!(CloseHandle(verify), TRUE);
            assert_eq!(CloseHandle(h2), TRUE);
            assert_eq!(std::fs::read(&first_host).unwrap(), b"init+dup");
            assert_eq!(std::fs::read(&second_host).unwrap(), b"");
        }
    }

    #[test]
    fn rejects_invalid_non_regular_overlapped_readonly_non_fixed_and_replacement_paths() {
        let mount = path::tests::temp_mount(r"Q:\resp622-reject");
        let base_host = mount.root.join("plain.xml");
        std::fs::write(&base_host, b"seed").unwrap();
        let sub_dir = mount.root.join("subdir");
        std::fs::create_dir(&sub_dir).unwrap();
        let base_win = to_wide_z(r"Q:\resp622-reject\plain.xml");
        let dir_win = to_wide_z(r"Q:\resp622-reject\subdir");

        unsafe {
            assert_eq!(ResponseFile::capture(null_mut()).err(), Some(err::ERROR_INVALID_HANDLE));
            assert_eq!(
                ResponseFile::capture(INVALID_HANDLE_VALUE).err(),
                Some(err::ERROR_INVALID_HANDLE)
            );

            // Read-only handle is rejected.
            let h_ro = CreateFileW(
                base_win.as_ptr(),
                GENERIC_READ,
                7,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_ro, INVALID_HANDLE_VALUE);
            assert_eq!(ResponseFile::capture(h_ro).err(), Some(err::ERROR_ACCESS_DENIED));
            assert_eq!(CloseHandle(h_ro), TRUE);

            // Overlapped handle is rejected.
            let h_ov = CreateFileW(
                base_win.as_ptr(),
                GENERIC_WRITE,
                7,
                null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            assert_ne!(h_ov, INVALID_HANDLE_VALUE);
            assert_eq!(ResponseFile::capture(h_ov).err(), Some(err::ERROR_INVALID_PARAMETER));
            assert_eq!(CloseHandle(h_ov), TRUE);

            // Directory, pipe, and NUL device handles are rejected.
            let h_dir = CreateFileW(
                dir_win.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                7,
                null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                null_mut(),
            );
            assert_ne!(h_dir, INVALID_HANDLE_VALUE);
            assert_eq!(ResponseFile::capture(h_dir).err(), Some(err::ERROR_ACCESS_DENIED));
            assert_eq!(CloseHandle(h_dir), TRUE);

            let (mut rd, mut wr) = (null_mut(), null_mut());
            assert_eq!(CreatePipe(&mut rd, &mut wr, null_mut(), 0), TRUE);
            assert_eq!(ResponseFile::capture(wr).err(), Some(err::ERROR_INVALID_HANDLE));
            assert_eq!(CloseHandle(rd), TRUE);
            assert_eq!(CloseHandle(wr), TRUE);

            let nul = CreateFileW(
                to_wide_z("NUL").as_ptr(),
                GENERIC_WRITE,
                3,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(nul, INVALID_HANDLE_VALUE);
            assert_eq!(ResponseFile::capture(nul).err(), Some(err::ERROR_INVALID_HANDLE));
            assert_eq!(CloseHandle(nul), TRUE);

            // Removable mount is rejected.
            {
                let rem = path::tests::temp_mount(r"R:\");
                path::add_mount_spec(&format!("removable:R:\\={}", rem.root.display())).unwrap();
                let rem_win = to_wide_z(r"R:\out.xml");
                let h_rem = CreateFileW(
                    rem_win.as_ptr(),
                    GENERIC_WRITE,
                    0,
                    null_mut(),
                    CREATE_ALWAYS,
                    0,
                    null_mut(),
                );
                assert_ne!(h_rem, INVALID_HANDLE_VALUE);
                assert_eq!(ResponseFile::capture(h_rem).err(), Some(err::ERROR_ACCESS_DENIED));
                assert_eq!(CloseHandle(h_rem), TRUE);
            }

            // Whole-host root mount (e.g., Y:\ -> /) is rejected.
            {
                let _host_root = path::tests::scoped_mount_for_test(r"Y:\", Path::new("/"));
                let host_rel = base_host.to_string_lossy().replace('/', "\\");
                let host_win = to_wide_z(&format!("Y:{host_rel}"));
                let h_root = CreateFileW(
                    host_win.as_ptr(),
                    GENERIC_WRITE,
                    7,
                    null_mut(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                );
                assert_ne!(h_root, INVALID_HANDLE_VALUE);
                assert_eq!(ResponseFile::capture(h_root).err(), Some(err::ERROR_ACCESS_DENIED));
                assert_eq!(CloseHandle(h_root), TRUE);
            }

            // Leaf symlink and parent directory symlink are rejected on capture.
            let leaf_sym = mount.root.join("leaf-sym.xml");
            std::os::unix::fs::symlink(&base_host, &leaf_sym).unwrap();
            let leaf_sym_win = to_wide_z(r"Q:\resp622-reject\leaf-sym.xml");
            let h_sym = CreateFileW(
                leaf_sym_win.as_ptr(),
                GENERIC_WRITE,
                7,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_sym, INVALID_HANDLE_VALUE);
            assert_eq!(ResponseFile::capture(h_sym).err(), Some(err::ERROR_ACCESS_DENIED));
            assert_eq!(CloseHandle(h_sym), TRUE);

            let sub_item = sub_dir.join("item.xml");
            std::fs::write(&sub_item, b"sub").unwrap();
            let dir_sym = mount.root.join("dir-sym");
            std::os::unix::fs::symlink(&sub_dir, &dir_sym).unwrap();
            let dir_sym_win = to_wide_z(r"Q:\resp622-reject\dir-sym\item.xml");
            let h_dir_sym = CreateFileW(
                dir_sym_win.as_ptr(),
                GENERIC_WRITE,
                7,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_dir_sym, INVALID_HANDLE_VALUE);
            assert_eq!(ResponseFile::capture(h_dir_sym).err(), Some(err::ERROR_ACCESS_DENIED));
            assert_eq!(CloseHandle(h_dir_sym), TRUE);

            // Replacement with a new file at the same path fails revalidation before write.
            let rep_host = mount.root.join("replace.xml");
            let rep_moved = mount.root.join("replace-moved.xml");
            let rep_win = to_wide_z(r"Q:\resp622-reject\replace.xml");
            let h_rep = CreateFileW(
                rep_win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                0,
                null_mut(),
            );
            assert_ne!(h_rep, INVALID_HANDLE_VALUE);
            let rf_rep = ResponseFile::capture(h_rep).unwrap();
            std::fs::rename(&rep_host, &rep_moved).unwrap();
            std::fs::write(&rep_host, b"replacement").unwrap();
            assert_eq!(rf_rep.write(b"blocked"), Err(err::ERROR_ACCESS_DENIED));
            drop(rf_rep);
            assert_eq!(CloseHandle(h_rep), TRUE);
            assert_eq!(std::fs::read(&rep_moved).unwrap(), b"");
            assert_eq!(std::fs::read(&rep_host).unwrap(), b"replacement");

            // Replacement with a symlink pointing back to the moved original also fails.
            let sym_rep_host = mount.root.join("sym-replace.xml");
            let sym_rep_moved = mount.root.join("sym-replace-moved.xml");
            let sym_rep_win = to_wide_z(r"Q:\resp622-reject\sym-replace.xml");
            let h_sym_rep = CreateFileW(
                sym_rep_win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                0,
                null_mut(),
            );
            assert_ne!(h_sym_rep, INVALID_HANDLE_VALUE);
            let rf_sym_rep = ResponseFile::capture(h_sym_rep).unwrap();
            std::fs::rename(&sym_rep_host, &sym_rep_moved).unwrap();
            std::os::unix::fs::symlink(&sym_rep_moved, &sym_rep_host).unwrap();
            assert_eq!(rf_sym_rep.write(b"blocked"), Err(err::ERROR_ACCESS_DENIED));
            drop(rf_sym_rep);
            assert_eq!(CloseHandle(h_sym_rep), TRUE);
            assert_eq!(std::fs::read(&sym_rep_moved).unwrap(), b"");

            // Unlinking the path before write fails revalidation.
            let del_host = mount.root.join("unlinked.xml");
            let del_win = to_wide_z(r"Q:\resp622-reject\unlinked.xml");
            let h_del = CreateFileW(
                del_win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                0,
                null_mut(),
            );
            assert_ne!(h_del, INVALID_HANDLE_VALUE);
            let rf_del = ResponseFile::capture(h_del).unwrap();
            std::fs::remove_file(&del_host).unwrap();
            assert_eq!(rf_del.write(b"blocked"), Err(err::ERROR_FILE_NOT_FOUND));
            drop(rf_del);
            assert_eq!(CloseHandle(h_del), TRUE);

            // Protecting the file after capture blocks write on revalidation.
            let _prot = path::tests::snapshot_protected_native_for_test();
            let prot_host = mount.root.join("protected.xml");
            let prot_win = to_wide_z(r"Q:\resp622-reject\protected.xml");
            let h_prot = CreateFileW(
                prot_win.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                0,
                null_mut(),
            );
            assert_ne!(h_prot, INVALID_HANDLE_VALUE);
            let rf_prot = ResponseFile::capture(h_prot).unwrap();
            path::protect_native_file(&prot_host);
            assert_eq!(rf_prot.write(b"blocked"), Err(err::ERROR_ACCESS_DENIED));
            drop(rf_prot);
            assert_eq!(CloseHandle(h_prot), TRUE);
            assert_eq!(std::fs::read(&prot_host).unwrap(), b"");
        }
    }

    #[test]
    fn honors_byte_range_locks_from_other_open_handles() {
        let mount = path::tests::temp_mount(r"Q:\resp622-locks");
        let host = mount.root.join("locked.xml");
        let win = to_wide_z(r"Q:\resp622-locks\locked.xml");
        unsafe {
            let a = CreateFileW(
                win.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                3,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            let b = CreateFileW(
                win.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                3,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(a, INVALID_HANDLE_VALUE);
            assert_ne!(b, INVALID_HANDLE_VALUE);

            let rf = ResponseFile::capture(a).unwrap();
            assert_eq!(LockFile(b, 0, 0, 4, 0), TRUE);
            assert_eq!(rf.write(b"abcd"), Err(ranges::VIOLATION));
            assert_eq!(std::fs::read(&host).unwrap(), b"");

            assert_eq!(UnlockFile(b, 0, 0, 4, 0), TRUE);
            assert_eq!(rf.write(b"abcd"), Ok(4));
            assert_eq!(std::fs::read(&host).unwrap(), b"abcd");

            drop(rf);
            assert_eq!(CloseHandle(a), TRUE);
            assert_eq!(CloseHandle(b), TRUE);
        }
    }
}
