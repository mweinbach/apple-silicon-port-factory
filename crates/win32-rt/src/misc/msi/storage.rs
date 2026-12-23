// SPDX-License-Identifier: LGPL-2.1-or-later
// Installer database modes and commit behavior adapted from Wine 12.0-rc2
// dlls/msi/{database.c,msiquery.c,suminfo.c} and include/msiquery.h,
// copyright 2002–2005 Mike McCormack for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Installer package I/O. Every open is relative to a mapped guest directory.
//! A failed serialization or short write leaves the existing file untouched.

use super::*;
use crate::path;
use interchange::ArchiveDir;
use std::ffi::CStr;
use std::fs::{File, Metadata};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;

const TRANSFORM: [u8; 16] = guid("000c1082-0000-0000-c000-000000000046").to_bytes();
const MSIDBOPEN_PATCHFILE: usize = 32;

pub(super) struct Location {
    dir: ArchiveDir,
    leaf: String,
    pub(super) host: PathBuf,
}

// Check the actual name in the open directory, not just its mapped path.
// A third party may have renamed or replaced an entry since openat. Never
// publish or clean up an entry known to refer to a different inode.
fn matches_entry(dir: i32, name: &CStr, expected: &Metadata, single_link: bool) -> bool {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe {
        libc::fstatat(
            dir,
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return false;
    }
    let entry = unsafe { stat.assume_init() };
    entry.st_mode & libc::S_IFMT == libc::S_IFREG
        && entry.st_dev == expected.dev() as libc::dev_t
        && entry.st_ino == expected.ino() as libc::ino_t
        && (!single_link || entry.st_nlink == 1)
}

impl Location {
    pub(super) fn open(filename: &str, write: bool) -> Option<Self> {
        if filename.is_empty() || filename.ends_with(['\\', '/']) {
            return None;
        }
        let absolute = path::absolute(filename);
        let (folder, leaf) = absolute.rsplit_once('\\')?;
        let dir = ArchiveDir::open(&format!("{folder}\\")).ok()?;
        let (_, host, _) = dir.child(leaf, write).ok()?;
        Some(Self {
            dir,
            leaf: leaf.to_owned(),
            host,
        })
    }

    pub(super) fn read_file(&self) -> Option<File> {
        self.dir.file(&self.leaf, false).ok()
    }

    pub(super) fn bytes(&self) -> Result<Vec<u8>, u32> {
        let file = self.read_file().ok_or(ERROR_OPEN_FAILED)?;
        let length = file.metadata().map_err(|_| ERROR_OPEN_FAILED)?.len();
        // Parsing is currently in memory. Bound the input separately from
        // decoded row and stream expansion for files with sparse extents.
        if length > 512 * 1024 * 1024 {
            return Err(ERROR_OUTOFMEMORY);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length as usize)
            .map_err(|_| ERROR_OUTOFMEMORY)?;
        file.take(length + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ERROR_OPEN_FAILED)?;
        if length != bytes.len() as u64 {
            return Err(ERROR_OPEN_FAILED);
        }
        Ok(bytes)
    }

    fn same_directory(&self) -> bool {
        let Some(parent) = self.host.parent() else {
            return false;
        };
        match (self.dir.dir.metadata(), parent.metadata()) {
            (Ok(open), Ok(current)) => open.dev() == current.dev() && open.ino() == current.ino(),
            _ => false,
        }
    }

    pub(super) fn replace(&self, bytes: &[u8]) -> Option<()> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let (_, target, leaf) = self.dir.child(&self.leaf, true).ok()?;
        if target != self.host
            || !self.same_directory()
            || path::is_protected_host_remove_or_rename(&target)
        {
            return None;
        }
        let previous = match target.symlink_metadata() {
            Ok(m) if m.is_file() && !m.permissions().readonly() && m.nlink() == 1 => {
                // Verify the existing file can be opened for writing, without
                // actually truncating it or following a redirected link.
                let file = self.dir.file(&self.leaf, true).ok()?;
                let info = file.metadata().ok()?;
                if info.dev() != m.dev() || info.ino() != m.ino() {
                    return None;
                }
                Some(m)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            _ => return None,
        };
        let dir = self.dir.dir.as_raw_fd();
        for _ in 0..16 {
            let name = format!(
                ".msi-{:x}-{:x}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            if self.leaf.eq_ignore_ascii_case(&name) {
                continue;
            }
            let (_, _, stage) = self.dir.child(&name, true).ok()?;
            let mode = previous.as_ref().map_or(0o600, |m| m.mode() & 0o666);
            let fd = unsafe {
                libc::openat(
                    dir,
                    stage.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CLOEXEC
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW,
                    mode as libc::c_int,
                )
            };
            if fd < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::AlreadyExists {
                    continue;
                }
                return None;
            }
            let mut output = unsafe { File::from_raw_fd(fd) };
            let staged = output.metadata().ok()?;
            let written = !path::is_protected_fd(fd)
                && output.write_all(bytes).is_ok()
                && output.sync_all().is_ok();
            let mut success = false;
            if written
                && !path::is_protected_host_remove_or_rename(&target)
                && self.same_directory()
                && matches_entry(dir, &stage, &staged, true)
            {
                if let Some(old) = previous {
                    if matches_entry(dir, &leaf, &old, true)
                        && unsafe { libc::renameat(dir, stage.as_ptr(), dir, leaf.as_ptr()) } == 0
                    {
                        return Some(());
                    }
                } else {
                    // linkat fails if an entry appeared while the data was
                    // being written. Never replace that newly arrived file.
                    success =
                        unsafe { libc::linkat(dir, stage.as_ptr(), dir, leaf.as_ptr(), 0) } == 0;
                }
            }
            if matches_entry(dir, &stage, &staged, false) {
                unsafe {
                    libc::unlinkat(dir, stage.as_ptr(), 0);
                }
            }
            return (success && matches_entry(dir, &leaf, &staged, true)).then_some(());
        }
        None
    }
}

