//! Guest-volume shell services. Wine 12.0-rc2 include/{shellapi,shlobj}.h
//! and dlls/shell32/{recyclebin,shellord,shlfileop}.c define the ABI.
//! Queries use Windows $I/$R pairs (libyal dtformats, Windows Recycle.Bin
//! file formats). There is no connection to Finder, host Trash or raw disks.

use super::wine_dialog::{read_text, valid_owner};
use super::wine_paths::{local_mount, readable, valid_mutation_path, writable, IsNetDrive};
use super::{append_pidl_guid_item, hresult_from_win32, notify};
use crate::advapi32;
use crate::path;
use crate::teb::set_last_error;
use crate::types::*;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::ptr::{null, null_mut};

const SHFMT_ERROR: u32 = 0xffff_ffff;
const SHFMT_NOFORMAT: u32 = 0xffff_fffd;
const ERROR_INVALID_DRIVE: u32 = 15;
const DENIED: HRESULT = 0x8007_0005u32 as i32;
const RB_SIZE: usize = 24;
const BIN_CLASS: [u8; 16] = crate::com::guid("645ff040-5081-101b-9f08-00aa002f954e").to_bytes();

pub unsafe extern "win64" fn SHFormatDrive(
    owner: HWND,
    drive: UINT,
    _format: UINT,
    options: UINT,
) -> DWORD {
    if owner.is_null() || drive >= 26 || options & !3 != 0 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return SHFMT_ERROR;
    }
    if !valid_owner(owner) {
        return SHFMT_ERROR;
    }
    // A mapped directory has no block device or Windows format provider.
    // SHFMT_NOFORMAT is a terminal result, unlike SHFMT_CANCEL.
    set_last_error(if super::wine_paths::DriveType(drive as i32) == 1 {
        ERROR_INVALID_DRIVE
    } else {
        err::ERROR_NOT_SUPPORTED
    });
    SHFMT_NOFORMAT
}

fn drive(name: &str) -> Option<u8> {
    match name.as_bytes() {
        [letter, b':'] | [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => {
            Some(letter.to_ascii_uppercase())
        }
        _ => None,
    }
}

// Microsoft SHIsFileAvailableOffline returns E_INVALIDARG for local paths and
// E_FAIL for an uncached network path. The VFS does not implement CSC, even
// if an explicit UNC mapping happens to be backed by a local directory.
pub unsafe extern "win64" fn SHIsFileAvailableOffline(
    name: LPCWSTR,
    status: *mut DWORD,
) -> HRESULT {
    if !status.is_null() && !writable(status, 1) {
        return E_POINTER;
    }
    let Ok(name) = read_text(name.cast(), true, 32768) else {
        return E_INVALIDARG;
    };
    let name = name.replace('/', "\\");
    if name.is_empty() || name.contains(['*', '?', '<', '>', '|', '"']) {
        return E_INVALIDARG;
    }
    let remote = if path::is_unc_path(&name) {
        name.strip_prefix(r"\\").and_then(path::unc_parts).is_some()
    } else {
        drive(&name).is_some_and(|letter| {
            name.len() > 2 && valid_mutation_path(&name) && IsNetDrive((letter - b'A') as i32) != 0
        })
    };
    if remote {
        E_FAIL
    } else {
        E_INVALIDARG
    }
}

fn current_sid() -> Result<String, HRESULT> {
    let sid = advapi32::token_user_sid();
    let mut printable = null_mut();
    unsafe {
        if advapi32::ConvertSidToStringSidW(sid.as_ptr(), &mut printable) == FALSE
            || printable.is_null()
        {
            return Err(E_FAIL);
        }
        let result = crate::strings::from_wide(printable);
        crate::heap::free(printable.cast());
        Ok(result)
    }
}

#[derive(Default)]
struct Totals {
    size: u64,
    items: u64,
}

struct Entries(*mut libc::DIR);

impl Drop for Entries {
    fn drop(&mut self) {
        unsafe {
            libc::closedir(self.0);
        }
    }
}

impl Entries {
    fn new(folder: &File) -> Result<Self, HRESULT> {
        let copy = folder.try_clone().map_err(|_| E_FAIL)?.into_raw_fd();
        let entries = unsafe { libc::fdopendir(copy) };
        if entries.is_null() {
            unsafe {
                libc::close(copy);
            }
            return Err(E_FAIL);
        }
        Ok(Self(entries))
    }

    fn next_name(&mut self) -> Result<Option<&[u8]>, HRESULT> {
        unsafe {
            #[cfg(target_vendor = "apple")]
            let error = libc::__error();
            #[cfg(not(target_vendor = "apple"))]
            let error = libc::__errno_location();
            *error = 0;
            let entry = libc::readdir(self.0);
            if entry.is_null() {
                return if *error == 0 { Ok(None) } else { Err(E_FAIL) };
            }
            Ok(Some(CStr::from_ptr((*entry).d_name.as_ptr()).to_bytes()))
        }
    }
}

fn item_stat(dir: &File, name: &CStr) -> Result<libc::stat, HRESULT> {
    let mut st = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(E_FAIL);
    }
    match st.st_mode & libc::S_IFMT {
        libc::S_IFREG | libc::S_IFDIR => Ok(st),
        _ => Err(DENIED),
    }
}

