//! Single-item SHCreateLinks. Flags and signature follow Wine 12.0-rc2
//! dlls/shell32/shlfolder.c. The persisted record is MS-SHLLINK sections
//! 2.1, 2.2 and 2.5: header, an absolute guest IDList and a terminal block.
//! Rebuild the IDList from the resolved file rather than persisting opaque
//! extension data supplied by an external IDataObject.
use super::dataobject::selected_paths;
use super::wine_dialog::{self as ui, read_text};
use super::wine_inspect::FileInfo;
use super::wine_paths::{checked_host, local_mount, writable};
use super::{
    alloc_cotask_bytes, build_pidl_bytes_for_path, hresult_from_win32, io_err_win32, notify,
    ILFree, SHGetNewLinkInfoW, MAX_PATH_CHARS,
};
use crate::com::guid;
use crate::strings::{from_wide, to_wide_z};
use crate::teb::last_error;
use crate::types::*;
use std::ffi::{c_void, CString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::ptr::null_mut;

const PREFIX: u32 = 1;
const DESKTOP: u32 = 2;
const DENIED: HRESULT = hresult_from_win32(err::ERROR_ACCESS_DENIED);

fn encode(info: &FileInfo) -> Result<Vec<u8>, HRESULT> {
    let target = info.idlist().ok_or(E_INVALIDARG)?;
    let size = u16::try_from(target.len()).map_err(|_| E_INVALIDARG)?;
    let mut link = vec![0u8; 0x4c];
    link[..4].copy_from_slice(&0x4cu32.to_le_bytes());
    link[4..20].copy_from_slice(&guid("00021401-0000-0000-c000-000000000046").to_bytes());
    link[20..24].copy_from_slice(&0x81u32.to_le_bytes()); // HasLinkTargetIDList | IsUnicode
    link[24..28].copy_from_slice(&info.attributes.to_le_bytes());
    link[28..52].copy_from_slice(&info.times);
    link[52..56].copy_from_slice(&(info.size as u32).to_le_bytes());
    link[60..64].copy_from_slice(&1u32.to_le_bytes()); // SW_SHOWNORMAL
    link.extend(size.to_le_bytes());
    link.extend(target);
    link.extend(0u32.to_le_bytes());
    Ok(link)
}

fn error(e: io::Error) -> HRESULT {
    hresult_from_win32(io_err_win32(&e) as u32)
}

fn same_file(path: &Path, file: &File) -> bool {
    let (Ok(live), Ok(held)) = (path.symlink_metadata(), file.metadata()) else {
        return false;
    };
    !live.is_symlink() && (live.dev(), live.ino()) == (held.dev(), held.ino())
}

// The selected parent must remain the same real directory on the same
// guest mount. Resolve every component relative to an open descriptor,
// never following a symlink (including a link swapped in after preflight).
fn directory(mount: &Path, parent: &Path) -> Result<File, HRESULT> {
    const FLAGS: i32 = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let mut fd = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_CLOEXEC)
        .open(mount.canonicalize().map_err(error)?)
        .map_err(error)?;
    if !same_file(mount, &fd) {
        return Err(DENIED);
    }
    for part in parent.strip_prefix(mount).map_err(|_| DENIED)?.components() {
        let Component::Normal(name) = part else {
            return Err(DENIED);
        };
        let name = CString::new(name.as_bytes()).map_err(|_| DENIED)?;
        let child = unsafe { libc::openat(fd.as_raw_fd(), name.as_ptr(), FLAGS) };
        if child < 0 {
            return Err(error(io::Error::last_os_error()));
        }
        fd = unsafe { File::from_raw_fd(child) };
    }
    if !same_file(parent, &fd) {
        return Err(DENIED);
    }
    Ok(fd)
}

pub(super) fn write_new(folder: &str, name: &str, data: &[u8]) -> Result<PathBuf, HRESULT> {
    let mount = local_mount(folder).map_err(hresult_from_win32)?;
    let host = checked_host(name, true).map_err(hresult_from_win32)?;
    let parent = host.parent().ok_or(DENIED)?;
    if name.contains('%')
        || host.file_name().is_none()
        || parent != checked_host(folder, false).map_err(hresult_from_win32)?
    {
        return Err(DENIED);
    }
    let leaf = CString::new(host.file_name().ok_or(DENIED)?.as_bytes()).map_err(|_| DENIED)?;
    let dir = directory(&mount.1, parent)?;
    if local_mount(name).map_err(hresult_from_win32)? != mount
        || crate::path::is_protected_host_open_for_write(&host)
        || !same_file(parent, &dir)
    {
        return Err(DENIED);
    }
    // CREATE_NEW only. A pre-existing path, even a dangling symlink, must
    // survive unchanged if a concurrent creator won the unique-name race.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            leaf.as_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600i32,
        )
    };
    if fd < 0 {
        return Err(error(io::Error::last_os_error()));
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    let current = |file: &File| {
        same_file(parent, &dir)
            && same_file(&host, file)
            && file.metadata().is_ok_and(|m| m.is_file() && m.nlink() == 1)
            && !crate::path::is_protected_fd(fd)
            && !crate::path::is_protected_host_open_for_write(&host)
    };
    if !current(&file) {
        return Err(DENIED);
    }
    // There is no atomic "unlink only if still this inode" operation here.
    // Never erase by name after a failed write. A partial new guest file
    // can remain on I/O failure, but no replacement can be removed.
    file.write_all(data).map_err(error)?;
    if !current(&file) || local_mount(name).map_err(hresult_from_win32)? != mount {
        return Err(DENIED);
    }
    Ok(host)
}

