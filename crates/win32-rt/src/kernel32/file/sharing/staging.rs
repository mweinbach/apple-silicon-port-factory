//! Descriptor-relative, same-directory updates shared by resource and
//! version installers. Never truncate the original while parsing it. The
//! guest share table, live mount checks and Win32 byte locks also apply to
//! files opened by internal implementation code.
use super::*;
mod directory;
pub(crate) use directory::FixedDirectory;

const DENIED: u32 = err::ERROR_ACCESS_DENIED;

// IPersistFile::Save can create a file and still fail. Only the descriptor
// from the actual exclusive creation proves which file belongs to this call.
// Scope captures to the innermost synchronous save, never to other threads.
struct Creation {
    name: String,
    file: Option<Result<File, u32>>,
}

thread_local! {
    static CREATIONS: std::cell::RefCell<Vec<Creation>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(in crate::kernel32::file) fn note_created(name: &str, file: &File) {
    CREATIONS.with_borrow_mut(|stack| {
        if let Some(c) = stack.last_mut() {
            if c.file.is_none() && c.name.eq_ignore_ascii_case(name) {
                c.file = Some(file.try_clone().map_err(|e| io_err(&e)));
            }
        }
    });
}

pub(crate) fn capture_creation<T>(
    name: &str,
    save: impl FnOnce() -> T,
) -> Result<(T, Result<Slot, u32>), u32> {
    struct Scope;
    impl Drop for Scope {
        fn drop(&mut self) {
            CREATIONS.with_borrow_mut(|stack| stack.pop());
        }
    }
    CREATIONS.with_borrow_mut(|stack| {
        if stack.len() >= 16 {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        stack.push(Creation { name: name.to_owned(), file: None });
        Ok(())
    })?;
    let scope = Scope;
    let result = save();
    let file = CREATIONS.with_borrow_mut(|stack| stack.last_mut().unwrap().file.take());
    drop(scope);
    let saved = file.unwrap_or(Err(err::ERROR_FILE_NOT_FOUND)).and_then(|pin| {
        let slot = Slot::destination(name)?;
        let meta = pin.metadata().map_err(|e| io_err(&e))?;
        if slot.original != Some(stamp(&meta)) {
            return Err(DENIED);
        }
        Ok(slot)
    });
    Ok((result, saved))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    id: Identity,
    length: u64,
    change: (i64, i64),
}

/// Identifies a privately created file and its containing directory without
/// keeping either open or preventing subsequent guest writes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChildStamp {
    parent: Identity,
    file: Stamp,
}
fn stamp(meta: &std::fs::Metadata) -> Stamp {
    Stamp {
        id: (meta.dev(), meta.ino()),
        length: meta.len(),
        change: (meta.ctime(), meta.ctime_nsec()),
    }
}

pub(crate) struct Slot {
    name: String,
    host: PathBuf,
    entry: Entry,
    file: Option<Arc<FileObj>>,
    original: Option<Stamp>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Read,
    ReadDenyDelete,
    Replace,
    Create,
}

fn same_dir(a: &Entry, b: &Entry) -> Result<(), u32> {
    let left = a.parent.metadata().map_err(|e| io_err(&e))?;
    let right = b.parent.metadata().map_err(|e| io_err(&e))?;
    if stamp(&left).id != stamp(&right).id {
        return Err(DENIED);
    }
    Ok(())
}

impl Slot {
    pub(crate) fn source(name: &str) -> Result<Self, u32> {
        Self::open(name, Intent::Read)
    }
    pub(crate) fn destination(name: &str) -> Result<Self, u32> {
        Self::open(name, Intent::Replace)
    }

    fn open(name: &str, intent: Intent) -> Result<Self, u32> {
        Self::open_for(name, intent, None)
    }

    fn open_for(name: &str, intent: Intent, source: Option<&FileShareLease>) -> Result<Self, u32> {
        if name.is_empty()
            || name.contains('%')
            || name.ends_with(['\\', '/'])
            || path::device_name(name).is_some()
            || name.starts_with(r"\\")
            || path::is_unc_path(name)
        {
            return Err(err::ERROR_INVALID_NAME);
        }
        let name = path::absolute(name);
        if name.as_bytes().get(1..3) != Some(b":\\") || name[2..].contains([':', '?', '*']) {
            return Err(err::ERROR_INVALID_NAME);
        }
        dos::protect_root(&name)?;
        let host = host_path(&name)?;
        let entry = Entry::open(&name, &host)?;
        let mut slot = Self {
            name,
            host,
            entry,
            file: None,
            original: None,
        };

        let flags = libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let (flags, access) = match intent {
            Intent::Read | Intent::ReadDenyDelete => (flags | libc::O_RDONLY, GENERIC_READ),
            Intent::Replace => (flags | libc::O_RDONLY, GENERIC_READ | DELETE_ACCESS),
            Intent::Create => (
                flags | libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                GENERIC_READ | GENERIC_WRITE | DELETE_ACCESS,
            ),
        };
        if intent != Intent::Create {
            match slot.entry.stat() {
                Ok(st) if st.st_mode & libc::S_IFMT != libc::S_IFREG || st.st_nlink != 1 => {
                    return Err(DENIED)
                }
                Ok(st) if intent == Intent::Replace && st.st_mode & 0o200 == 0 => {
                    return Err(err::ERROR_WRITE_PROTECT)
                }
                Err(err::ERROR_FILE_NOT_FOUND) if intent == Intent::Replace => return Ok(slot),
                Err(error) => return Err(error),
                _ => (),
            }
        }
        let fd = unsafe {
            libc::openat(
                slot.entry.parent.as_raw_fd(),
                slot.entry.leaf.as_ptr(),
                flags,
                0o600i32,
            )
        };
        if fd < 0 {
            return Err(errno_to_win32(last_errno()));
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let prepared = (|| {
            let meta = file.metadata().map_err(|e| io_err(&e))?;
            if !meta.is_file() || meta.nlink() != 1 || path::is_protected_fd(fd) {
                return Err(DENIED);
            }
            attrs::validate_open_file(&file, &slot.name, &meta)?;
            let share = if intent == Intent::ReadDenyDelete { 1 } else { 5 };
            let lease = match source {
                Some(src) => acquire_for(stamp(&meta).id, access_mask(access), share as u8, Some(src))?,
                None => reserve_file_share(file.as_fd(), access, share)?,
            };
            Ok((lease, stamp(&meta)))
        })();
        let (lease, original) = match prepared {
            Ok(v) => v,
            Err(e) => {
                if intent == Intent::Create {
                    let _ = remove_pinned(&slot.name, &file);
                }
                return Err(e);
            }
        };
        let mut object = FileObj::new(
            file,
            FileKind::Disk,
            slot.name.clone(),
            Some(slot.host.clone()),
            access,
            0,
        );
        object.share = Some(lease);
        slot.file = Some(Arc::new(object));
        slot.original = Some(original);
        Ok(slot)
    }

    pub(crate) fn exists(&self) -> bool {
        self.file.is_some()
    }
    pub(crate) fn stamp(&self) -> Option<Stamp> {
        self.original
    }

    pub(crate) fn child_stamp(&self) -> Option<ChildStamp> {
        Some(ChildStamp {
            parent: stamp(&self.entry.parent.metadata().ok()?).id,
            file: self.original?,
        })
    }

    /// Never recurse or remove a replacement directory. The still-open
    /// parent pins its identity across the two namespace operations.
    pub(crate) fn remove_only_child(self, expected: ChildStamp) -> Result<(), u32> {
        if self.child_stamp() != Some(expected) {
            return Err(DENIED);
        }
        let (dir, _) = self.name.rsplit_once('\\').ok_or(DENIED)?;
        let parent = self.host.parent().ok_or(DENIED)?;
        if host_path(dir)? != parent || !parent.symlink_metadata().is_ok_and(|m| {
            m.is_dir() && stamp(&m).id == expected.parent
        }) {
            return Err(DENIED);
        }
        let mut items = std::fs::read_dir(parent).map_err(|e| io_err(&e))?;
        if items.next().transpose().map_err(|e| io_err(&e))?.is_none_or(|e| e.path() != self.host)
            || items.next().is_some()
        {
            return Err(err::ERROR_DIR_NOT_EMPTY);
        }
        self.verify(false)?;
        remove_pinned(&self.name, self.object()?.file())?;
        remove_checked(dir, true, Some(expected.parent), None)
    }

    fn object(&self) -> Result<&Arc<FileObj>, u32> {
        self.file.as_ref().ok_or(err::ERROR_FILE_NOT_FOUND)
    }

    fn verify(&self, allow_write: bool) -> Result<(), u32> {
        if host_path(&self.name)? != self.host {
            return Err(DENIED);
        }
        same_dir(&self.entry, &Entry::open(&self.name, &self.host)?)?;
        let Some(object) = &self.file else {
            return match self.entry.stat() {
                Err(err::ERROR_FILE_NOT_FOUND) => Ok(()),
                Err(e) => Err(e),
                Ok(_) => Err(err::ERROR_FILE_EXISTS),
            };
        };
        let st = self.entry.stat()?;
        let meta = object.file().metadata().map_err(|e| io_err(&e))?;
        if st.st_mode & libc::S_IFMT != libc::S_IFREG
            || meta.nlink() != 1
            || stamp(&meta).id != (st.st_dev as u64, st.st_ino as u64)
            || object.is_protected_native()
            || (!allow_write && self.original != Some(stamp(&meta)))
        {
            return Err(DENIED);
        }
        attrs::validate_open_file(object.file(), &self.name, &meta)
    }

    pub(crate) fn inspect<T>(
        &self,
        read: impl FnOnce(&File, u64) -> Result<T, u32>,
    ) -> Result<T, u32> {
        let object = self.object()?;
        let size = object.file().metadata().map_err(|e| io_err(&e))?.len();
        let _guard = ranges::access(object, Some(0), size as usize, false)?;
        read(object.file(), size)
    }

    pub(crate) fn read_all(&self, max: usize) -> Result<Vec<u8>, u32> {
        self.inspect(|file, size| {
            if size > max as u64 {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            let mut bytes = vec![0; size as usize];
            file.read_exact_at(&mut bytes, 0).map_err(|e| io_err(&e))?;
            Ok(bytes)
        })
    }

    pub(crate) fn remove(self) -> Result<(), u32> {
        self.verify(false)?;
        remove_pinned(&self.name, self.object()?.file())
    }

    pub(crate) fn temporary(&self, prefix: &str) -> Result<Temporary, u32> {
        static SERIAL: AtomicUsize = AtomicUsize::new(1);
        let dir = self
            .name
            .rsplit_once('\\')
            .ok_or(err::ERROR_INVALID_NAME)?
            .0;
        for _ in 0..128 {
            let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
            let file = format!("{prefix}{serial:04x}.tmp");
            let name = format!(r"{dir}\{file}");
            if name.eq_ignore_ascii_case(&self.name) {
                continue;
            }
            match Slot::open(&name, Intent::Create) {
                Ok(slot) => {
                    let temp = Temporary {
                        slot,
                        cleanup: true,
                    };
                    same_dir(&self.entry, &temp.slot.entry)?;
                    return Ok(temp);
                }
                Err(err::ERROR_FILE_EXISTS | err::ERROR_ALREADY_EXISTS) => continue,
                Err(e) => return Err(e),
            }
        }
        Err(err::ERROR_FILE_EXISTS)
    }

    /// For batch creation keep the installed inode pinned until the entire
    /// batch is committed. Rollback must not reopen an unrelated replacement.
    pub(crate) fn install_new(mut self, temp: Temporary) -> Result<Self, u32> {
        if self.exists() {
            return Err(err::ERROR_FILE_EXISTS);
        }
        let pinned = Arc::clone(temp.slot.object()?);
        self.install(temp)?;
        let meta = pinned.file().metadata().map_err(|e| io_err(&e))?;
        self.original = Some(stamp(&meta));
        self.file = Some(pinned);
        self.verify(false)?;
        Ok(self)
    }

    pub(crate) fn install(&self, mut temp: Temporary) -> Result<(), u32> {
        self.verify(false)?;
        temp.slot.verify(temp.cleanup)?;
        same_dir(&self.entry, &temp.slot.entry)?;
        let object = temp.slot.object()?;
        if self
            .original
            .is_some_and(|id| temp.slot.original.is_some_and(|t| t.id == id.id))
        {
            return Err(DENIED);
        }
        if let Some(old) = &self.file {
            let info = old.file().metadata().map_err(|e| io_err(&e))?;
            if info.mode() & 0o200 == 0 {
                return Err(err::ERROR_WRITE_PROTECT);
            }
            object
                .file()
                .set_permissions(std::fs::Permissions::from_mode(info.mode() & 0o777))
                .map_err(|e| io_err(&e))?;
        }
        object.file().sync_all().map_err(|e| io_err(&e))?;
        let from = identity::LinkChange::capture(&temp.slot.host);
        let to = identity::LinkChange::capture(&self.host);
        let rc = unsafe {
            libc::renameatx_np(
                temp.slot.entry.parent.as_raw_fd(),
                temp.slot.entry.leaf.as_ptr(),
                self.entry.parent.as_raw_fd(),
                self.entry.leaf.as_ptr(),
                if self.exists() { 0 } else { libc::RENAME_EXCL },
            )
        };
        if rc != 0 {
            return Err(errno_to_win32(last_errno()));
        }
        temp.cleanup = false;
        if !self.exists() {
            note_created(&self.name, object.file());
        }
        if let Some(link) = to {
            link.commit(None);
        }
        if let Some(link) = from {
            link.commit(Some(&self.host));
        }
        Ok(())
    }
}

pub(crate) struct Temporary {
    pub(crate) slot: Slot,
    cleanup: bool,
}

impl Temporary {
    pub(crate) fn reuse(name: &str, expected: Stamp) -> Result<Self, u32> {
        let slot = Slot::destination(name)?;
        if slot.original != Some(expected) {
            return Err(DENIED);
        }
        Ok(Self {
            slot,
            cleanup: false,
        })
    }

    pub(crate) fn filename(&self) -> &str {
        self.slot.name.rsplit('\\').next().unwrap_or("")
    }

    pub(crate) fn keep(mut self) -> Result<Stamp, u32> {
        self.slot.verify(true)?;
        let meta = self
            .slot
            .object()?
            .file()
            .metadata()
            .map_err(|e| io_err(&e))?;
        self.cleanup = false;
        Ok(stamp(&meta))
    }

    pub(crate) fn write_all(&self, bytes: &[u8]) -> Result<(), u32> {
        if !self.cleanup {
            return Err(DENIED);
        }
        let object = self.slot.object()?;
        let _guard = ranges::access(object, Some(0), bytes.len(), true)?;
        object
            .file()
            .write_all_at(bytes, 0)
            .map_err(|e| io_err(&e))?;
        object
            .file()
            .set_len(bytes.len() as u64)
            .map_err(|e| io_err(&e))
    }

    pub(crate) fn expand(&self, src: &Slot) -> Result<(), u32> {
        if !self.cleanup {
            return Err(DENIED);
        }
        let input = src.object()?;
        let output = self.slot.object()?;
        let source = handles::insert(input.clone());
        let dest = handles::insert(output.clone());
        let n = match (i32::try_from(source as usize), i32::try_from(dest as usize)) {
            (Ok(s), Ok(d)) => unsafe { crate::kernel32::lz::LZCopy(s, d) },
            _ => -5,
        };
        // LZCopy can close the source after detecting a compressed
        // stream. Only retire temporary references that still belong to us.
        for (handle, owner) in [(source, input), (dest, output)] {
            if get_file(handle).is_some_and(|f| Arc::ptr_eq(&f, owner)) {
                handles::close(handle);
            }
        }

        match n {
            -5 => Err(err::ERROR_NOT_ENOUGH_MEMORY),
            -4 => Err(112), // ERROR_DISK_FULL
            n if n < 0 => Err(err::ERROR_INVALID_DATA),
            _ => src.verify(false),
        }
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if self.cleanup {
            if let Some(object) = &self.slot.file {
                if let Err(error) = remove_pinned(&self.slot.name, object.file()) {
                    log::warn!("guest staging file cleanup failed with error {error}");
                }
            }
        }
    }
}