// Only inspect the first fields of a regular $I record. Never open the
// deleted payload, use the original path from a record, or walk a directory.
fn item_size(dir: &File, name: &[u8]) -> Result<u64, HRESULT> {
    let original = CString::new(name).map_err(|_| E_FAIL)?;
    let payload = item_stat(dir, &original)?;
    let mut meta_name = name.to_vec();
    meta_name[1] = b'I';
    let meta_name = CString::new(meta_name).map_err(|_| E_FAIL)?;
    let st = item_stat(dir, &meta_name)?;
    if st.st_mode & libc::S_IFMT != libc::S_IFREG || st.st_nlink != 1 || st.st_size < 28 {
        return Err(DENIED);
    }
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            meta_name.as_ptr(),
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(DENIED);
    }
    let mut meta = unsafe { File::from_raw_fd(fd) };
    let live = meta.metadata().map_err(|_| E_FAIL)?;
    if !live.is_file()
        || live.dev() != st.st_dev as u64
        || live.ino() != st.st_ino as u64
        || live.nlink() != 1
        || path::is_protected_fd(fd)
    {
        return Err(DENIED);
    }
    let mut header = [0u8; 28];
    meta.read_exact(&mut header).map_err(|_| E_FAIL)?;
    let version = u64::from_le_bytes(header[0..8].try_into().unwrap());
    let size = u64::from_le_bytes(header[8..16].try_into().unwrap());
    let count = u32::from_le_bytes(header[24..28].try_into().unwrap()) as u64;
    match version {
        1 if live.len() == 544 => {}
        2 if (1..=32768).contains(&count) && live.len() == 28 + 2 * count => {}
        _ => return Err(hresult_from_win32(err::ERROR_INVALID_DATA)),
    }
    if payload.st_mode & libc::S_IFMT == libc::S_IFREG && payload.st_size as u64 != size {
        return Err(hresult_from_win32(err::ERROR_INVALID_DATA));
    }
    Ok(size)
}

fn bin_folder(letter: u8, sid: &str) -> Result<Option<File>, HRESULT> {
    let prefix = format!("{}:", letter as char);
    let target = format!(r"{}\$Recycle.Bin\{}", prefix, sid);
    let (mapped, host) = local_mount(&target).map_err(hresult_from_win32)?;
    if !mapped.eq_ignore_ascii_case(&prefix) {
        return Err(DENIED);
    }
    let root = host.canonicalize().map_err(|_| DENIED)?;
    let cwd = std::env::current_dir().map_err(|_| DENIED)?;
    if root.parent().is_none()
        || cwd.starts_with(&root)
        || root.starts_with(cwd)
        || path::is_host_private_keystore_path(&root)
    {
        return Err(DENIED);
    }
    let bin = root.join("$Recycle.Bin").join(sid);
    if path::is_host_private_keystore_path(&bin) || path::is_protected_host_open_for_write(&bin) {
        return Err(DENIED);
    }
    // O_NOFOLLOW_ANY rejects substitutions at every path component. A
    // normal open with O_NOFOLLOW only protects the last component.
    let no_links = libc::O_NOFOLLOW_ANY;
    let dir = match File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | no_links | libc::O_NONBLOCK)
        .open(bin)
    {
        Ok(dir) => dir,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(DENIED),
    };
    if path::is_protected_fd(dir.as_raw_fd()) {
        return Err(DENIED);
    }
    Ok(Some(dir))
}

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Query,
    Empty,
}
fn inspect(letter: u8, sid: &str, totals: &mut Totals, op: Operation) -> Result<(), HRESULT> {
    if unsafe { IsNetDrive((letter - b'A') as i32) } != 0 {
        return Err(hresult_from_win32(err::ERROR_NOT_SUPPORTED));
    }
    let Some(dir) = bin_folder(letter, sid)? else {
        return Ok(());
    };
    let mut entries = Entries::new(&dir)?;
    while let Some(name) = entries.next_name()? {
        if !name.starts_with(b"$R") || name.len() <= 2 {
            continue;
        }
        // A directory mapping grants no ownership of its contents. The
        // current VFS has no disposable bin mounts. Deny an erase before
        // even opening a record, including damaged or unpaired records.
        if op == Operation::Empty {
            return Err(DENIED);
        }
        let size = item_size(&dir, name)?;
        totals.items = totals.items.checked_add(1).ok_or(E_FAIL)?;
        totals.size = totals.size.checked_add(size).ok_or(E_FAIL)?;
    }
    Ok(())
}

