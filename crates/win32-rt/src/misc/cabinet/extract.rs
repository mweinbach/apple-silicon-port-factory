//! Destination checks for the native cabinet Extract callback. All path
//! resolution uses the guest mount table. A directory descriptor anchors
//! mutations because CreateFile(CREATE_ALWAYS) follows links and truncates
//! before a caller can inspect the opened file.

#[path = "cleanup.rs"]
pub(super) mod cleanup;

use super::{
    ActiveCabStream, ParsedFile, ParsedFolder, CB_MAX_FILENAME, CFFILE_CONTINUED_FROM_PREV,
    CFFILE_CONTINUED_PREV_AND_NEXT, CFFILE_CONTINUED_TO_NEXT, EXTRACT_EXTRACTFILES, FDIERROR_BAD_COMPR_TYPE,
    FDIERROR_CORRUPT_CABINET, TCOMP_MASK_TYPE, TCOMP_TYPE_MSZIP, TCOMP_TYPE_NONE,
};
use super::{EXTRACT_FILLFILELIST, FILELIST, SESSION};
use crate::kernel32::file::{wrap_owned_fd, FileKind};
use crate::path;
use crate::types::{err::*, errno_to_win32, FALSE, HANDLE};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;

pub(super) fn io_error(e: io::Error) -> u32 {
    match e.raw_os_error() {
        Some(libc::ELOOP) => ERROR_ACCESS_DENIED,
        Some(n) => errno_to_win32(n),
        None => ERROR_GEN_FAILURE,
    }
}

// Validate the original spelling before the VFS can normalize away a prefix,
// expand environment variables, or discard a parent component.
pub(super) fn valid_member(bytes: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(bytes) else {
        return false;
    };
    if name.len() >= CB_MAX_FILENAME || name.contains('%') && crate::kernel32::process::expand_env(name) != name {
        return false;
    }
    name.split(['/', '\\']).all(|part| {
        if part.is_empty() || part.ends_with(['.', ' ']) || part.bytes().any(|b| b < 32 || b"<>:\"|?*".contains(&b)) {
            return false;
        }
        // Win32 treats a reserved DOS basename plus an extension as the device.
        let base = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        if path::device_name(&base).is_some() || matches!(base.as_str(), "AUX" | "PRN" | "CLOCK$") {
            return false;
        }
        !matches!(
            base.strip_prefix("COM").or_else(|| base.strip_prefix("LPT")),
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        )
    })
}

pub(super) struct Destination {
    pub(super) display: String,
    // None for cabinet.Extract, Some(empty) for Advpack's unfiltered mode.
    advpack: Option<Vec<String>>,
    files: HashMap<String, *mut FILELIST>,
    filter: Option<HashMap<String, *mut FILELIST>>,
    root: Option<Directory>,
    pending: Cell<Option<PendingFile>>,
}

struct Directory {
    win: String,
    host: PathBuf,
    file: File,
}

// Wine 12.0-rc2 dlls/cabinet/cabinet_main.c file_in_list and
// fdi_notify_extract (Copyright 2002 Patrik Stridvall, LGPL-2.1-or-later).
// Keep the first matching node and reject cycles before opening any output.
// FILELIST is guest data and can be unaligned, including the DoExtract field.
unsafe fn read_list(mut head: *mut FILELIST, writable: bool) -> Result<HashMap<String, *mut FILELIST>, u32> {
    use crate::kernel32::memory::inaccessible;
    let mut seen = HashSet::new();
    let mut files = HashMap::new();
    while !head.is_null() {
        if !seen.insert(head) {
            return Err(ERROR_INVALID_DATA);
        }
        if inaccessible(head as usize, std::mem::size_of::<FILELIST>(), false).is_some() {
            return Err(ERROR_NOACCESS);
        }
        let item = head.read_unaligned();
        if writable
            && item.DoExtract != FALSE
            && inaccessible(
                std::ptr::addr_of_mut!((*head).DoExtract) as usize,
                std::mem::size_of::<i32>(),
                true,
            )
            .is_some()
        {
            return Err(ERROR_NOACCESS);
        }
        let name = item.FileName;
        let bound = inaccessible(name as usize, CB_MAX_FILENAME, false)
            .map_or(CB_MAX_FILENAME, |bad| bad.saturating_sub(name as usize));
        if name.is_null() || bound == 0 {
            return Err(ERROR_NOACCESS);
        }
        let len = libc::strnlen(name.cast(), bound);
        if len == bound {
            return Err(ERROR_INVALID_NAME);
        }
        let key = std::str::from_utf8(std::slice::from_raw_parts(name, len))
            .map_err(|_| ERROR_NO_UNICODE_TRANSLATION)?
            .to_ascii_lowercase();
        files.entry(key).or_insert(head);
        head = item.next;
    }
    Ok(files)
}

