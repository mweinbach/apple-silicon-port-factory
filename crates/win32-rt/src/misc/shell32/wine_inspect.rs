//! Read-only General page for mounted files, guest printers and volumes.
//! SHObjectProperties and SHMultiFileProperties follow the SDK contracts.
//! A CFSTR_SHELLIDLIST medium is fully released before opening any dialog.
use super::dataobject::selected_paths;
use super::wine_dialog::{self as ui, read_text};
use super::wine_execution::optional;
use super::wine_paths::{checked_host, valid_mutation_path};
use super::wine_prompts::notice;
use super::{build_pidl_bytes_for_path, hresult_from_win32, MAX_PATH_CHARS};
use crate::kernel32::file;
use crate::misc::winspool_drv;
use crate::strings::{from_wide, to_wide_z};
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;

// Read only a stable, bounded, single-link guest file. Opening the
// canonical mount plus the guest suffix with O_NOFOLLOW_ANY rejects
// intervening symlinks even if a component changes after preflight.
pub(super) fn read_guest_file(file: &str, limit: usize) -> Result<Option<Vec<u8>>, DWORD> {
    use super::wine_paths::local_mount;
    use std::fs::File;
    use std::io::{ErrorKind, Read};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let host = checked_host(file, false)?;
    let metadata = match host.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(super::io_err_win32(&e) as u32),
    };
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if metadata.len() > limit as u64 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let (_, base) = local_mount(file)?;
    let canonical = base
        .canonicalize()
        .map_err(|_| err::ERROR_ACCESS_DENIED)?
        .join(
            host.strip_prefix(&base)
                .map_err(|_| err::ERROR_ACCESS_DENIED)?,
        );
    let input = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(canonical)
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;
    let held = input.metadata().map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if !held.is_file()
        || held.nlink() != 1
        || (metadata.dev(), metadata.ino()) != (held.dev(), held.ino())
        || crate::path::is_protected_fd(input.as_raw_fd())
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mut data = Vec::new();
    input
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if data.len() > limit || data.len() as u64 != held.len() {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(Some(data))
}

pub(super) struct FileInfo {
    pub(super) name: String,
    pub(super) attributes: u32,
    pub(super) times: [u8; 24],
    pub(super) size: u64,
}