unsafe fn totals(root: *const u8, wide: bool, op: Operation) -> Result<Totals, HRESULT> {
    let name = if root.is_null() {
        String::new()
    } else {
        read_text(root, wide, 260)
            .map_err(hresult_from_win32)?
            .replace('/', "\\")
    };
    let mut totals = Totals::default();
    let sid = current_sid()?;
    if name.is_empty() {
        // Exclude the host-wide compatibility mount, UNC shares, and nested
        // guest folder overlays. Each eligible drive has one bin per SID.
        let mut found = false;
        for (prefix, root) in path::list_mounts() {
            let Some(letter) = drive(&prefix) else {
                continue;
            };
            if prefix.len() != 2
                || root.parent().is_none()
                || IsNetDrive((letter - b'A') as i32) != 0
            {
                continue;
            }
            inspect(letter, &sid, &mut totals, op)?;
            found = true;
        }
        if !found {
            return Err(hresult_from_win32(ERROR_INVALID_DRIVE));
        }
    } else {
        let letter = drive(&name).ok_or(E_INVALIDARG)?;
        if name.len() > 2 && !valid_mutation_path(&name) {
            return Err(E_INVALIDARG);
        }
        inspect(letter, &sid, &mut totals, op)?;
    }
    Ok(totals)
}