impl Destination {
    pub(super) unsafe fn from_session(session: *mut SESSION, advpack: Option<Vec<String>>) -> Result<Self, u32> {
        let operation = std::ptr::addr_of!((*session).Operation).read_unaligned();
        let directory = std::ptr::addr_of!((*session).Destination).read_unaligned();
        let filter = std::ptr::addr_of!((*session).FilterList).read_unaligned();
        // FilterList also selects members when EXTRACT_EXTRACTFILES is absent.
        let filter = if operation & EXTRACT_EXTRACTFILES == 0 && !filter.is_null() {
            Some(read_list(filter, false)?)
        } else {
            None
        };
        let mut target = Self::new(&directory, operation, filter.is_some())?;
        if target.root.is_some() && operation & EXTRACT_FILLFILELIST == 0 {
            target.files = read_list(std::ptr::addr_of!((*session).FileList).read_unaligned(), true)?;
        }
        target.filter = filter;
        target.advpack = advpack;
        Ok(target)
    }

    fn new(raw: &[u8], operation: i32, filtered: bool) -> Result<Self, u32> {
        let end = raw.iter().position(|&x| x == 0).ok_or(ERROR_INVALID_NAME)?;
        let display = std::str::from_utf8(&raw[..end])
            .map_err(|_| ERROR_NO_UNICODE_TRANSLATION)?
            .to_owned();
        let root = if operation & EXTRACT_EXTRACTFILES != 0 || filtered {
            if display.is_empty() {
                return Err(ERROR_PATH_NOT_FOUND);
            }
            Some(Directory::open(&display)?)
        } else {
            None
        };
        Ok(Self {
            display,
            root,
            advpack: None,
            files: HashMap::new(),
            filter: None,
            pending: Cell::new(None),
        })
    }

    pub(super) fn node(&self, name: &str) -> *mut FILELIST {
        self.files
            .get(&name.to_ascii_lowercase())
            .copied()
            .unwrap_or(std::ptr::null_mut())
    }

    fn wants(&self, name: &str) -> bool {
        if self.root.is_none()
            || self
                .filter
                .as_ref()
                .is_some_and(|f| !f.contains_key(&name.to_ascii_lowercase()))
        {
            return false;
        }
        // A node with DoExtract cleared suppresses that member on a second
        // pass. Removing a node restores the default extraction behavior.
        let node = self.node(name);
        node.is_null() || unsafe { std::ptr::addr_of!((*node).DoExtract).read_unaligned() != FALSE }
    }

    pub(super) fn prepare(&self, files: &mut Vec<ParsedFile>, folders: &[ParsedFolder]) -> Result<(), (i32, u32)> {
        for file in files.iter_mut() {
            // Advpack accepts one leading separator on a CAB entry as
            // relative to ExpandDir. Strip it here, before either listing or
            // creating a member. Any remaining prefix (including UNC) fails.
            if self.advpack.is_some() && matches!(file.name_z.first(), Some(b'/' | b'\\')) {
                file.name_z.remove(0);
            }
            let name = file.name_z.strip_suffix(&[0]).unwrap_or_default();
            if !valid_member(name) {
                return Err((FDIERROR_CORRUPT_CABINET, ERROR_INVALID_NAME));
            }
        }
        if let Some(required) = self.advpack.as_deref().filter(|names| !names.is_empty()) {
            let key = |name: &str| name.replace('/', "\\").trim_start_matches('\\').to_ascii_lowercase();
            let mut wanted: HashSet<_> = required.iter().map(|name| key(name)).collect();
            // Wine 12.0-rc2 dlls/advpack/files.c ExtractFilesA and fill_file_list
            // require the full requested list to match. Copyright 2006 James
            // Hawkins, LGPL-2.1-or-later. Validate before the first output.
            files.retain(|file| {
                if matches!(
                    file.i_folder,
                    CFFILE_CONTINUED_FROM_PREV | CFFILE_CONTINUED_PREV_AND_NEXT
                ) {
                    return false;
                }
                let name = &file.name_z[..file.name_z.len() - 1];
                std::str::from_utf8(name).is_ok_and(|name| wanted.remove(&key(name)))
            });
            if !wanted.is_empty() || files.len() != required.len() {
                return Err((FDIERROR_CORRUPT_CABINET, ERROR_FILE_NOT_FOUND));
            }
        }
        if self.root.is_none() {
            return Ok(());
        }
        for file in files {
            if matches!(
                file.i_folder,
                CFFILE_CONTINUED_FROM_PREV | CFFILE_CONTINUED_PREV_AND_NEXT
            ) {
                continue;
            }
            let name = &file.name_z[..file.name_z.len() - 1];
            if !std::str::from_utf8(name).is_ok_and(|name| self.wants(name)) {
                continue;
            }
            let folder = if file.i_folder == CFFILE_CONTINUED_TO_NEXT {
                folders.last()
            } else {
                folders.get(file.i_folder as usize)
            }
            .ok_or((FDIERROR_CORRUPT_CABINET, ERROR_INVALID_DATA))?;
            if !matches!(
                folder.type_compress & TCOMP_MASK_TYPE,
                TCOMP_TYPE_NONE | TCOMP_TYPE_MSZIP
            ) {
                return Err((FDIERROR_BAD_COMPR_TYPE, ERROR_NOT_SUPPORTED));
            }
            if file.uoff_folder_start.checked_add(file.cb_file).is_none() {
                return Err((FDIERROR_CORRUPT_CABINET, ERROR_INVALID_DATA));
            }
        }
        Ok(())
    }

