//! Fixed-mount cache directories. Pin the directory as well as each child:
//! two individually valid files need not belong to the inspected directory.
use super::*;

pub(crate) struct FixedDirectory {
    name: String,
    root: PathBuf,
    host: PathBuf,
    pin: File,
    id: Identity,
    traversal: bool,
}

impl FixedDirectory {
    pub(crate) fn open(name: &str, root: &Path) -> Result<Self, u32> {
        Self::open_dir(name, root, false)
    }

    fn open_dir(name: &str, root: &Path, traversal: bool) -> Result<Self, u32> {
        if !root.is_absolute()
            || path::fixed_mount_root(name).as_deref() != Some(root)
            || !guest_dos_target(name.to_owned()).eq_ignore_ascii_case(name)
            || path::is_unc_path(name)
            || name.contains('%')
        {
            return Err(DENIED);
        }
        let canonical = root.canonicalize().map_err(|_| DENIED)?;
        let mapped = host_path(name)?;
        let tail = mapped.strip_prefix(root).map_err(|_| DENIED)?;
        if canonical.parent().is_none()
            || (!traversal && tail.as_os_str().is_empty())
            || !tail
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(DENIED);
        }
        let host = canonical.join(tail);
        if path::is_host_private_keystore_path(&host)
            || (!traversal && path::is_protected_host_remove_or_rename(&host))
        {
            return Err(DENIED);
        }
        let pin = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_CLOEXEC)
            .open(&host)
            .map_err(|e| io_err(&e))?;
        let id = stamp(&pin.metadata().map_err(|e| io_err(&e))?).id;
        let protected = if traversal {
            path::is_protected_traversal_fd(pin.as_raw_fd())
        } else {
            path::is_protected_fd(pin.as_raw_fd())
        };
        if attrs::live_path(&pin, name)? != host || protected {
            return Err(DENIED);
        }
        Ok(Self {
            name: name.to_owned(),
            root: root.to_owned(),
            host,
            pin,
            id,
            traversal,
        })
    }

    fn verify(&self) -> Result<(), u32> {
        let current = Self::open_dir(&self.name, &self.root, self.traversal)?;
        if current.id != self.id || current.host != self.host {
            return Err(DENIED);
        }
        Ok(())
    }

    pub(crate) fn entries(&self, budget: &mut usize) -> Result<Vec<String>, u32> {
        self.verify()?;
        let mut names = Vec::new();
        // A fresh file description keeps the enumeration offset private.
        // Never follow a path substituted between verify() and read_dir().
        struct Stream(*mut libc::DIR);
        impl Drop for Stream {
            fn drop(&mut self) {
                unsafe {
                    libc::closedir(self.0);
                }
            }
        }
        unsafe {
            let fd = libc::openat(
                self.pin.as_raw_fd(),
                c".".as_ptr(),
                libc::O_DIRECTORY | libc::O_RDONLY | libc::O_CLOEXEC,
            );
            if fd < 0 {
                return Err(errno_to_win32(last_errno()));
            }
            let dir = libc::fdopendir(fd);
            if dir.is_null() {
                let code = errno_to_win32(last_errno());
                libc::close(fd);
                return Err(code);
            }
            let dir = Stream(dir);
            loop {
                *libc::__error() = 0;
                let item = libc::readdir(dir.0);
                if item.is_null() {
                    let code = last_errno();
                    if code != 0 {
                        return Err(errno_to_win32(code));
                    }
                    break;
                }
                let name = std::ffi::CStr::from_ptr((*item).d_name.as_ptr());
                if matches!(name.to_bytes(), b"." | b"..") {
                    continue;
                }
                *budget = budget.checked_sub(1).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
                names.push(
                    name.to_str()
                        .map_err(|_| err::ERROR_INVALID_NAME)?
                        .to_owned(),
                );
            }
        }
        self.verify()?;
        names.sort_unstable();
        Ok(names)
    }

    pub(crate) fn child(&self, leaf: &str) -> Result<Self, u32> {
        let name = self.child_name(leaf)?;
        let dir = Self::open(&name, &self.root)?;
        self.verify()?;
        if dir.host.parent() != Some(&self.host) {
            return Err(DENIED);
        }
        Ok(dir)
    }

    fn child_name(&self, leaf: &str) -> Result<String, u32> {
        if leaf.is_empty()
            || leaf.ends_with(['.', ' '])
            || leaf.contains(['\\', '/', ':', '*', '?', '%'])
            || path::device_name(leaf).is_some()
        {
            return Err(DENIED);
        }
        let name = format!(r"{}\{leaf}", self.name.trim_end_matches('\\'));
        if path::fixed_mount_root(&name).as_ref() != Some(&self.root)
            || !guest_dos_target(name.clone()).eq_ignore_ascii_case(&name)
        {
            return Err(DENIED);
        }
        Ok(name)
    }

    pub(crate) fn pin_child(&self, leaf: &str) -> Result<Slot, u32> {
        let slot = Slot::destination(&self.child_name(leaf)?)?;
        if slot.child_stamp().is_none_or(|s| s.parent != self.id) {
            return Err(DENIED);
        }
        Ok(slot)
    }

    /// Attribute-only probe. Never open a native image or follow a link.
    pub(crate) fn regular_child_exists(&self, leaf: &str) -> Result<bool, u32> {
        self.verify()?;
        let name = self.child_name(leaf)?;
        let entry = Entry::open(&name, &host_path(&name)?)?;
        if stamp(&entry.parent.metadata().map_err(|e| io_err(&e))?).id != self.id {
            return Err(DENIED);
        }
        match entry.stat() {
            Ok(st) if st.st_mode & libc::S_IFMT == libc::S_IFREG => Ok(true),
            Ok(_) => Err(DENIED),
            Err(err::ERROR_FILE_NOT_FOUND) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Hold a read-only cache snapshot with FILE_SHARE_READ. An index
    /// lock file can legitimately be empty, so don't read its contents.
    pub(crate) fn lock_reader(&self, leaf: &str) -> Result<Slot, u32> {
        self.verify()?;
        let slot = Slot::open(&self.child_name(leaf)?, Intent::ReadDenyDelete)?;
        self.verify_reader(&slot)?;
        Ok(slot)
    }

    /// A mounted root can be traversed to read an image, but never hand
    /// this directory to a cache writer or a directory pruning operation.
    pub(crate) fn read_image(source: &FileObj, max: usize) -> Result<(Slot, Vec<u8>), u32> {
        let root = path::fixed_mount_root(&source.win_path).ok_or(DENIED)?;
        let (dir, leaf) = source.win_path.rsplit_once('\\').ok_or(DENIED)?;
        let dir = if dir.len() == 2 {
            &source.win_path[..3]
        } else {
            dir
        };
        let folder = Self::open_dir(dir, &root, true)?;
        let lease = source.share.as_deref().ok_or(DENIED)?;
        let slot = Slot::open_for(
            &folder.child_name(leaf)?,
            Intent::ReadDenyDelete,
            Some(lease),
        )?;
        folder.verify_reader(&slot)?;
        let original = source.file().metadata().map_err(|e| io_err(&e))?;
        if slot.original != Some(stamp(&original)) {
            return Err(DENIED);
        }
        let bytes = slot.read_all(max)?;
        folder.verify_reader(&slot)?;
        Ok((slot, bytes))
    }

    pub(crate) fn verify_reader(&self, slot: &Slot) -> Result<(), u32> {
        self.verify()?;
        if slot.child_stamp().is_none_or(|s| s.parent != self.id) {
            return Err(DENIED);
        }
        slot.verify(false)
    }

    pub(crate) fn prune_empty(self) -> Result<(), u32> {
        self.verify()?;
        remove_checked(&self.name, true, Some(self.id), None)
    }

    /// Detach a two-file entry in one exclusive rename. Only unlink the two
    /// descriptors we inspected. Never walk or recursively delete a substitute.
    pub(crate) fn retire_pair(&self, dir: Self, pair: [Slot; 2]) -> Result<(), u32> {
        self.retire_pair_with(dir, pair, Slot::remove)
    }

    fn retire_pair_with(
        &self,
        dir: Self,
        pair: [Slot; 2],
        remove_second: impl FnOnce(Slot) -> Result<(), u32>,
    ) -> Result<(), u32> {
        self.verify()?;
        dir.verify()?;
        if dir.host.parent() != Some(&self.host) || pair[0].host == pair[1].host {
            return Err(DENIED);
        }
        if dir.entries(&mut 2)?.len() != 2 {
            return Err(DENIED);
        }
        for slot in &pair {
            if slot.child_stamp().is_none_or(|c| c.parent != dir.id) {
                return Err(DENIED);
            }
            slot.verify(false)?;
        }
        let original = Entry::open(&dir.name, &host_path(&dir.name)?)?;
        if stamp(&original.parent.metadata().map_err(|e| io_err(&e))?).id != self.id {
            return Err(DENIED);
        }
        let leaf = format!(
            ".retired-{:08x}{:08x}",
            unsafe { libc::arc4random() },
            unsafe { libc::arc4random() }
        );
        let staged = self.child_name(&leaf)?;
        let tmp = std::ffi::CString::new(leaf).map_err(|_| DENIED)?;
        let fd = self.pin.as_raw_fd();
        let rename = |src: &std::ffi::CStr, dst: &std::ffi::CStr| {
            if unsafe { libc::renameatx_np(fd, src.as_ptr(), fd, dst.as_ptr(), libc::RENAME_EXCL) }
                != 0
            {
                Err(errno_to_win32(last_errno()))
            } else {
                Ok(())
            }
        };
        let before = original.stat()?;
        if (before.st_dev as u64, before.st_ino as u64) != dir.id {
            return Err(DENIED);
        }
        rename(&original.leaf, &tmp)?;
        let retire = || {
            let moved = Self::open(&staged, &self.root)?;
            if moved.id != dir.id || moved.entries(&mut 2)?.len() != 2 {
                return Err(DENIED);
            }
            let current = |slot: &Slot| {
                let leaf = slot.name.rsplit_once('\\').ok_or(DENIED)?.1;
                let pinned = moved.pin_child(leaf)?;
                if pinned.child_stamp() != slot.child_stamp() {
                    return Err(DENIED);
                }
                Ok(pinned)
            };
            let first = current(&pair[0])?;
            let second = current(&pair[1])?;
            // Retain a recovery link to the exact inode until both original
            // names are gone. An open Darwin fd alone cannot be relinked.
            let backup = Slot::destination(&moved.child_name(".rollback")?)?;
            same_dir(&first.entry, &backup.entry)?;
            if backup.exists() {
                return Err(DENIED);
            }
            let id = first.original.ok_or(DENIED)?.id;
            let fd = moved.pin.as_raw_fd();
            first.verify(false)?;
            if unsafe {
                libc::linkat(
                    fd,
                    first.entry.leaf.as_ptr(),
                    fd,
                    backup.entry.leaf.as_ptr(),
                    0,
                )
            } != 0
            {
                return Err(errno_to_win32(last_errno()));
            }
            // Creating a link changes ctime and nlink. Keep checking the
            // original descriptor and both names rather than refreshing the
            // stamp from a potentially substituted directory entry.
            let check_backup = || {
                moved.verify()?;
                let st = backup.entry.stat()?;
                if (st.st_dev as u64, st.st_ino as u64) != id {
                    return Err(DENIED);
                }
                Ok(())
            };
            check_backup()?;
            if let Err(error) = remove_pinned(&first.name, first.object()?.file()) {
                remove_checked(&backup.name, false, Some(id), None)?;
                return Err(error);
            }
            if let Err(error) = remove_second(second) {
                check_backup()?;
                if unsafe {
                    libc::renameatx_np(
                        fd,
                        backup.entry.leaf.as_ptr(),
                        fd,
                        first.entry.leaf.as_ptr(),
                        libc::RENAME_EXCL,
                    )
                } != 0
                {
                    return Err(errno_to_win32(last_errno()));
                }
                return Err(error);
            }
            Ok((moved, backup.name, id))
        };
        let (moved, backup, id) = match retire() {
            Ok(d) => d,
            Err(error) => {
                if Self::open(&staged, &self.root).is_ok_and(|d| d.id == dir.id) {
                    rename(&tmp, &original.leaf)?;
                }
                return Err(error);
            }
        };
        // Committed. Never publish a partially cleaned entry back under the
        // original name if the final staging cleanup itself fails.
        moved.verify()?;
        remove_checked(&backup, false, Some(id), None)?;
        moved.prune_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn second_unlink_failure_restores_the_same_inodes_without_clobbering_replacements() {
        let mount = path::tests::temp_mount(r"Q:\pairrollback");
        let dir = mount.root.join("cache/item");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("payload"), b"saved").unwrap();
        fs::write(dir.join("info"), b"metadata").unwrap();
        let parent = FixedDirectory::open(r"Q:\pairrollback\cache", &mount.root).unwrap();
        let inode = |p: &Path| fs::metadata(p).unwrap().ino();
        let payload = inode(&dir.join("payload"));
        let info = inode(&dir.join("info"));
        for replace in [false, true] {
            let item = parent.child("item").unwrap();
            let pair = [
                item.pin_child("payload").unwrap(),
                item.pin_child("info").unwrap(),
            ];
            let result = parent.retire_pair_with(item, pair, |second| {
                let moved = second.host.parent().unwrap();
                assert!(!moved.join("payload").exists());
                if replace {
                    fs::write(moved.join("payload"), b"replacement").unwrap();
                }
                Err(DENIED)
            });
            assert!(result.is_err());
            assert_eq!(inode(&dir.join("info")), info);
            assert_eq!(fs::read(dir.join("info")).unwrap(), b"metadata");
            let recovered = if replace {
                assert_eq!(fs::read(dir.join("payload")).unwrap(), b"replacement");
                dir.join(".rollback")
            } else {
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
                dir.join("payload")
            };
            assert_eq!(inode(&recovered), payload);
            assert_eq!(fs::read(recovered).unwrap(), b"saved");
        }
    }
}