unsafe fn query(root: *const u8, wide: bool, out: *mut u8) -> HRESULT {
    if !readable(out, RB_SIZE)
        || !writable(out, RB_SIZE)
        || out.cast::<u32>().read_unaligned() != RB_SIZE as u32
    {
        return E_INVALIDARG;
    }
    match totals(root, wide, Operation::Query) {
        Ok(info) => {
            out.add(8).cast::<u64>().write_unaligned(info.size);
            out.add(16).cast::<u64>().write_unaligned(info.items);
            S_OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn SHQueryRecycleBinA(root: LPCSTR, out: *mut u8) -> HRESULT {
    query(root, false, out)
}

pub unsafe extern "win64" fn SHQueryRecycleBinW(root: LPCWSTR, out: *mut u8) -> HRESULT {
    query(root.cast(), true, out)
}

unsafe fn empty(owner: HWND, root: *const u8, wide: bool, flags: DWORD) -> HRESULT {
    if flags & !7 != 0 {
        return E_INVALIDARG;
    }
    if !valid_owner(owner) {
        return hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    // On success every selected bin was checked and contains no payloads.
    // As on Windows an empty bin needs no confirmation or progress dialog.
    totals(root, wide, Operation::Empty).map_or_else(|error| error, |_| S_OK)
}

pub unsafe extern "win64" fn SHEmptyRecycleBinA(
    owner: HWND,
    root: LPCSTR,
    flags: DWORD,
) -> HRESULT {
    empty(owner, root, false, flags)
}

pub unsafe extern "win64" fn SHEmptyRecycleBinW(
    owner: HWND,
    root: LPCWSTR,
    flags: DWORD,
) -> HRESULT {
    empty(owner, root.cast(), true, flags)
}

pub unsafe extern "win64" fn SHUpdateRecycleBinIcon() -> HRESULT {
    let mut pidl = Vec::with_capacity(22);
    append_pidl_guid_item(&mut pidl, &BIN_CLASS);
    pidl.extend_from_slice(&[0, 0]);
    // Registered shell clients refresh the Recycle Bin by its namespace ID.
    notify::SHChangeNotify(0x2000, 0, pidl.as_ptr().cast(), null()); // SHCNE_UPDATEITEM
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::fs;

    #[test]
    fn guest_bin_counts_only_paired_items_for_current_user_and_never_erases_them() {
        let mount = super::super::wine_dialog::testing::Mount::new();
        let _drive = path::tests::scoped_mount_for_test("J:", &mount.root);
        let guest = to_wide_z(r"J:\also\accepts\subfolders");
        let mut data = [0xabu8; RB_SIZE + 2];
        let info = unsafe { data.as_mut_ptr().add(1) };
        unsafe {
            assert_eq!(SHQueryRecycleBinW(guest.as_ptr(), info), E_INVALIDARG);
            assert!(data.iter().all(|&b| b == 0xab));
            info.cast::<u32>().write_unaligned(RB_SIZE as u32);
            assert_eq!(SHQueryRecycleBinW(guest.as_ptr(), info), S_OK);
            assert!(data[9..25].iter().all(|&b| b == 0));
            assert_eq!(SHEmptyRecycleBinW(NULL, guest.as_ptr(), 7), S_OK);
            assert_eq!(SHEmptyRecycleBinW(NULL, guest.as_ptr(), 8), E_INVALIDARG);
        }
        let base = mount.root.join("$Recycle.Bin");
        let folder = base.join(current_sid().unwrap());
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir(base.join("S-1-5-18")).unwrap();
        fs::write(base.join("S-1-5-18/$RFOREIGN.txt"), b"foreign").unwrap();
        let source = folder.join("$R123456.txt");
        let record = folder.join("$I123456.txt");
        let mut data_file = Vec::new();
        data_file.extend(2u64.to_le_bytes());
        data_file.extend(7u64.to_le_bytes());
        data_file.extend(1u64.to_le_bytes());
        let name = to_wide_z(r"J:\example.txt");
        data_file.extend((name.len() as u32).to_le_bytes());
        for c in name {
            data_file.extend(c.to_le_bytes());
        }
        fs::write(&source, b"payload").unwrap();
        fs::write(&record, &data_file).unwrap();
        unsafe {
            let drive = c"J:\\".as_ptr().cast();
            assert_eq!(SHQueryRecycleBinA(drive, info), S_OK);
            assert_eq!(info.add(8).cast::<u64>().read_unaligned(), 7);
            assert_eq!(info.add(16).cast::<u64>().read_unaligned(), 1);
            assert_eq!(SHEmptyRecycleBinA(NULL, drive, 7), DENIED);
            assert_eq!(fs::read(&source).unwrap(), b"payload");
            assert_eq!(fs::read(&record).unwrap(), data_file);
            assert_eq!(data[0], 0xab);
            assert_eq!(&data[5..9], &[0xab; 4]);
            assert_eq!(data[RB_SIZE + 1], 0xab);
            let prior = data;
            fs::write(&record, &data_file[..28]).unwrap();
            assert_eq!(SHEmptyRecycleBinA(NULL, drive, 1), DENIED);
            assert_eq!(fs::read(&source).unwrap(), b"payload");
            assert_eq!(
                SHQueryRecycleBinA(drive, info),
                hresult_from_win32(err::ERROR_INVALID_DATA)
            );
            assert_eq!(data, prior);
            fs::remove_file(&record).unwrap();
            std::os::unix::fs::symlink(&source, &record).unwrap();
            assert_eq!(SHQueryRecycleBinA(drive, info), DENIED);
            assert_eq!(data, prior);
            assert_eq!(
                SHQueryRecycleBinA(c"NoDrive".as_ptr().cast(), info),
                E_INVALIDARG
            );
            assert_eq!(data, prior);
        }
    }

    #[test]
    fn rejects_network_cache_claims_and_physical_format_requests() {
        unsafe {
            let mut status = 0xabcd;
            assert_eq!(
                SHIsFileAvailableOffline(to_wide_z(r"C:\example.txt").as_ptr(), &mut status),
                E_INVALIDARG
            );
            assert_eq!(
                SHIsFileAvailableOffline(to_wide_z(r"\\server").as_ptr(), &mut status),
                E_INVALIDARG
            );
            assert_eq!(
                SHIsFileAvailableOffline(to_wide_z(r"\\server\share\test").as_ptr(), &mut status),
                E_FAIL
            );
            assert_eq!(status, 0xabcd);
            assert_eq!(SHFormatDrive(NULL, 26, 0xffff, 0), SHFMT_ERROR);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