    // None means list-only. A failure to create a requested file is an error,
    // never the zero FDI notification result reserved for a deliberate skip.
    pub(super) fn create(&self, name: &str, node: *mut FILELIST) -> Result<Option<HANDLE>, u32> {
        let Some(root) = &self.root else { return Ok(None) };
        if !self.wants(name) {
            return Ok(None);
        }
        let mut parent = None;
        let mut names = name.split(['/', '\\']).peekable();
        while let Some(part) = names.next() {
            let dir = parent.as_ref().unwrap_or(root);
            let (win, host, leaf) = dir.child(part)?;
            if names.peek().is_none() {
                let mut pending = PendingFile::new(dir, host, leaf)?;
                pending.node = node;
                let file = pending.file.try_clone().map_err(io_error)?;
                self.pending.set(Some(pending));
                return Ok(Some(wrap_owned_fd(file.into(), FileKind::Disk, win, 0xc000_0000)));
            }
            let file = dir.subdirectory(&leaf)?;
            parent = Some(Directory { win, host, file });
        }
        Err(ERROR_INVALID_NAME)
    }

    pub(super) fn finish(&self, inputs: &[ActiveCabStream]) -> Result<(), u32> {
        self.pending.take().ok_or(ERROR_INVALID_HANDLE)?.finish(inputs)
    }
}

impl Directory {
    fn open(directory: &str) -> Result<Self, u32> {
        let win = path::absolute(directory);
        let host = path::to_host(&win).ok_or(ERROR_PATH_NOT_FOUND)?;
        if path::is_protected_host_write(&host) {
            return Err(ERROR_ACCESS_DENIED);
        }
        // Only the configured mount itself may contain host symlinks (e.g.
        // Darwin's /var). Refuse links in the guest destination at open time.
        let (_, mount) = path::list_mounts()
            .into_iter()
            .find(|(prefix, _)| {
                win.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                    && (win.len() == prefix.len() || win.as_bytes().get(prefix.len()) == Some(&b'\\'))
            })
            .ok_or(ERROR_PATH_NOT_FOUND)?;
        let relative = host.strip_prefix(&mount).map_err(|_| ERROR_ACCESS_DENIED)?;
        let anchored = mount.canonicalize().map_err(io_error)?.join(relative);
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
            .open(anchored)
            .map_err(io_error)?;
        Ok(Self { win, host, file })
    }

    fn child(&self, part: &str) -> Result<(String, PathBuf, CString), u32> {
        let win = format!("{}\\{part}", self.win.trim_end_matches('\\'));
        let host = path::to_host(&win).ok_or(ERROR_ACCESS_DENIED)?;
        // A more specific guest mount must not redirect a member. Preserve
        // the case of existing names on case-sensitive host filesystems.
        let leaf = host.file_name().and_then(|s| s.to_str()).ok_or(ERROR_INVALID_NAME)?;
        let parent = host.parent().ok_or(ERROR_ACCESS_DENIED)?;
        if parent != self.host {
            // The VFS caches existing names case-insensitively. A cache hit
            // can spell the same directory differently from a new member.
            // Verify its identity too, in case the host is case-sensitive.
            if !parent.as_os_str().eq_ignore_ascii_case(self.host.as_os_str()) {
                return Err(ERROR_ACCESS_DENIED);
            }
            let actual = parent.symlink_metadata().map_err(io_error)?;
            let pinned = self.file.metadata().map_err(io_error)?;
            if !actual.is_dir() || (actual.dev(), actual.ino()) != (pinned.dev(), pinned.ino()) {
                return Err(ERROR_ACCESS_DENIED);
            }
        }
        if !leaf.eq_ignore_ascii_case(part) || path::is_protected_host_write(&host) {
            return Err(ERROR_ACCESS_DENIED);
        }
        let leaf = CString::new(leaf).map_err(|_| ERROR_INVALID_NAME)?;
        Ok((win, host, leaf))
    }