// Record only an IDList generated by this module. A registry record is
// never a path to erase or replace. Reuse an identical link when possible
// and choose a new name if another guest file already owns the preferred one.
pub(super) fn recent_link(
    folder: &str,
    input: &FileInfo,
    leaf: &str,
) -> Result<(String, Option<PathBuf>), HRESULT> {
    let dir = FileInfo::read(folder).map_err(hresult_from_win32)?;
    if !dir.is_dir()
        || !dir
            .name
            .rsplit('\\')
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("Recent"))
    {
        return Err(DENIED);
    }
    let data = encode(input)?;
    let (prefix, root) = local_mount(&dir.name).map_err(hresult_from_win32)?;
    let root = root.canonicalize().map_err(error)?;
    for i in 1..=100 {
        let name = if i == 1 {
            format!("{leaf}.lnk")
        } else {
            format!("{leaf} ({i}).lnk")
        };
        let full = format!(r"{}\{}", dir.name, name);
        if full.encode_utf16().count() >= MAX_PATH_CHARS
            || !super::wine_paths::local_component(&name)
        {
            return Err(E_INVALIDARG);
        }
        let host = checked_host(&full, true).map_err(hresult_from_win32)?;
        let (live_prefix, base) = local_mount(&full).map_err(hresult_from_win32)?;
        if live_prefix != prefix || base.canonicalize().map_err(error)? != root {
            return Err(DENIED);
        }
        match host.symlink_metadata() {
            Ok(meta) if meta.is_file() && meta.len() == data.len() as u64 && meta.nlink() == 1 => {
                let abs = root.join(host.strip_prefix(&base).map_err(|_| DENIED)?);
                let Ok(mut file) = File::options()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
                    .open(abs)
                else {
                    continue;
                };
                if !same_file(&host, &file) || crate::path::is_protected_fd(file.as_raw_fd()) {
                    continue;
                }
                let mut old = vec![0u8; data.len()];
                if file.read_exact(&mut old).is_ok() && old == data {
                    return Ok((name, None));
                }
            }
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let created = write_new(&dir.name, &full, &data)?;
                return Ok((name, Some(created)));
            }
            Err(e) => return Err(error(e)),
        }
    }
    Err(hresult_from_win32(err::ERROR_ALREADY_EXISTS))
}

unsafe fn create(
    folder: String,
    source: &str,
    prefix: bool,
    out: *mut *mut u8,
) -> Result<(), HRESULT> {
    let dir = FileInfo::read(&folder).map_err(hresult_from_win32)?;
    let input = FileInfo::read(source).map_err(hresult_from_win32)?;
    if !dir.is_dir() {
        return Err(hresult_from_win32(267)); // ERROR_DIRECTORY
    }
    let mut output = [0u16; MAX_PATH_CHARS];
    let mut copy = FALSE;
    if SHGetNewLinkInfoW(
        to_wide_z(&input.name).as_ptr(),
        to_wide_z(&dir.name).as_ptr(),
        output.as_mut_ptr(),
        &mut copy,
        if prefix { 2 } else { 0 },
    ) == FALSE
    {
        return Err(hresult_from_win32(last_error()));
    }
    if copy != FALSE {
        // Copying an arbitrary shortcut also copies launch arguments and
        // external targets. This writer only emits local IDList-only links.
        return Err(E_NOTIMPL);
    }
    let link = from_wide(output.as_ptr());
    let data = encode(&input)?;
    let id = if out.is_null() {
        null_mut()
    } else {
        if !writable(out, 1) {
            return Err(E_POINTER);
        }
        let bytes =
            build_pidl_bytes_for_path(&link, false, data.len() as u32, 0x20).ok_or(E_INVALIDARG)?;
        let id = alloc_cotask_bytes(&bytes);
        if id.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        id
    };
    match write_new(&dir.name, &link, &data) {
        Ok(host) => {
            if !out.is_null() {
                out.write_unaligned(id);
            }
            notify::created(&host, false);
            Ok(())
        }
        Err(hr) => {
            ILFree(id);
            Err(hr)
        }
    }
}