pub(super) fn commit(db: &MsiDatabase) -> Result<(), u32> {
    // MsiDatabaseCommit on a read-only handle is explicitly a no-op.
    let Some(host) = db.path.as_ref().filter(|_| !db.read_only) else {
        return Ok(());
    };
    let guest = path::to_win(host).ok_or(ERROR_FUNCTION_FAILED)?;
    let output = Location::open(&guest, true).ok_or(ERROR_FUNCTION_FAILED)?;
    if &output.host != host {
        return Err(ERROR_FUNCTION_FAILED);
    }
    let bytes = if db.image.is_some() {
        compound::write::package(db).ok_or(ERROR_FUNCTION_FAILED)?
    } else if db.output_copy {
        let mut copy = db.clone();
        copy.summary.clear();
        copy.serialize()
    } else {
        db.serialize()
    };
    output.replace(&bytes).ok_or(ERROR_FUNCTION_FAILED)
}

pub(super) fn open(
    filename: &str,
    mode: usize,
    destination: Option<String>,
    summary_only: bool,
) -> Result<MsiDatabase, u32> {
    if destination.is_none() && mode == MSIDBOPEN_PATCHFILE {
        let source = Location::open(filename, false).ok_or(ERROR_OPEN_FAILED)?;
        let bytes = source.bytes()?;
        let mut patch = compound::patch_database(&bytes).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        patch.image = Some(compound::write::Image::read_only(bytes));
        patch.path = Some(source.host);
        return Ok(patch);
    }
    if destination.is_none() && mode > MSIDBOPEN_CREATEDIRECT {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let create = matches!(mode, MSIDBOPEN_CREATE | MSIDBOPEN_CREATEDIRECT);
    if filename.is_empty() {
        return if create {
            Ok(MsiDatabase::new(None, false))
        } else {
            Err(ERROR_INVALID_PARAMETER)
        };
    }
    let read_only = mode == MSIDBOPEN_READONLY && destination.is_none();
    let source =
        Location::open(filename, !read_only && destination.is_none()).ok_or(ERROR_OPEN_FAILED)?;
    if create {
        let db = MsiDatabase::new(Some(source.host.clone()), false);
        let bytes = compound::write::package(&db).ok_or(ERROR_FUNCTION_FAILED)?;
        source.replace(&bytes).ok_or(ERROR_OPEN_FAILED)?;
        return Ok(db);
    }
    let bytes = source.bytes()?;
    let output_copy = destination.is_some();
    let save_path = match destination {
        Some(name) => {
            let target = Location::open(&name, true).ok_or(ERROR_OPEN_FAILED)?;
            if target.host == source.host {
                return Err(ERROR_OPEN_FAILED);
            }
            Some(target.host)
        }
        None => Some(source.host),
    };
    let mut db = if bytes.starts_with(PORT_MSI_MAGIC) {
        MsiDatabase::deserialize(&bytes, save_path, read_only)
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?
    } else if bytes.starts_with(&OLE_CF_MAGIC) {
        if summary_only && read_only {
            let storage = compound::Storage::open(&bytes).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
            if matches!(storage.clsid(), TRANSFORM | compound::PATCH) {
                let mut db = MsiDatabase::new(save_path, true);
                db.summary = storage
                    .stream("\u{5}SummaryInformation", false)
                    .and_then(|s| compound::summary(&s))
                    .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
                return Ok(db);
            }
        }
        let mut db = compound::database(&bytes, save_path).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        if read_only {
            db.image = Some(compound::write::Image::read_only(bytes));
        } else {
            db.image = Some(compound::write::Image::opened(bytes, &db).ok_or(ERROR_OPEN_FAILED)?);
            db.read_only = false;
        }
        db
    } else {
        return Err(ERROR_INSTALL_PACKAGE_OPEN_FAILED);
    };
    db.output_copy = output_copy;
    Ok(db)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::ptr::{null, null_mut};

    struct Folder {
        root: PathBuf,
        _mount: path::tests::ScopedMountGuard,
    }
    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("pf-msi-{name}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let mount = path::tests::scoped_mount_for_test("M:", &dir);
            Self {
                root: dir,
                _mount: mount,
            }
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.root).unwrap();
        }
    }

    #[test]
    fn publication_recognizes_replaced_entries_links_and_substituted_directories() {
        use std::os::unix::fs::symlink;
        let folder = Folder::new("publish");
        let base = folder.root.join("base");
        std::fs::create_dir(&base).unwrap();
        let location = Location::open(r"M:\base\file.msi", true).unwrap();
        let dir = location.dir.dir.as_raw_fd();
        let (_, file, leaf) = location.dir.child("file.msi", true).unwrap();
        location.replace(b"one").unwrap();
        let original = File::open(&file).unwrap();
        let info = original.metadata().unwrap();
        assert!(matches_entry(dir, &leaf, &info, true));
        let saved = base.join("saved");
        std::fs::hard_link(&file, &saved).unwrap();
        assert!(!matches_entry(dir, &leaf, &info, true));
        assert!(matches_entry(dir, &leaf, &info, false));
        assert!(location.replace(b"two").is_none());
        std::fs::remove_file(&file).unwrap();
        symlink(&saved, &file).unwrap();
        assert!(!matches_entry(dir, &leaf, &info, false));
        assert!(location.replace(b"two").is_none());
        std::fs::remove_file(&file).unwrap();
        location.replace(b"two").unwrap();
        assert!(!matches_entry(dir, &leaf, &info, false));
        assert_eq!(std::fs::read(&saved).unwrap(), b"one");
        let moved = folder.root.join("moved");
        std::fs::rename(&base, &moved).unwrap();
        std::fs::create_dir(&base).unwrap();
        assert!(location.replace(b"three").is_none());
        assert!(!file.exists());
        assert_eq!(std::fs::read(moved.join("file.msi")).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(moved).unwrap().count(), 2);
    }

    #[test]
    fn file_hash_reads_from_zero_in_bounded_windows_and_keeps_output_on_error() {
        let dir = Folder::new("hash");
        let file = dir.root.join("payload");
        std::fs::write(&file, vec![b'a'; 1_000_000]).unwrap();
        let mut handle = File::open(&file).unwrap();
        let mut first = [0];
        handle.read_exact(&mut first).unwrap();
        // RFC 1321 MD5 of one million 'a' characters, in MSI DWORD order.
        let expected = [0xaed60777, 0x707c024e, 0x35a9a2ee, 0x216f29c2];
        assert_eq!(installer_file_hash(handle).unwrap(), expected);
        unsafe {
            let mut output = [0xcdu8; 22];
            let info = output.as_mut_ptr().add(1).cast::<MSIFILEHASHINFO>();
            info.cast::<u32>().write_unaligned(20);
            assert_eq!(MsiGetFileHashA(c"M:\\payload".as_ptr().cast(), 0, info), 0);
            assert_eq!(info.read_unaligned().dwData, expected);
            assert_eq!((output[0], output[21]), (0xcd, 0xcd));
            let old = output;
            assert_eq!(
                MsiGetFileHashA(c"M:\\missing".as_ptr().cast(), 0, info),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                MsiGetFileHashA(c"M:\\payload".as_ptr().cast(), 1, info),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(output, old);
            std::fs::write(&file, b"").unwrap();
            assert_eq!(
                MsiGetFileHashW(to_wide_z(r"M:\payload").as_ptr(), 0, info),
                0
            );
            assert_eq!(info.read_unaligned().dwData, [0; 4]);
        }
    }

    #[test]
    fn stream_snapshots_rewind_and_preserve_position_on_failure() {
        let dir = Folder::new("record");
        let physical = dir.root.join("stream");
        std::fs::write(&physical, b"abcdefgh").unwrap();
        unsafe {
            let rec = MsiCreateRecord(1);
            let mut n = 11;
            let mut out = [0x55u8; 8];
            assert_eq!(
                MsiRecordReadStream(rec, 2, null_mut(), &mut n),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(n, 11);
            assert_eq!(
                MsiRecordReadStream(rec, 1, null_mut(), &mut n),
                ERROR_INVALID_DATA
            );
            assert_eq!(n, 0);
            assert_eq!(MsiRecordSetInteger(rec, 1, 23), 0);
            assert_eq!(
                MsiRecordReadStream(rec, 1, null_mut(), &mut n),
                ERROR_INVALID_DATATYPE
            );
            assert_eq!(MsiRecordSetStreamW(rec, 1, null()), ERROR_INVALID_FIELD);
            assert_eq!(
                MsiRecordSetStreamA(rec, 0, c"M:\\stream".as_ptr().cast()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiRecordSetStreamA(rec, 1, c"M:\\stream".as_ptr().cast()),
                0
            );
            std::fs::remove_file(&physical).unwrap();
            n = 3;
            assert_eq!(MsiRecordReadStream(rec, 1, out.as_mut_ptr(), &mut n), 0);
            assert_eq!(&out[..3], b"abc");
            assert_eq!(out[3], 0x55);
            assert_eq!(
                MsiRecordSetStreamW(rec, 1, to_wide_z(r"M:\stream").as_ptr()),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(MsiRecordReadStream(rec, 1, null_mut(), &mut n), 0);
            assert_eq!(n, 5);
            assert_eq!(MsiRecordDataSize(rec, 1), 8);
            assert_eq!(MsiRecordReadStream(rec, 1, out.as_mut_ptr(), &mut n), 0);
            assert_eq!(&out[..5], b"defgh");
            assert_eq!(MsiRecordSetStreamA(rec, 1, null()), 0);
            n = 8;
            assert_eq!(MsiRecordReadStream(rec, 1, out.as_mut_ptr(), &mut n), 0);
            assert_eq!(&out, b"abcdefgh");
            assert_eq!(MsiCloseHandle(rec), 0);
            assert_eq!(
                MsiRecordReadStream(rec, 1, null_mut(), null_mut()),
                ERROR_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn error_record_is_process_wide_and_allocated_handles_belong_to_caller() {
        unsafe {
            let record = MsiCreateRecord(1);
            assert_eq!(
                MsiRecordSetStringA(record, 2, c"x".as_ptr().cast()),
                ERROR_INVALID_FIELD
            );
            for (value, expected) in [
                ("-42", -42),
                (" 42", MSI_NULL_INTEGER),
                ("42 ", MSI_NULL_INTEGER),
                ("+1", MSI_NULL_INTEGER),
                ("0x42", MSI_NULL_INTEGER),
                ("42.0", MSI_NULL_INTEGER),
                ("1000000000000000", -1530494976),
                ("4294967297", 1),
            ] {
                assert_eq!(MsiRecordSetStringW(record, 1, to_wide_z(value).as_ptr()), 0);
                assert_eq!(MsiRecordGetInteger(record, 1), expected);
            }
            set_error_record(Some(MsiRecord::new(3)));
            std::thread::spawn(|| {
                let err = MsiGetLastErrorRecord();
                assert_eq!(MsiRecordGetFieldCount(err), 3);
                assert_eq!(MsiGetLastErrorRecord(), 0);
                assert_ne!(MsiCreateRecord(4), 0);
                assert_eq!(MsiCloseAllHandles(), 2);
                assert_eq!(MsiCloseAllHandles(), 0);
                assert_eq!(MsiRecordGetFieldCount(err), u32::MAX);
                set_error_record(Some(MsiRecord::new(2)));
            })
            .join()
            .unwrap();
            assert_eq!(MsiRecordGetInteger(record, 1), 1);
            assert_eq!(MsiCloseHandle(record), 0);
            let err = MsiGetLastErrorRecord();
            assert_eq!(MsiRecordGetFieldCount(err), 2);
            assert_eq!(MsiCloseHandle(err), 0);
            set_error_record(Some(MsiRecord::new(1)));
            let db = msi_state()
                .lock()
                .unwrap()
                .alloc(MsiObject::Database(Arc::new(Mutex::new(MsiDatabase::new(
                    None, false,
                )))));
            assert_eq!(MsiDatabaseCommit(db), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(db), ERROR_SUCCESS);
            assert_eq!(MsiGetLastErrorRecord(), 0);
        }
    }

    #[test]
    fn path_summary_persist_validates_types_budget_and_transacted_rollback() {
        let dir = Folder::new("summary");
        let name = to_wide_z(r"M:\summary.msi");
        let physical = dir.root.join("summary.msi");
        let mut db = 0;
        let mut info = 0;
        unsafe {
            assert_eq!(
                MsiOpenDatabaseW(name.as_ptr(), MSIDBOPEN_CREATE as LPCWSTR, &mut db),
                0
            );
            assert_eq!(MsiCloseHandle(db), 0);
            assert_eq!(MsiGetSummaryInformationW(0, name.as_ptr(), 3, &mut info), 0);
            assert_eq!(
                MsiSummaryInfoSetPropertyW(info, 1, 3, 1252, null(), null()),
                ERROR_DATATYPE_MISMATCH
            );
            assert_eq!(
                MsiSummaryInfoSetPropertyW(info, 11, 64, 0, null(), null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiSummaryInfoSetPropertyW(info, 2, 30, 0, null(), null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiSummaryInfoSetPropertyW(info, 1, 2, 1252, null(), null()),
                0
            );
            assert_eq!(
                MsiSummaryInfoSetPropertyA(info, 2, 30, 0, null(), c"old".as_ptr().cast()),
                0
            );
            let title = to_wide_z("Étiquette");
            assert_eq!(
                MsiSummaryInfoSetPropertyW(info, 2, 30, 0, null(), title.as_ptr()),
                0
            );
            let mut odd = [0xab; 10];
            let time = odd.as_mut_ptr().add(1).cast::<FILETIME>();
            std::ptr::write_unaligned(time, FILETIME::from_u64(0x1020_3040_5060_7080));
            assert_eq!(MsiSummaryInfoSetPropertyW(info, 12, 64, 0, time, null()), 0);
            assert_eq!(
                MsiSummaryInfoSetPropertyW(info, 14, 3, 200, null(), null()),
                ERROR_FUNCTION_FAILED
            );
            assert_eq!(MsiSummaryInfoPersist(info), 0);
            assert_eq!(MsiCloseHandle(info), 0);
            let previous = std::fs::read(&physical).unwrap();
            assert_eq!(
                MsiOpenDatabaseW(name.as_ptr(), MSIDBOPEN_TRANSACT as LPCWSTR, &mut db),
                0
            );
            assert_eq!(MsiGetSummaryInformationW(db, null(), 1, &mut info), 0);
            let (mut kind, mut count) = (0, 16);
            let mut out = [0u16; 16];
            assert_eq!(
                MsiSummaryInfoGetPropertyW(
                    info,
                    2,
                    &mut kind,
                    null_mut(),
                    null_mut(),
                    out.as_mut_ptr(),
                    &mut count
                ),
                0
            );
            assert_eq!(kind, 30);
            assert_eq!(&out[..=count as usize], title);
            odd[1..9].fill(0);
            assert_eq!(
                MsiSummaryInfoGetPropertyW(
                    info,
                    12,
                    &mut kind,
                    null_mut(),
                    time,
                    null_mut(),
                    null_mut()
                ),
                0
            );
            assert_eq!(kind, 64);
            assert_eq!(
                std::ptr::read_unaligned(time).to_u64(),
                0x1020_3040_5060_7080
            );
            assert_eq!([odd[0], odd[9]], [0xab; 2]);
            assert_eq!(
                MsiSummaryInfoGetPropertyW(
                    info,
                    20,
                    &mut kind,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                ERROR_UNKNOWN_PROPERTY
            );
            assert_eq!(
                MsiSummaryInfoSetPropertyW(info, 14, 3, 300, null(), null()),
                0
            );
            assert_eq!(MsiSummaryInfoPersist(info), 0);
            assert_eq!(MsiCloseHandle(info), 0);
            assert_eq!(MsiCloseHandle(db), 0);
            assert_eq!(std::fs::read(&physical).unwrap(), previous);
            assert_eq!(MsiOpenDatabaseW(name.as_ptr(), null(), &mut db), 0);
            assert_eq!(MsiDatabaseCommit(db), 0);
            assert_eq!(MsiCloseHandle(db), 0);
            assert_eq!(std::fs::read(&physical).unwrap(), previous);
        }
    }

    #[test]
    fn preserve_cabinets_and_nested_storage_when_replacing_binary_rows() {
        let dir = Folder::new("objects");
        let physical = dir.root.join("binary.msi");
        let mut db = MsiDatabase::new(None, false);
        db.tables.insert(
            "Binary".into(),
            MsiTable {
                name: "Binary".into(),
                columns: vec![
                    compound::column("Name", 0x2d48).unwrap(),
                    compound::column("Data", 0x0900).unwrap(),
                ],
                rows: vec![vec![
                    FieldVal::Str("Original".into()),
                    FieldVal::Stream {
                        data: vec![3; 5120],
                        pos: 4,
                    },
                ]],
                persistent: true,
            },
        );
        let mut file =
            ms_cfb::CompoundFile::open_strict(Cursor::new(compound::write::package(&db).unwrap()))
                .unwrap();
        let cab = compound::encode("Payload.cab", false).unwrap();
        file.create_new_stream(&cab)
            .unwrap()
            .write_all(b"cabinet")
            .unwrap();
        file.create_storage("Nested").unwrap();
        file.create_new_stream("Nested/Extra")
            .unwrap()
            .write_all(b"retained")
            .unwrap();
        file.flush().unwrap();
        let baseline = file.into_inner().into_inner();
        std::fs::write(&physical, &baseline).unwrap();
        let mut writable = open(r"M:\binary.msi", MSIDBOPEN_TRANSACT, None, false).unwrap();
        let table = writable.tables.get_mut("Binary").unwrap();
        assert_eq!(
            table.rows[0][1],
            FieldVal::Stream {
                data: vec![3; 5120],
                pos: 0
            }
        );
        table.rows[0] = vec![
            FieldVal::Str("Next".into()),
            FieldVal::Stream {
                data: vec![2, 4, 6],
                pos: 3,
            },
        ];
        commit(&writable).unwrap();
        let saved = std::fs::read(&physical).unwrap();
        let storage = compound::Storage::open(&saved).unwrap();
        assert_eq!(storage.stream("Binary.Next", false).unwrap(), [2, 4, 6]);
        assert!(!storage.has_stream("Binary.Original", false));
        assert_eq!(storage.stream("Payload.cab", false).unwrap(), b"cabinet");
        let mut file = ms_cfb::CompoundFile::open_strict(Cursor::new(&saved)).unwrap();
        let mut inner = Vec::new();
        file.open_stream("Nested/Extra")
            .unwrap()
            .read_to_end(&mut inner)
            .unwrap();
        assert_eq!(inner, b"retained");
        writable.tables.get_mut("Binary").unwrap().rows.clear();
        commit(&writable).unwrap();
        let saved = std::fs::read(&physical).unwrap();
        let storage = compound::Storage::open(&saved).unwrap();
        assert!(!storage.has_stream("Binary.Next", false));
        assert!(!storage.has_stream("Binary.Original", false));
        assert_eq!(storage.stream("Payload.cab", false).unwrap(), b"cabinet");
        // An invalid encoded name or value must not truncate the previous commit.
        writable.codepage = 1252;
        writable.set_property("Label", Some("🍎"));
        assert_eq!(commit(&writable), Err(ERROR_FUNCTION_FAILED));
        assert_eq!(std::fs::read(&physical).unwrap(), saved);
    }

    #[test]
    fn reject_signed_rewrites_and_guest_path_aliases_and_keep_copy_summary_transient() {
        let dir = Folder::new("boundaries");
        let mut db = MsiDatabase::new(None, false);
        db.summary.insert(2, SummaryProp::Str("original".into()));
        db.set_property("Code", Some("value"));
        let baseline = compound::write::package(&db).unwrap();
        let source = dir.root.join("source.msi");
        std::fs::write(&source, &baseline).unwrap();
        std::os::unix::fs::symlink(&source, dir.root.join("redirect.msi")).unwrap();
        assert!(open(r"M:\redirect.msi", MSIDBOPEN_CREATE, None, false).is_err());
        assert!(open(r"M:\redirect.msi", MSIDBOPEN_READONLY, None, false).is_err());
        assert!(open(
            r"M:\source.msi",
            MSIDBOPEN_DIRECT,
            Some(r"M:\source.msi".into()),
            false
        )
        .is_err());
        let copy = open(
            r"M:\source.msi",
            0x10000,
            Some(r"M:\copy.msi".into()),
            false,
        )
        .unwrap();
        assert!(matches!(copy.summary.get(&2),Some(SummaryProp::Str(title)) if title=="original"));
        commit(&copy).unwrap();
        let copied = open(r"M:\copy.msi", MSIDBOPEN_READONLY, None, false).unwrap();
        assert!(copied.summary.is_empty());
        assert_eq!(copied.get_property("Code").as_deref(), Some("value"));
        assert_eq!(std::fs::read(&source).unwrap(), baseline);
        let mut file = ms_cfb::CompoundFile::open_strict(Cursor::new(baseline)).unwrap();
        file.create_new_stream("\u{5}DigitalSignature")
            .unwrap()
            .write_all(b"signature")
            .unwrap();
        file.flush().unwrap();
        let signed = file.into_inner().into_inner();
        std::fs::write(&source, &signed).unwrap();
        assert!(open(r"M:\source.msi", MSIDBOPEN_READONLY, None, false).is_ok());
        assert_eq!(
            open(r"M:\source.msi", MSIDBOPEN_TRANSACT, None, false).unwrap_err(),
            ERROR_OPEN_FAILED
        );
        assert_eq!(std::fs::read(&source).unwrap(), signed);
    }

    #[test]
    fn legacy_images_remain_readable_and_preserve_optional_metadata() {
        let mut db = MsiDatabase::new(None, false);
        db.set_property("Manufacturer", Some("Tools"));
        let bytes = db.serialize();
        assert!(bytes.starts_with(PORT_MSI_MAGIC));
        let mut old = MsiDatabase::deserialize(&bytes, None, false).unwrap();
        assert!(old.image.is_none());
        assert_eq!(old.get_property("Manufacturer").as_deref(), Some("Tools"));
        assert_eq!(old.serialize(), bytes);
        old.codepage = 1252;
        old.summary.insert(14, SummaryProp::Int(500));
        old.summary
            .insert(12, SummaryProp::FileTime(FILETIME::from_u64(123456789)));
        old.summary.insert(4, SummaryProp::Str("Writer".into()));
        let full = old.serialize();
        assert_eq!(
            MsiDatabase::deserialize(&full, None, true)
                .unwrap()
                .serialize(),
            full
        );
        for i in bytes.len() + 1..full.len() {
            assert!(MsiDatabase::deserialize(&full[..i], None, true).is_none());
        }
    }
}