    fn subdirectory(&self, leaf: &CStr) -> Result<File, u32> {
        let parent = self.file.as_raw_fd();
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let open = || unsafe { libc::openat(parent, leaf.as_ptr(), flags) };
        let mut fd = open();
        if fd == -1 && io::Error::last_os_error().kind() == io::ErrorKind::NotFound {
            if unsafe { libc::mkdirat(parent, leaf.as_ptr(), 0o755) } != 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::AlreadyExists {
                    return Err(io_error(err));
                }
            }
            fd = open();
        }
        if fd == -1 {
            return Err(io_error(io::Error::last_os_error()));
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

// Do not truncate an existing output when ensuing CFDATA validation, a
// continuation, a write, or a flush fails. One member is live at a time.
// The temporary and final names always refer to the same pinned directory.
struct PendingFile {
    node: *mut FILELIST,
    parent: File,
    parent_win: String,
    host: PathBuf,
    leaf: CString,
    previous: Option<File>,
    temporary: CString,
    file: File,
}

impl PendingFile {
    fn new(dir: &Directory, host: PathBuf, leaf: CString) -> Result<Self, u32> {
        let parent = dir.file.try_clone().map_err(io_error)?;
        let flags = libc::O_RDWR | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        let mut mode = 0o644;
        let previous = match host.symlink_metadata() {
            Ok(meta) => {
                if !meta.is_file()
                    || meta.nlink() != 1
                    || meta.permissions().readonly()
                    || path::is_protected_host_remove_or_rename(&host)
                {
                    return Err(ERROR_ACCESS_DENIED);
                }
                // Probe the same access as CREATE_ALWAYS without truncating.
                let fd = unsafe { libc::openat(parent.as_raw_fd(), leaf.as_ptr(), flags) };
                if fd == -1 {
                    return Err(io_error(io::Error::last_os_error()));
                }
                let existing = unsafe { File::from_raw_fd(fd) };
                if path::is_protected_fd(fd) || !same_entry(&parent, &leaf, &existing) {
                    return Err(ERROR_ACCESS_DENIED);
                }
                mode = meta.mode() & 0o666;
                Some(existing)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(io_error(e)),
        };

        let nonce = unsafe { (u64::from(libc::arc4random()) << 32) | u64::from(libc::arc4random()) };
        let (_, _, temporary) = dir.child(&format!(".cab-{nonce:016x}.tmp"))?;
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                temporary.as_ptr(),
                flags | libc::O_CREAT | libc::O_EXCL,
                mode as libc::c_int,
            )
        };
        if fd == -1 {
            return Err(io_error(io::Error::last_os_error()));
        }
        let pending = Self {
            node: std::ptr::null_mut(),
            parent,
            parent_win: dir.win.clone(),
            host,
            leaf,
            previous,
            temporary,
            file: unsafe { File::from_raw_fd(fd) },
        };
        if path::is_protected_fd(fd) {
            return Err(ERROR_ACCESS_DENIED);
        }
        Ok(pending)
    }

    fn finish(self, inputs: &[ActiveCabStream]) -> Result<(), u32> {
        // Check that the pinned parent still names the requested guest
        // directory if a mount or path component changed during decoding.
        let current = Directory::open(&self.parent_win)?;
        let resolved = current.file.metadata().map_err(io_error)?;
        let original = self.parent.metadata().map_err(io_error)?;
        if (resolved.dev(), resolved.ino()) != (original.dev(), original.ino())
            || path::is_protected_host_remove_or_rename(&self.host)
            || path::is_protected_fd(self.file.as_raw_fd())
            || !same_entry(&self.parent, &self.temporary, &self.file)
        {
            return Err(ERROR_ACCESS_DENIED);
        }
        let flags = if let Some(old) = &self.previous {
            if path::is_protected_fd(old.as_raw_fd()) || !same_entry(&self.parent, &self.leaf, old) {
                return Err(ERROR_ACCESS_DENIED);
            }
            let old = old.metadata().map_err(io_error)?;
            for cab in inputs {
                let input = crate::kernel32::file::get_file(cab.hf as HANDLE).ok_or(ERROR_INVALID_HANDLE)?;
                let meta = input.file().metadata().map_err(io_error)?;
                if (old.dev(), old.ino()) == (meta.dev(), meta.ino()) {
                    return Err(ERROR_SHARING_VIOLATION);
                }
            }
            0
        } else {
            libc::RENAME_EXCL
        };
        let fd = self.parent.as_raw_fd();
        if unsafe { libc::renameatx_np(fd, self.temporary.as_ptr(), fd, self.leaf.as_ptr(), flags) } != 0 {
            return Err(io_error(io::Error::last_os_error()));
        }
        unsafe { cleanup::completed(&self) };
        Ok(())
    }
}

fn same_entry(parent: &File, name: &CStr, open: &File) -> bool {
    let Ok(meta) = open.metadata() else { return false };
    if !meta.is_file() || meta.nlink() != 1 {
        return false;
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    unsafe {
        libc::fstatat(parent.as_raw_fd(), name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) == 0
            && (meta.dev(), meta.ino()) == (st.st_dev as u64, st.st_ino as u64)
    }
}

impl Drop for PendingFile {
    fn drop(&mut self) {
        // On success the temporary name is already gone. On failure never
        // remove a different object substituted under that name.
        if same_entry(&self.parent, &self.temporary, &self.file) {
            unsafe { libc::unlinkat(self.parent.as_raw_fd(), self.temporary.as_ptr(), 0) };
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    mod cleanup_tests {
        include!("cleanup_tests.rs");
    }
    use super::super::{
        Extract, FdiIo, FdiNotify, FolderDecompState, EXTRACT_EXTRACTFILES, EXTRACT_FILLFILELIST,
        FDIERROR_CORRUPT_CABINET, FDIERROR_TARGET_FILE, SESSION,
    };
    use super::*;
    use crate::path::tests::{scoped_mount_for_test, snapshot_protected_native_for_test};
    use crate::types::{E_FAIL, S_OK, TRUE};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    const PREFIX: &str = r"Q:\CabinetGuard";
    const DEST: &str = r"Q:\CabinetGuard\out";
    const CAB: &[u8] = b"Q:\\CabinetGuard\\input.cab\0";

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let root = std::env::temp_dir().join(format!("cabinet-guard-{}-{nonce}", std::process::id()));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("out")).unwrap();
            Self(root)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // CAB 1.3, one uncompressed folder and one CFDATA block. Keep the
    // filenames byte-exact so malformed names exercise the real parser.
    pub(crate) fn cabinet(names: &[&[u8]]) -> Vec<u8> {
        let mut cab = vec![0; 44];
        cab[0..4].copy_from_slice(b"MSCF");
        cab[16..20].copy_from_slice(&44u32.to_le_bytes());
        cab[24..28].copy_from_slice(&[3, 1, 1, 0]);
        cab[28..30].copy_from_slice(&(names.len() as u16).to_le_bytes());
        cab[40] = 1;
        let mut data = Vec::new();
        for name in names {
            cab.extend_from_slice(&4u32.to_le_bytes());
            cab.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cab.extend_from_slice(&[0; 8]);
            cab.extend_from_slice(name);
            cab.push(0);
            data.extend_from_slice(b"test");
        }
        let block = cab.len() as u32;
        cab[36..40].copy_from_slice(&block.to_le_bytes());
        cab.extend_from_slice(&[0; 4]);
        cab.extend_from_slice(&(data.len() as u16).to_le_bytes());
        cab.extend_from_slice(&(data.len() as u16).to_le_bytes());
        cab.extend_from_slice(&data);
        let size = cab.len() as u32;
        cab[8..12].copy_from_slice(&size.to_le_bytes());
        cab
    }

    fn session(dest: &str) -> SESSION {
        let mut s: SESSION = unsafe { std::mem::zeroed() };
        s.Destination[..dest.len()].copy_from_slice(dest.as_bytes());
        s.Operation = EXTRACT_EXTRACTFILES;
        s
    }

    #[test]
    fn native_extract_checks_names_before_writing_and_preserves_list_only_mode() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let cab = root.0.join("input.cab");
        let out = root.0.join("out");
        for name in [
            "",
            ".",
            "..",
            "../outside",
            "child/..\\outside",
            "a/./b",
            "/",
            "\\",
            "/rooted",
            "\\rooted",
            "/\\server/file",
            "\\../outside",
            "/Q:relative",
            "\\\\server\\file",
            "Q:relative",
            "Q:\\absolute",
            "a:b",
            "a//b",
            "a/ ",
            "aux.txt",
            "conout$",
            "sub/Lpt1.bin",
            "COM¹",
            "file. ",
            "bad?name",
        ] {
            fs::write(&cab, cabinet(&[b"valid/first", name.as_bytes()])).unwrap();
            let mut s = session(DEST);
            assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, E_FAIL, "{name:?}");
            assert_eq!(s.Error.erfOper, FDIERROR_CORRUPT_CABINET);
            assert_eq!(s.Error.erfType, ERROR_INVALID_NAME as i32);
            assert!(!out.join("valid").exists());
            assert!(!root.0.join("outside").exists());
        }
        assert!(!valid_member(b"bad\xff"));
        assert!(!valid_member(&[b'x'; CB_MAX_FILENAME]));
        fs::write(&cab, cabinet(&[b"\\leading.txt", b"/sub/leading.txt"])).unwrap();
        assert_eq!(
            super::super::extract_files(r"Q:\CabinetGuard\input.cab", DEST, vec![]),
            S_OK
        );
        assert_eq!(fs::read(out.join("leading.txt")).unwrap(), b"test");
        assert_eq!(fs::read(out.join("sub/leading.txt")).unwrap(), b"test");
        fs::write(&cab, cabinet(&[b"one/two\\value.txt"])).unwrap();
        let mut s = session(DEST);
        s.Operation = EXTRACT_FILLFILELIST;
        unsafe {
            assert_eq!(Extract(&mut s, CAB.as_ptr()), S_OK);
            assert_eq!(s.FileCount, 1);
            assert_eq!(s.FileSize, 4);
            assert!(!s.FileList.is_null());
            let item = s.FileList.read_unaligned();
            assert_eq!(item.DoExtract, TRUE);
            crate::heap::free(item.FileName.cast());
            crate::heap::free(s.FileList.cast());
        }
        assert!(!out.join("one").exists());
        let mut s = session(DEST);
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, S_OK);
        let file = out.join("one/two/value.txt");
        assert_eq!(fs::read(&file).unwrap(), b"test");
        fs::write(&file, b"longer old contents").unwrap();
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, S_OK);
        assert_eq!(fs::read(&file).unwrap(), b"test");
    }

    #[test]
    fn native_extract_honors_file_list_and_does_not_repeat_completed_members() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let out = root.0.join("out");
        fs::write(root.0.join("input.cab"), cabinet(&[b"one", b"two"])).unwrap();
        let mut s = session(DEST);
        s.Operation = EXTRACT_FILLFILELIST;
        unsafe {
            assert_eq!(Extract(&mut s, CAB.as_ptr()), S_OK);
            assert_eq!(s.FileCount, 2);
            let two = s.FileList;
            let one = two.read_unaligned().next;
            assert_eq!(two.read_unaligned().DoExtract, TRUE);
            assert_eq!(one.read_unaligned().DoExtract, TRUE);
            std::ptr::addr_of_mut!((*two).DoExtract).write_unaligned(FALSE);
            s.Operation = EXTRACT_EXTRACTFILES;
            assert_eq!(Extract(&mut s, CAB.as_ptr()), S_OK);
            assert_eq!(s.FileSize, 8);
            assert_eq!(s.FileCount, 2);
            assert_eq!(one.read_unaligned().DoExtract, FALSE);
            assert_eq!(fs::read(out.join("one")).unwrap(), b"test");
            assert!(!out.join("two").exists());
            fs::write(out.join("one"), b"do not overwrite").unwrap();
            assert_eq!(Extract(&mut s, CAB.as_ptr()), S_OK);
            assert_eq!(fs::read(out.join("one")).unwrap(), b"do not overwrite");
            for node in [two, one] {
                crate::heap::free(node.read_unaligned().FileName.cast());
                crate::heap::free(node.cast());
            }
        }
    }

    #[test]
    fn native_extract_accepts_unaligned_filters_and_rejects_cycles() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let out = root.0.join("out");
        fs::write(root.0.join("input.cab"), cabinet(&[b"one", b"two"])).unwrap();
        let mut s = session(DEST);
        let mut storage = [0u64; 4];
        let mut name = *b"TWO\0";
        unsafe {
            let node = storage.as_mut_ptr().cast::<u8>().add(1).cast::<FILELIST>();
            node.write_unaligned(FILELIST {
                FileName: name.as_mut_ptr(),
                next: std::ptr::null_mut(),
                DoExtract: TRUE,
            });
            s.Operation = 0;
            s.FilterList = node;
            s.FileList = node;
            assert_eq!(Extract(&mut s, CAB.as_ptr()), S_OK);
            assert_eq!(s.FileSize, 8);
            assert!(!out.join("one").exists());
            assert_eq!(fs::read(out.join("two")).unwrap(), b"test");
            assert_eq!(node.read_unaligned().DoExtract, FALSE);
            std::ptr::addr_of_mut!((*node).next).write_unaligned(node);
            assert_eq!(Extract(&mut s, CAB.as_ptr()), E_FAIL);
            assert_eq!(s.Error.erfType, ERROR_INVALID_DATA as i32);
            std::ptr::addr_of_mut!((*node).next).write_unaligned(std::ptr::null_mut());
            std::ptr::addr_of_mut!((*node).FileName).write_unaligned(std::ptr::null_mut());
            assert_eq!(Extract(&mut s, CAB.as_ptr()), E_FAIL);
            assert_eq!(s.Error.erfType, ERROR_NOACCESS as i32);
        }
    }

    #[test]
    fn native_extract_uses_case_insensitive_guest_destination() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let _cached = path::to_host(r"Q:\CabinetGuard\OUT").unwrap();
        fs::write(root.0.join("input.cab"), cabinet(&[b"one"])).unwrap();
        let mut s = session(DEST);
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, S_OK);
        assert_eq!(fs::read(root.0.join("out/one")).unwrap(), b"test");
    }

    #[test]
    fn native_extract_checks_folder_index_and_compression_before_writing() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let cab = root.0.join("input.cab");
        let old = root.0.join("out/first");
        fs::write(&old, b"existing").unwrap();
        let mut data = cabinet(&[b"first", b"second"]);
        let second_folder = 44 + 16 + b"first".len() + 1 + 8;
        data[second_folder] = 1;
        fs::write(&cab, &data).unwrap();
        let mut s = session(DEST);
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, E_FAIL);
        assert_eq!(s.Error.erfOper, FDIERROR_CORRUPT_CABINET);
        assert_eq!(fs::read(&old).unwrap(), b"existing");
        data[second_folder] = 0;
        data[42] = super::super::TCOMP_TYPE_LZX as u8;
        fs::write(&cab, data).unwrap();
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, E_FAIL);
        assert_eq!(s.Error.erfOper, FDIERROR_BAD_COMPR_TYPE);
        assert_eq!(fs::read(&old).unwrap(), b"existing");
    }

    #[test]
    fn native_extract_propagates_source_and_read_only_output_errors() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let mut s = session(DEST);
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, 0x8007_0002u32 as i32);
        assert_eq!(s.Error.erfOper, super::super::FDIERROR_CABINET_NOT_FOUND);
        assert_eq!(s.Error.fError, TRUE);
        assert_eq!(crate::teb::last_error(), ERROR_FILE_NOT_FOUND);
        let old = root.0.join("out/readonly.txt");
        fs::write(&old, b"keep").unwrap();
        let mut permissions = fs::metadata(&old).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&old, permissions).unwrap();
        fs::write(root.0.join("input.cab"), cabinet(&[b"readonly.txt"])).unwrap();
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, E_FAIL);
        assert_eq!(s.Error.erfOper, FDIERROR_TARGET_FILE);
        assert_eq!(s.Error.erfType, ERROR_ACCESS_DENIED as i32);
        assert_eq!(fs::read(&old).unwrap(), b"keep");
    }

    #[test]
    fn native_extract_preserves_input_and_existing_files_on_decode_errors() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let cab = root.0.join("input.cab");
        let out = root.0.join("out");
        let old = out.join("value.txt");
        fs::write(&old, b"keep").unwrap();
        let mut data = cabinet(&[b"value.txt"]);
        let block = u32::from_le_bytes(data[36..40].try_into().unwrap()) as usize;
        data[block] = 1; // Invalid non-zero CFDATA checksum.
        fs::write(&cab, &data).unwrap();
        let mut s = session(DEST);
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, E_FAIL);
        assert_eq!(s.Error.erfOper, FDIERROR_CORRUPT_CABINET);
        assert_eq!(fs::read(&old).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1);

        let data = cabinet(&[b"input.cab"]);
        fs::write(&cab, &data).unwrap();
        let mut s = session(PREFIX);
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, E_FAIL);
        assert_eq!(s.Error.erfOper, FDIERROR_TARGET_FILE);
        assert_eq!(s.Error.erfType, ERROR_SHARING_VIOLATION as i32);
        assert_eq!(fs::read(&cab).unwrap(), data);
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 2);
    }

    #[test]
    fn native_extract_handles_split_blocks_without_retrying_an_unavailable_cabinet() {
        use super::super::{
            CFHEAD_NEXT_CABINET, CFHEAD_PREV_CABINET, FDIERROR_CABINET_NOT_FOUND, FDIERROR_WRONG_CABINET,
        };

        // The two disks each contain two bytes of a single stored CFDATA
        // block. Its uncompressed length is specified only on the last disk.
        let disk = |first: bool, sibling: &str| {
            let mut data = cabinet(&[b"joined.txt"]);
            let block = u32::from_le_bytes(data[36..40].try_into().unwrap()) as usize;
            let flags = if first {
                CFHEAD_NEXT_CABINET
            } else {
                CFHEAD_PREV_CABINET
            };
            let folder = if first {
                CFFILE_CONTINUED_TO_NEXT
            } else {
                CFFILE_CONTINUED_FROM_PREV
            };
            data[30..32].copy_from_slice(&flags.to_le_bytes());
            data[34] = u8::from(!first);
            data[52..54].copy_from_slice(&folder.to_le_bytes());
            data[block + 4] = 2;
            data[block + 6] = if first { 0 } else { 4 };
            data.truncate(block + 8);
            data.extend_from_slice(if first { b"ab" } else { b"cd" });
            let names = format!("{sibling}\0disk\0");
            data[16..20].copy_from_slice(&(44 + names.len() as u32).to_le_bytes());
            data[36..40].copy_from_slice(&((block + names.len()) as u32).to_le_bytes());
            data.splice(36..36, names.bytes());
            let len = data.len() as u32;
            data[8..12].copy_from_slice(&len.to_le_bytes());
            data
        };
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let cab = root.0.join("input.cab");
        let next = root.0.join("next.cab");
        let file = root.0.join("out/joined.txt");
        fs::write(&file, b"keep").unwrap();
        let mut s = session(DEST);
        fs::write(&cab, disk(true, "../next.cab")).unwrap();
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, E_FAIL);
        assert_eq!(s.Error.erfOper, FDIERROR_CORRUPT_CABINET);
        fs::write(&cab, disk(true, "next.cab")).unwrap();
        assert!(unsafe { Extract(&mut s, CAB.as_ptr()) } < 0);
        assert_eq!(s.Error.erfOper, FDIERROR_CABINET_NOT_FOUND);
        let mut second = disk(false, "input.cab");
        second[32] = 1; // wrong set ID
        fs::write(&next, &second).unwrap();
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, E_FAIL);
        assert_eq!(s.Error.erfOper, FDIERROR_WRONG_CABINET);
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        second[32] = 0;
        fs::write(&next, second).unwrap();
        assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, S_OK);
        assert_eq!(fs::read(&file).unwrap(), b"abcd");
    }

    #[test]
    fn native_extract_rechecks_the_destination_before_replacing_a_member() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let s = session(DEST);
        let target = Destination::new(&s.Destination, s.Operation, false).unwrap();
        let out = root.0.join("out");
        let leaf = out.join("value.txt");
        let handle = target.create("value.txt", std::ptr::null_mut()).unwrap().unwrap();
        fs::write(&leaf, b"newly created").unwrap();
        assert!(crate::handles::close(handle));
        assert!(target.finish(&[]).is_err());
        assert_eq!(fs::read(&leaf).unwrap(), b"newly created");
        let handle = target.create("value.txt", std::ptr::null_mut()).unwrap().unwrap();
        fs::rename(&leaf, out.join("first")).unwrap();
        fs::write(&leaf, b"replacement").unwrap();
        assert!(crate::handles::close(handle));
        assert!(target.finish(&[]).is_err());
        assert_eq!(fs::read(&leaf).unwrap(), b"replacement");
        assert_eq!(fs::read(out.join("first")).unwrap(), b"newly created");
        assert_eq!(fs::read_dir(&out).unwrap().count(), 2);

        let handle = target.create("sub/file.txt", std::ptr::null_mut()).unwrap().unwrap();
        let moved = root.0.join("moved");
        fs::rename(out.join("sub"), &moved).unwrap();
        symlink(&moved, out.join("sub")).unwrap();
        assert!(crate::handles::close(handle));
        assert!(target.finish(&[]).is_err());
        assert_eq!(fs::read_dir(&moved).unwrap().count(), 0);
    }

    #[test]
    fn native_extract_rejects_links_mount_redirects_and_protected_targets() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let _protection = snapshot_protected_native_for_test();
        let out = root.0.join("out");
        let sibling = root.0.join("other");
        fs::create_dir(&sibling).unwrap();
        let _nested = scoped_mount_for_test(r"Q:\CabinetGuard\out\redirect", &sibling);
        let saved = sibling.join("saved.txt");
        fs::write(&saved, b"keep").unwrap();
        symlink(&sibling, out.join("link")).unwrap();
        symlink(&saved, out.join("alias.txt")).unwrap();
        symlink(sibling.join("missing.txt"), out.join("dangling")).unwrap();
        fs::hard_link(&saved, out.join("hard.txt")).unwrap();
        fs::create_dir(out.join("collision")).unwrap();
        fs::write(out.join("regular"), b"ordinary").unwrap();
        path::protect_native_subtree(&out.join("private"));
        path::protect_native_file(&out.join("protected.txt"));
        let cab = root.0.join("input.cab");
        for (dest, name) in [
            (DEST, "link/newdir/value.txt"),
            (DEST, "redirect/newdir/value.txt"),
            (DEST, "alias.txt"),
            (DEST, "dangling"),
            (DEST, "hard.txt"),
            (DEST, "collision"),
            (DEST, "regular/value.txt"),
            (DEST, "private/sub/value.txt"),
            (DEST, "protected.txt"),
            (r"Q:\CabinetGuard\out\link", "newdir/value.txt"),
            (r"Q:\CabinetGuard\missing", "value.txt"),
            ("", "value.txt"),
        ] {
            fs::write(&cab, cabinet(&[name.as_bytes()])).unwrap();
            let mut s = session(dest);
            assert_eq!(unsafe { Extract(&mut s, CAB.as_ptr()) }, E_FAIL, "{dest:?} {name:?}");
            assert_eq!(s.Error.fError, TRUE);
            assert_eq!(s.Error.erfOper, FDIERROR_TARGET_FILE);
            assert_ne!(s.Error.erfType, 0);
        }
        assert_eq!(fs::read(&saved).unwrap(), b"keep");
        assert_eq!(fs::read(out.join("regular")).unwrap(), b"ordinary");
        assert!(!sibling.join("missing.txt").exists());
        assert!(!sibling.join("newdir").exists());
        assert!(!out.join("private").exists());
        assert!(!out.join("protected.txt").exists());
        let mut bad = session(DEST);
        bad.Destination.fill(b'x');
        assert_eq!(unsafe { Extract(&mut bad, CAB.as_ptr()) }, E_FAIL);
        assert_eq!(bad.Error.erfType, ERROR_INVALID_NAME as i32);
    }

    #[test]
    fn native_write_error_is_a_target_failure() {
        let root = TempRoot::new();
        let _mount = scoped_mount_for_test(PREFIX, &root.0);
        let file = root.0.join("input.cab");
        fs::write(&file, b"protected by read-only descriptor").unwrap();
        let mut s = session(DEST);
        let output = Destination::new(&s.Destination, s.Operation, false).unwrap();
        let cb = FdiIo::HostNative {
            perf: std::ptr::addr_of_mut!(s.Error) as usize,
        };
        let handle = crate::kernel32::file::create_file(r"Q:\CabinetGuard\input.cab", 0x8000_0000, 3, 0).unwrap();
        let mut stream = FolderDecompState::new();
        stream.outbuf.extend_from_slice(b"test");
        unsafe {
            let result = stream.pump_bytes(
                &cb,
                &mut Vec::new(),
                4,
                Some(handle as isize),
                "",
                &FdiNotify::ExtractSession(output),
                std::ptr::null_mut(),
            );
            assert_eq!(result, Err(FDIERROR_TARGET_FILE));
            cb.set_error(result.unwrap_err(), 0);
            assert_eq!(s.Error.erfOper, FDIERROR_TARGET_FILE);
            assert_ne!(s.Error.erfType, 0);
            assert_eq!(cb.call_close(handle as isize), 0);
        }
        assert_eq!(fs::read(file).unwrap(), b"protected by read-only descriptor");
    }
}
