//! File identifiers and hard-link names inside the mounted guest namespace.
//! OpenFileById adapted from Wine 12.0-rc2 dlls/kernelbase/file.c and
//! dlls/ntdll/unix/file.c (file_id_to_unix_file_name, find_file_id).
//! Copyright 1993 John Burton and Erik Bos, 1996, 2004 Alexandre Julliard,
//! 2003 Eric Pouech, 2008 Jeff Zaroyko. SPDX-License-Identifier: LGPL-2.1-or-later
//! Wine's FindFirstFileNameW and FindNextFileNameW are stubs. Implement
//! the fileapi.h contracts using the VFS, without exposing host paths.

use super::*;
use std::collections::BTreeSet;
use std::fs::Metadata;

struct Mount {
    prefix: String,
    root: PathBuf,
}

impl Mount {
    fn for_guest(name: &str) -> Result<Self, u32> {
        let (prefix, root) = attrs::mount(name)?;
        if prefix.as_bytes().get(1) != Some(&b':') {
            log::warn!("File ID and hard-link queries require a mounted DOS drive");
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        Ok(Self { prefix, root })
    }

    // Check that a guest spelling round-trips through the active mount
    // table. A nested mount can hide a physical entry of its parent.
    fn guest_name(&self, host: &Path) -> Option<String> {
        let mut guest = self.prefix.clone();
        for item in host.strip_prefix(&self.root).ok()?.iter() {
            let name = item.to_str()?;
            if name.contains(['\\', ':']) {
                return None;
            }
            guest.push('\\');
            guest.push_str(name);
        }
        if guest.len() == 2 {
            guest.push('\\');
        }
        let actual = path::to_host(&guest)?.canonicalize().ok()?;
        (actual == host && !path::is_protected_host_write(host)).then_some(guest)
    }
}

fn is_id(m: &Metadata, dev: u64, ino: u64) -> bool {
    m.dev() == dev && m.ino() == ino && (m.is_file() || m.is_dir())
}

fn find_by_id(hint: &FileObj, id: u64) -> Result<(String, u64), u32> {
    if !matches!(hint.kind, FileKind::Dir | FileKind::Disk) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let mount = Mount::for_guest(&hint.win_path)?;
    let root = attrs::live_path(hint.file(), &hint.win_path)?;
    let metadata = hint.file().metadata().map_err(|e| io_err(&e))?;
    let dev = metadata.dev();
    if !root
        .symlink_metadata()
        .is_ok_and(|m| is_id(&m, dev, metadata.ino()))
    {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    if id == metadata.ino() {
        return mount
            .guest_name(&root)
            .map(|n| (n, dev))
            .ok_or(err::ERROR_ACCESS_DENIED);
    }
    let parent = root.parent().filter(|p| p.starts_with(&mount.root));
    if let Some(p) = parent {
        if p.symlink_metadata().is_ok_and(|m| is_id(&m, dev, id)) {
            return mount
                .guest_name(p)
                .map(|n| (n, dev))
                .ok_or(err::ERROR_ACCESS_DENIED);
        }
    }

    // Like Wine, search the supplied directory tree breadth-first, never
    // descending through symbolic links, hidden mounts or other devices.
    // For a regular-file hint, only look at its immediate siblings.
    let recursive = metadata.is_dir();
    let start = if recursive {
        root.clone()
    } else {
        parent.ok_or(err::ERROR_FILE_NOT_FOUND)?.to_owned()
    };
    let mut dirs = VecDeque::from([start]);
    let mut visited = HashSet::new();
    while let Some(dir) = dirs.pop_front() {
        let Some(guest) = mount.guest_name(&dir) else {
            continue;
        };
        let Ok(fd) = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&dir)
        else {
            continue;
        };
        let Ok(current) = fd.metadata() else { continue };
        if current.dev() != dev
            || !visited.insert(current.ino())
            || attrs::validate_open_file(&fd, &guest, &current).is_err()
        {
            continue;
        }
        let entries =
            unsafe { collect_dir_enum_entries_fd(fd.as_raw_fd()) }.map_err(|e| io_err(&e))?;
        for entry in entries {
            if entry.reparse_tag != 0
                || matches!(entry.name.as_str(), "." | "..")
                || entry.name.contains(['\\', ':'])
            {
                continue;
            }
            let child = dir.join(&entry.name);
            if entry.ino == id {
                if child.symlink_metadata().is_ok_and(|m| is_id(&m, dev, id)) {
                    if let Some(name) = mount.guest_name(&child) {
                        return Ok((name, dev));
                    }
                }
            } else if recursive && entry.attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                dirs.push_back(child);
            }
        }
    }
    Err(err::ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn OpenFileById(
    hint: HANDLE,
    descriptor: *const u8,
    access: u32,
    share: u32,
    security: LPVOID,
    flags: u32,
) -> HANDLE {
    let request = (|| -> Result<HANDLE, u32> {
        // FILE_ID_DESCRIPTOR is a 24-byte structure on Win64. The normal
        // FileIdType is the low 64 bits of our FileIdInfo identifier.
        if descriptor.is_null()
            || descriptor.cast::<u32>().read_unaligned() != 24
            || flags & FILE_FLAG_DELETE_ON_CLOSE != 0
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let kind = descriptor.add(4).cast::<u32>().read_unaligned();
        match kind {
            0 => {}
            2 if descriptor.add(16).cast::<u64>().read_unaligned() == 0 => {}
            1 => {
                log::warn!("OpenFileById does not support GUID object identifiers");
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            2 => return Err(err::ERROR_FILE_NOT_FOUND),
            _ => return Err(err::ERROR_INVALID_PARAMETER),
        }
        let id = descriptor.add(8).cast::<u64>().read_unaligned();
        if id == 0 {
            return Err(err::ERROR_FILE_NOT_FOUND);
        }
        let hint = get_file(hint).ok_or(err::ERROR_INVALID_HANDLE)?;
        let (name, dev) = find_by_id(&hint, id)?;
        let h = create_file_inner(
            &name,
            access,
            share,
            OPEN_EXISTING,
            flags,
            sec_attr_inherit_flags(security),
        )?;
        // Recheck the pinned result. A concurrent replacement must never
        // silently open a different file under the same path.
        let matches = get_file(h).is_some_and(|f| {
            f.file().metadata().is_ok_and(|m| {
                is_id(&m, dev, id) && attrs::validate_open_file(f.file(), &name, &m).is_ok()
            })
        });
        if !matches {
            handles::close(h);
            return Err(err::ERROR_FILE_NOT_FOUND);
        }
        Ok(h)
    })();
    match request {
        Ok(h) => h,
        Err(e) => {
            set_err(e);
            INVALID_HANDLE_VALUE
        }
    }
}

type LinkIndex = HashMap<(u64, u64), BTreeSet<PathBuf>>;
static LINKS: OnceLock<Mutex<LinkIndex>> = OnceLock::new();

pub(super) struct LinkChange {
    id: (u64, u64),
    old: PathBuf,
}

impl LinkChange {
    pub(super) fn capture(host: &Path) -> Option<Self> {
        let table = LINKS.get()?;
        let m = host.symlink_metadata().ok()?;
        let id = (m.dev(), m.ino());
        if !m.is_file() || !table.lock().unwrap().contains_key(&id) {
            return None;
        }
        Some(Self {
            id,
            old: host.canonicalize().ok()?,
        })
    }

    pub(super) fn commit(self, new: Option<&Path>) {
        let new = new.and_then(|p| p.canonicalize().ok());
        let Some(table) = LINKS.get() else { return };
        let mut table = table.lock().unwrap();
        if let Some(names) = table.get_mut(&self.id) {
            names.remove(&self.old);
            if let Some(new) = new {
                names.insert(new);
            }
            if names.len() <= 1 {
                table.remove(&self.id);
            }
        }
    }
}

pub(super) fn record_links(old: &Path, new: &Path) {
    let Ok(m) = new.symlink_metadata() else {
        return;
    };
    if !m.is_file() || m.nlink() < 2 {
        return;
    }
    let (Ok(old), Ok(new)) = (old.canonicalize(), new.canonicalize()) else {
        return;
    };
    let mut links = LINKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap();
    let names = links.entry((m.dev(), m.ino())).or_default();
    names.insert(old);
    names.insert(new);
}

pub(super) fn check_link_parent(win: &str, host: &Path) -> Result<(), u32> {
    let parent = host.parent().ok_or(err::ERROR_ACCESS_DENIED)?;
    let canonical = parent
        .canonicalize()
        .map_err(|_| err::ERROR_PATH_NOT_FOUND)?;
    if !canonical.starts_with(attrs::mount(win)?.1) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(())
}

fn link_names(input: &str) -> Result<VecDeque<String>, u32> {
    let mount = Mount::for_guest(input)?;
    let host = attrs::mounted_path(&host_path(input)?, input)?;
    let m = host.symlink_metadata().map_err(|e| io_err(&e))?;
    if !m.is_file() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let id = (m.dev(), m.ino());
    let mut paths = BTreeSet::from([host.clone()]);
    if m.nlink() > 1 {
        if let Some(index) = LINKS.get() {
            if let Some(known) = index.lock().unwrap().get(&id) {
                paths.extend(known.iter().cloned());
            }
        }
        // Pick up links created outside our API in the same directory.
        if let Some(dir) = host.parent().filter(|p| p.starts_with(&mount.root)) {
            for sibling in dir.read_dir().map_err(|e| io_err(&e))?.flatten() {
                if sibling
                    .path()
                    .symlink_metadata()
                    .is_ok_and(|entry| is_id(&entry, id.0, id.1))
                {
                    paths.insert(sibling.path());
                }
            }
        }
    }
    let mut names = VecDeque::new();
    for path in paths {
        if path.symlink_metadata().is_ok_and(|v| is_id(&v, id.0, id.1)) {
            if let Some(guest) = mount.guest_name(&path) {
                names.push_back(guest[2..].to_owned());
            }
        }
    }
    // The kernel knows the full hard-link count. Do not report an
    // incomplete enumeration for host links outside the visible namespace.
    if names.len() as u64 != m.nlink() {
        log::warn!("FindFirstFileNameW cannot enumerate all hard links in this mount");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(names)
}

pub(super) struct LinkSearch(Mutex<VecDeque<String>>);

impl KObject for LinkSearch {
    fn type_name(&self) -> &'static str {
        "FindFileName"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl LinkSearch {
    unsafe fn next(&self, length: *mut u32, out: LPWSTR) -> Result<(), u32> {
        if length.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let mut names = self.0.lock().unwrap();
        let name = names.front().ok_or(err::ERROR_HANDLE_EOF)?;
        let need = name.encode_utf16().count() + 1;
        let cap = length.read_unaligned() as usize;
        if cap < need {
            length.write_unaligned(need as u32);
            return Err(err::ERROR_MORE_DATA);
        }
        if out.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        write_wide_buf(name, out, cap);
        names.pop_front();
        Ok(())
    }
}

pub unsafe extern "win64" fn FindFirstFileNameW(
    name: LPCWSTR,
    flags: u32,
    length: *mut u32,
    out: LPWSTR,
) -> HANDLE {
    let result = (|| -> Result<HANDLE, u32> {
        if flags != 0 || length.is_null() || name.is_null() || name.read_unaligned() == 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let search = LinkSearch(Mutex::new(link_names(&from_wide(name))?));
        search.next(length, out)?;
        Ok(handles::insert(Arc::new(search)))
    })();
    match result {
        Ok(h) => h,
        Err(e) => {
            set_err(e);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn FindNextFileNameW(h: HANDLE, length: *mut u32, out: LPWSTR) -> BOOL {
    let result = handles::get_as::<LinkSearch>(h)
        .ok_or(err::ERROR_INVALID_HANDLE)
        .and_then(|search| search.next(length, out));
    match result {
        Ok(()) => TRUE,
        Err(e) => {
            set_err(e);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn mapped_identity_pins_the_file_across_replacement_and_uses_guest_page_bounds() {
        let dir = std::env::temp_dir().join(format!("port-mapped-id-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let host = dir.join("data");
        let renamed = dir.join("before");
        std::fs::write(&host, [0x41u8; 4090]).unwrap();
        let original = std::fs::metadata(&host).unwrap();
        let id = (original.dev(), original.ino());
        let _mount = path::tests::scoped_mount_for_test(r"Q:\mapped-id", &dir);
        let name = to_wide_z(r"Q:\mapped-id\data");
        unsafe {
            let handle = CreateFileW(
                name.as_ptr(),
                GENERIC_READ,
                7,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let section = CreateFileMappingW(handle, null_mut(), 2, 0, 0, null());
            assert!(!section.is_null());
            handles::close(handle);
            let a = MapViewOfFile(section, FILE_MAP_READ, 0, 0, 0);
            assert!(!a.is_null());
            std::fs::rename(&host, &renamed).unwrap();
            std::fs::write(&host, [0x42u8; 4090]).unwrap();
            assert_ne!(std::fs::metadata(&host).unwrap().ino(), id.1);
            let b = MapViewOfFile3(
                section,
                handles::CURRENT_PROCESS,
                null_mut(),
                0,
                0,
                0,
                2,
                null_mut(),
                0,
            );
            assert!(!b.is_null());
            handles::close(section);
            for p in [a, b] {
                let base = p as usize;
                assert_eq!(mapped_file_identity_at(base), Some(id));
                assert_eq!(mapped_file_identity_at(base + 4095), Some(id));
                assert_eq!(
                    mapped_file_path_at(base + 4095),
                    Some(Some(r"Q:\mapped-id\data".to_owned()))
                );
                assert_eq!(p.cast::<u8>().read(), 0x41);
                assert_eq!(UnmapViewOfFile(p), TRUE);
                assert_eq!(mapped_file_identity_at(base), None);
            }
            let anonymous =
                CreateFileMappingW(INVALID_HANDLE_VALUE, null_mut(), 4, 0, 4090, null());
            assert!(!anonymous.is_null());
            let p = MapViewOfFile(anonymous, FILE_MAP_READ, 0, 0, 0);
            assert!(!p.is_null());
            assert_eq!(mapped_file_path_at(p as usize + 4095), Some(None));
            assert_eq!(mapped_file_identity_at(p as usize), None);
            assert_eq!(UnmapViewOfFile(p), TRUE);
            handles::close(anonymous);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn file_id_directory_walk_rechecks_id_and_does_not_follow_symlink_directories() {
        type Open = unsafe extern "win64" fn(HANDLE, *const u8, u32, u32, LPVOID, u32) -> HANDLE;
        let open: Open = OpenFileById;
        assert_eq!(
            crate::lookup("kernel32.dll", "OpenFileById"),
            Some(open as *const ())
        );
        let root = std::env::temp_dir().join(format!("port-by-id-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let dir = root.join("mounted");
        let nested = dir.join("inner");
        std::fs::create_dir_all(&nested).unwrap();
        let outside = root.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("other"), b"cannot find me").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\id-test", &dir);
        let win_dir = to_wide_z(r"Q:\id-test");
        std::fs::write(nested.join("target"), b"same id").unwrap();
        let name = to_wide_z(r"Q:\id-test\inner\target");
        unsafe {
            let directory = CreateFileW(
                win_dir.as_ptr(),
                GENERIC_READ,
                7,
                null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                null_mut(),
            );
            assert_ne!(directory, INVALID_HANDLE_VALUE);
            let file = CreateFileW(
                name.as_ptr(),
                GENERIC_READ,
                1,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(file, INVALID_HANDLE_VALUE);
            let mut raw = [0xadu8; 26];
            let descriptor = raw.as_mut_ptr().add(1);
            assert_eq!(GetFileInformationByHandleEx(file, 18, descriptor, 24), TRUE);
            descriptor.cast::<u32>().write_unaligned(24);
            descriptor.add(4).cast::<u32>().write_unaligned(0);
            std::fs::rename(nested.join("target"), nested.join("moved")).unwrap();
            std::fs::write(nested.join("target"), b"different").unwrap();
            assert_eq!(
                open(directory, null(), GENERIC_READ, 7, null_mut(), 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                open(directory, descriptor, GENERIC_WRITE, 7, null_mut(), 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            descriptor.add(4).cast::<u32>().write_unaligned(1);
            assert_eq!(
                open(directory, descriptor, GENERIC_READ, 7, null_mut(), 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            for kind in [0, 2] {
                descriptor.add(4).cast::<u32>().write_unaligned(kind);
                let found = open(directory, descriptor, GENERIC_READ, 7, null_mut(), 0);
                assert_ne!(found, INVALID_HANDLE_VALUE);
                let mut buffer = [0u8; 16];
                let mut bytes = 0;
                assert_eq!(
                    ReadFile(
                        found,
                        buffer.as_mut_ptr().cast(),
                        16,
                        &mut bytes,
                        null_mut()
                    ),
                    TRUE
                );
                assert_eq!(&buffer[..bytes as usize], b"same id");
                assert!(handles::close(found));
            }
            descriptor
                .add(8)
                .cast::<u64>()
                .write_unaligned(outside.join("other").metadata().unwrap().ino());
            assert_eq!(
                open(directory, descriptor, GENERIC_READ, 7, null_mut(), 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            descriptor
                .add(8)
                .cast::<u64>()
                .write_unaligned(dir.metadata().unwrap().ino());
            let self_handle = open(
                directory,
                descriptor,
                GENERIC_READ,
                7,
                null_mut(),
                FILE_FLAG_BACKUP_SEMANTICS,
            );
            assert_ne!(self_handle, INVALID_HANDLE_VALUE);
            assert!(handles::close(self_handle));
            assert_eq!((raw[0], raw[25]), (0xad, 0xad));
            assert!(handles::close(file));
            assert!(handles::close(directory));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hard_link_search_reports_relative_names_and_retries_short_buffers() {
        let first: unsafe extern "win64" fn(LPCWSTR, u32, *mut u32, LPWSTR) -> HANDLE =
            FindFirstFileNameW;
        let next: unsafe extern "win64" fn(HANDLE, *mut u32, LPWSTR) -> BOOL = FindNextFileNameW;
        assert_eq!(
            crate::lookup("kernel32.dll", "FindFirstFileNameW"),
            Some(first as *const ())
        );
        assert_eq!(
            crate::lookup("kernel32.dll", "FindNextFileNameW"),
            Some(next as *const ())
        );
        let dir = std::env::temp_dir().join(format!("port-link-names-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\id-links", &dir);
        std::fs::write(dir.join("a"), b"one").unwrap();
        let source = to_wide_z(r"Q:\id-links\a");
        let link = to_wide_z(r"Q:\id-links\sub\second");
        let renamed = to_wide_z(r"Q:\id-links\sub\éclair");
        let mut raw = [0xadu8; 264];
        unsafe {
            assert_eq!(
                CreateHardLinkW(link.as_ptr(), source.as_ptr(), null_mut()),
                TRUE
            );
            assert_eq!(MoveFileW(link.as_ptr(), renamed.as_ptr()), TRUE);
            let length = raw.as_mut_ptr().add(1).cast::<u32>();
            let buffer = raw.as_mut_ptr().add(5).cast::<u16>();
            length.write_unaligned(0);
            assert_eq!(
                first(source.as_ptr(), 0, length, null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_MORE_DATA);
            assert_eq!(
                length.read_unaligned() as usize,
                to_wide_z(r"\id-links\a").len()
            );
            let h = first(source.as_ptr(), 0, length, buffer);
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(from_wide(buffer), r"\id-links\a");
            length.write_unaligned(1);
            assert_eq!(next(h, length, buffer), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_MORE_DATA);
            assert_eq!(
                length.read_unaligned() as usize,
                to_wide_z(r"\id-links\sub\éclair").len()
            );
            assert_eq!(next(h, length, buffer), TRUE);
            assert_eq!(from_wide(buffer), r"\id-links\sub\éclair");
            assert_eq!(next(h, length, buffer), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_HANDLE_EOF);
            assert_eq!(FindClose(h), TRUE);
            assert_eq!(next(h, length, buffer), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(DeleteFileW(renamed.as_ptr()), TRUE);
            length.write_unaligned(128);
            let h = first(source.as_ptr(), 0, length, buffer);
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(next(h, length, buffer), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_HANDLE_EOF);
            assert_eq!(FindClose(h), TRUE);
            std::fs::hard_link(dir.join("a"), dir.join("sub").join("untracked")).unwrap();
            length.write_unaligned(128);
            assert_eq!(
                first(source.as_ptr(), 0, length, buffer),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(length.read_unaligned(), 128);
            assert_eq!((raw[0], raw[263]), (0xad, 0xad));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