pub(super) unsafe extern "win64" fn SHCreateLinks(
    owner: HWND,
    dir: LPCSTR,
    object: *mut c_void,
    flags: u32,
    result: *mut *mut u8,
) -> HRESULT {
    if !ui::valid_owner(owner) {
        return hresult_from_win32(last_error());
    }
    if flags & !(PREFIX | DESKTOP) != 0 {
        return E_INVALIDARG;
    }
    if !result.is_null() && !writable(result, 1) {
        return E_POINTER;
    }
    let folder = if flags & DESKTOP != 0 {
        let Some(path) = super::wine_legacy::current_folder(0x10) else {
            return hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
        };
        path
    } else {
        match read_text(dir, false, MAX_PATH_CHARS) {
            Ok(s) if !s.is_empty() => s,
            _ => return E_INVALIDARG,
        }
    };
    // There is only one documented result pointer. Reject a multi-selection
    // before creating anything, rather than silently losing sibling results.
    let paths = match selected_paths(object, 1) {
        Ok(paths) if paths.len() == 1 => paths,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    match create(folder, &paths[0], flags & PREFIX != 0, result) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        dataobject::IID_DATA_OBJECT, decode_pidl_bytes_to_path, read_pidl_bytes, ILFindChild,
        SHCreateDataObject, SHMultiFileProperties,
    };
    use super::*;
    use crate::com::com_call_release;
    use std::fs;

    const DIR: &str = r"Q:\TestShell";
    const DEST: &[u8] = b"Q:\\TestShell\\Links\0";

    unsafe fn selection(count: u32) -> *mut c_void {
        let parent = build_pidl_bytes_for_path(DIR, true, 0, 0x10).unwrap();
        let name = build_pidl_bytes_for_path(r"Q:\TestShell\report.txt", false, 5, 0x20).unwrap();
        let child = ILFindChild(parent.as_ptr(), name.as_ptr()).cast_const();
        let mut obj = null_mut();
        assert_eq!(
            SHCreateDataObject(
                parent.as_ptr(),
                count,
                [child; 2].as_ptr(),
                null_mut(),
                IID_DATA_OBJECT.to_bytes().as_ptr(),
                &mut obj
            ),
            S_OK
        );
        obj
    }

    #[test]
    fn single_item_links_store_the_absolute_idlist_and_never_overwrite() {
        let m = ui::testing::Mount::new();
        fs::create_dir(m.root.join("Links")).unwrap();
        fs::write(m.root.join("report.txt"), b"hello").unwrap();
        let mut raw = [0xabu8; 10];
        unsafe {
            let obj = selection(1);
            let out = raw.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(
                SHCreateLinks(NULL, DEST.as_ptr(), obj, 4, out),
                E_INVALIDARG
            );
            assert_eq!(raw, [0xab; 10]);
            let mut previous = None;
            for _ in 0..2 {
                assert_eq!(SHCreateLinks(NULL, DEST.as_ptr(), obj, PREFIX, out), S_OK);
                let id = out.read_unaligned();
                let link = decode_pidl_bytes_to_path(&read_pidl_bytes(id).unwrap()).unwrap();
                ILFree(id);
                assert!(link.starts_with(r"Q:\TestShell\Links\Shortcut to report"));
                assert_ne!(previous.as_ref(), Some(&link));
                let target = checked_host(&link, false).unwrap();
                let data = fs::read(target).unwrap();
                assert_eq!(&data[..4], &[0x4c, 0, 0, 0]);
                assert_eq!(&data[52..56], &5u32.to_le_bytes());
                let n = u16::from_le_bytes(data[76..78].try_into().unwrap()) as usize;
                assert_eq!(
                    decode_pidl_bytes_to_path(&data[78..78 + n]).as_deref(),
                    Some(r"Q:\TestShell\report.txt")
                );
                assert_eq!(&data[78 + n..], &[0u8; 4]);
                assert!(write_new(r"Q:\TestShell\Links", &link, b"overwrite").is_err());
                previous = Some(link);
            }
            assert_eq!((raw[0], raw[9]), (0xab, 0xab));
            com_call_release(obj);
            let many = selection(2);
            raw.fill(0xab);
            assert_eq!(SHCreateLinks(NULL, DEST.as_ptr(), many, 0, out), E_NOTIMPL);
            assert_eq!(raw, [0xab; 10]);
            if !ui::interactive() {
                assert_eq!(
                    SHMultiFileProperties(many, 0),
                    hresult_from_win32(ui::ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)
                );
            }
            com_call_release(many);
        }
    }

    #[test]
    fn aliases_never_redirect_a_link_write() {
        let m = ui::testing::Mount::new();
        fs::create_dir(m.root.join("real")).unwrap();
        std::os::unix::fs::symlink(m.root.join("real"), m.root.join("Links")).unwrap();
        fs::write(m.root.join("report.txt"), b"hello").unwrap();
        unsafe {
            let obj = selection(1);
            assert_eq!(
                SHCreateLinks(NULL, DEST.as_ptr(), obj, 0, null_mut()),
                DENIED
            );
            com_call_release(obj);
        }
        assert_eq!(fs::read_dir(m.root.join("real")).unwrap().count(), 0);
    }
}