impl FileInfo {
    pub(super) fn read(name: &str) -> Result<Self, DWORD> {
        if name.is_empty()
            || name.contains('%')
            || crate::path::is_unc_path(name)
            || name.encode_utf16().count() >= MAX_PATH_CHARS
        {
            return Err(err::ERROR_INVALID_NAME);
        }
        let name = crate::path::absolute(name);
        if !valid_mutation_path(&name) || name.encode_utf16().count() >= MAX_PATH_CHARS {
            return Err(err::ERROR_INVALID_NAME);
        }
        let host = checked_host(&name, false)?;
        let meta = host
            .symlink_metadata()
            .map_err(|e| super::io_err_win32(&e) as DWORD)?;
        if !meta.is_dir() && !meta.is_file() {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        // WIN32_FILE_ATTRIBUTE_DATA uses four-byte packing, even for times.
        let mut data = [0u8; 36];
        if unsafe { file::GetFileAttributesExW(to_wide_z(&name).as_ptr(), 0, data.as_mut_ptr()) }
            == FALSE
        {
            return Err(last_error());
        }
        let get = |at| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        let attributes = get(0);
        if attributes & file::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        Ok(Self {
            name,
            attributes,
            times: data[4..28].try_into().unwrap(),
            size: ((get(28) as u64) << 32) | get(32) as u64,
        })
    }

    pub(super) fn is_dir(&self) -> bool {
        self.attributes & file::FILE_ATTRIBUTE_DIRECTORY != 0
    }

    pub(super) fn idlist(&self) -> Option<Vec<u8>> {
        build_pidl_bytes_for_path(
            &self.name,
            self.is_dir(),
            self.size as u32,
            self.attributes as u16,
        )
    }

    pub(super) fn describe(&self) -> String {
        let kind = if self.is_dir() { "Folder" } else { "File" };
        let mut lines = vec![format!("{kind}    {}", self.name)];
        if !self.is_dir() {
            lines.push(format!("Size    {} bytes", self.size));
        }
        for (flag, label) in [
            (file::FILE_ATTRIBUTE_READONLY, "Read-only"),
            (file::FILE_ATTRIBUTE_HIDDEN, "Hidden"),
            (file::FILE_ATTRIBUTE_SYSTEM, "System"),
            (file::FILE_ATTRIBUTE_ARCHIVE, "Archive"),
        ] {
            if self.attributes & flag != 0 {
                lines.push(label.to_owned());
            }
        }
        lines.join("\r\n")
    }
}

unsafe fn printer(name: &str) -> Result<String, DWORD> {
    if name.is_empty() || name.contains([',', '\\']) {
        return Err(1801); // ERROR_INVALID_PRINTER_NAME
    }
    let mut printer = NULL;
    if winspool_drv::OpenPrinterW(to_wide_z(name).as_mut_ptr(), &mut printer, null_mut()) == FALSE {
        return Err(last_error());
    }
    let mut status = [0u8; 4];
    let mut needed = 0;
    let ok = winspool_drv::GetPrinterW(printer, 6, status.as_mut_ptr(), 4, &mut needed);
    let code = last_error();
    winspool_drv::ClosePrinter(printer);
    if ok == FALSE || needed != 4 {
        return Err(code);
    }
    let status = u32::from_le_bytes(status);
    Ok(format!("Printer    {name}\r\nStatus    {status:#010x}"))
}

unsafe fn volume(name: &str) -> Result<String, DWORD> {
    let mut mounts = [0u16; 4096];
    let mut needed = 0;
    if file::GetVolumePathNamesForVolumeNameW(
        to_wide_z(name).as_ptr(),
        mounts.as_mut_ptr(),
        mounts.len() as u32,
        &mut needed,
    ) == FALSE
    {
        return Err(last_error());
    }
    let first = from_wide(mounts.as_ptr());
    if first.is_empty() || !FileInfo::read(&first)?.is_dir() {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let (mut size, mut free) = (0, 0);
    if file::GetDiskFreeSpaceExW(mounts.as_ptr(), null_mut(), &mut size, &mut free) == FALSE {
        return Err(last_error());
    }
    Ok(format!(
        "Volume    {first}\r\nCapacity    {size} bytes\r\nFree space    {free} bytes"
    ))
}

unsafe fn describe(object: LPCWSTR, page: LPCWSTR, kind: u32) -> Result<String, DWORD> {
    if !matches!(kind, 1 | 2 | 4) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let name = read_text(object.cast(), true, MAX_PATH_CHARS)?;
    if optional(page.cast(), true)?
        .is_some_and(|p| !p.is_empty() && !p.eq_ignore_ascii_case("General"))
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    match kind {
        1 => printer(&name),
        2 => Ok(FileInfo::read(&name)?.describe()),
        _ => volume(&name),
    }
}

pub unsafe extern "win64" fn SHObjectProperties(
    owner: HWND,
    kind: DWORD,
    object: LPCWSTR,
    page: LPCWSTR,
) -> BOOL {
    if !ui::valid_owner(owner) {
        return FALSE;
    }
    match describe(object, page, kind) {
        Ok(text) => notice(owner, "Properties", &text, 0) as BOOL,
        Err(code) => {
            set_last_error(code);
            FALSE
        }
    }
}

fn describe_many(names: Vec<String>) -> Result<String, HRESULT> {
    if names.is_empty() {
        return Err(E_INVALIDARG);
    }
    let mut size = 0u64;
    let mut files = 0;
    let mut folders = 0;
    for path in names {
        let info = FileInfo::read(&path).map_err(hresult_from_win32)?;
        if info.is_dir() {
            folders += 1;
        } else {
            files += 1;
            size = size.checked_add(info.size).ok_or(hresult_from_win32(534))?;
        }
    }
    Ok(format!(
        "Files    {files}\r\nFolders    {folders}\r\nSelected file size    {size} bytes"
    ))
}

pub unsafe extern "win64" fn SHMultiFileProperties(object: *mut c_void, flags: DWORD) -> HRESULT {
    if flags != 0 {
        return E_INVALIDARG;
    }
    match selected_paths(object, 4096).and_then(describe_many) {
        Err(hr) => hr,
        Ok(text) => {
            if notice(NULL, "Properties", &text, 0) {
                S_OK
            } else if !ui::interactive() {
                hresult_from_win32(ui::ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)
            } else {
                E_FAIL
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn properties_are_drawn_from_real_guest_directory_file_and_spooler_data() {
        let mount = ui::testing::Mount::new();
        std::fs::write(mount.root.join("item.dat"), b"1234").unwrap();
        let file = r"Q:\TestShell\item.dat";
        let dir = r"Q:\TestShell";
        let stats = describe_many(vec![dir.into(), file.into()]).unwrap();
        assert!(stats.contains("Files    1") && stats.contains("Folders    1"));
        assert!(stats.contains("4 bytes"));
        unsafe {
            let object = to_wide_z(file);
            assert!(describe(object.as_ptr(), null(), 2).unwrap().contains(file));
            assert!(describe(object.as_ptr(), to_wide_z("General").as_ptr(), 2).is_ok());
            assert_eq!(
                describe(object.as_ptr(), to_wide_z("Other").as_ptr(), 2),
                Err(err::ERROR_NOT_SUPPORTED)
            );
            assert!(printer("Microsoft Print to PDF")
                .unwrap()
                .contains("Status"));
            assert!(printer("Unknown_shell_test_printer").is_err());
            assert_eq!(SHObjectProperties(NULL, 3, object.as_ptr(), null()), FALSE);
            assert_eq!(SHMultiFileProperties(null_mut(), 0), E_INVALIDARG);
            assert_eq!(SHMultiFileProperties(null_mut(), 1), E_INVALIDARG);
        }
    }
}
