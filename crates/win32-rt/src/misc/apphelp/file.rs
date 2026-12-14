//! File metadata reads use ordinary mounted guest files only.
use super::*;
use crate::kernel32::file::{CreateFileW, GetFileSizeEx, ReadFile};
use crate::kernel32::threads::CloseHandle;
use crate::teb::last_error;

use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::version::{load_version_blob, query_ver_node};

pub(super) fn guest_bytes(name: &str, limit: usize) -> Result<Vec<u8>, u32> {
    with_file(name, limit, true, |_, _, bytes| Ok(bytes))
}

pub(super) fn resolve_guest_host(name: &str, must_exist: bool) -> Result<(String, std::path::PathBuf), u32> {
    if name.is_empty() || name.starts_with(['\\', '/']) || name.contains('%') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let path = crate::path::absolute(name);
    let host = crate::path::to_host(&path).ok_or(ERROR_FILE_NOT_FOUND)?;
    let mut current = crate::path::list_mounts()
        .into_iter()
        .filter(|(prefix, _)| {
            path.get(..prefix.len())
                .is_some_and(|part| part.eq_ignore_ascii_case(prefix))
                && (path.len() == prefix.len()
                    || path.as_bytes().get(prefix.len()) == Some(&b'\\'))
        })
        .max_by_key(|(prefix, _)| prefix.len())
        .map(|(_, root)| root)
        .ok_or(ERROR_FILE_NOT_FOUND)?;
    let suffix = host
        .strip_prefix(&current)
        .map_err(|_| ERROR_ACCESS_DENIED)?;
    let components: Vec<_> = suffix.components().collect();
    for (idx, component) in components.iter().enumerate() {
        current.push(component);
        let is_last = idx + 1 == components.len();
        match current.symlink_metadata() {
            Ok(meta) => {
                if meta.is_symlink() {
                    return Err(ERROR_ACCESS_DENIED);
                }
            }
            Err(_) if !must_exist && is_last => {}
            Err(_) => return Err(ERROR_FILE_NOT_FOUND),
        }
    }
    if crate::path::device_name(&path).is_some()
        || crate::path::is_host_private_keystore_path(&host)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok((path, host))
}

fn with_file<T>(
    name: &str,
    limit: usize,
    complete: bool,
    inspect: impl FnOnce(&str, u64, Vec<u8>) -> Result<T, u32>,
) -> Result<T, u32> {
    let (path, host) = resolve_guest_host(name, true)?;
    if !host.is_file() {
        return Err(ERROR_ACCESS_DENIED);
    }
    unsafe {
        let handle = CreateFileW(to_wide_z(&path).as_ptr(), 0x80000000, 1, NULL, 3, 0, NULL);
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_error());
        }
        let result = (|| {
            let mut size = 0i64;
            if GetFileSizeEx(handle, &mut size) == FALSE {
                return Err(last_error());
            }
            if size < 0 || (complete && size as usize > limit) || limit > u32::MAX as usize {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            let length = size as u64;
            let size = (size as usize).min(limit);
            let mut bytes = Vec::<u8>::new();
            bytes
                .try_reserve_exact(size as usize)
                .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
            bytes.resize(size as usize, 0);
            let mut done = 0;
            if size != 0
                && ReadFile(
                    handle,
                    bytes.as_mut_ptr().cast(),
                    size as u32,
                    &mut done,
                    std::ptr::null_mut(),
                ) == FALSE
            {
                return Err(last_error());
            }
            if done != size as u32 {
                return Err(30); // ERROR_READ_FAULT
            }
            inspect(&path, length, bytes)
        })();
        CloseHandle(handle);
        result
    }
}

// The Win64 ATTRINFO union begins on an eight-byte boundary. The guest
// receives values only for fields actually present in the source file.
#[repr(C)]
pub(super) struct Attribute {
    pub(super) id: u16,
    pub(super) reserved: u16,
    pub(super) flags: u32,
    pub(super) value: u64,
}
const _: () = assert!(std::mem::size_of::<Attribute>() == 16);

#[derive(Default)]
pub(super) struct FileAttributes {
    pub(super) items: Vec<Attribute>,
    pub(super) strings: Vec<Box<[u16]>>,
}

// ReactOS dll/appcompat/apphelp/sdbfileattr.c SdbpCalculateFileChecksum.
fn calculate_file_checksum(bytes: &[u8], total_size: u64) -> u32 {
    if bytes.len() < 4 {
        return 0;
    }
    let window = if total_size >= 0x1000 {
        let start = if total_size < 0x1200 {
            (total_size as usize).saturating_sub(0x1000)
        } else {
            0x200
        };
        let end = start.saturating_add(0x1000).min(bytes.len());
        bytes.get(start..end).unwrap_or(&[])
    } else {
        bytes
    };
    let mut checks = 0u32;
    for chunk in window.chunks_exact(4) {
        let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        checks = checks.wrapping_add(word).rotate_right(1);
    }
    checks
}

impl FileAttributes {
    fn push(&mut self, id: u16, value: impl Into<u64>) {
        self.items.push(Attribute {
            id,
            reserved: 0,
            flags: 1,
            value: value.into(),
        });
    }

    fn pe_header(&mut self, bytes: &[u8]) -> Option<()> {
        if !bytes.starts_with(b"MZ") {
            return None;
        }
        let pe = le_u32(bytes, 0x3c)? as usize;
        if pe < 64 || bytes.get(pe..pe + 4)? != b"PE\0\0" {
            return None;
        }
        let size = le_u16(bytes, pe + 20)? as usize;
        let header = bytes.get(pe + 24..pe + 24 + size)?;
        if !matches!(le_u16(header, 0)?, 0x10b | 0x20b) {
            return None;
        }
        let checksum = le_u32(header, 64)?;
        let timestamp = le_u32(bytes, pe + 8)?;
        self.push(TAG_MODULE_TYPE, 3u32); // MODTYPE_PE
        self.push(TAG_PE_CHECKSUM, checksum);
        if let (Some(maj), Some(min)) = (le_u16(header, 44), le_u16(header, 46)) {
            self.push(TAG_LINKER_VERSION, ((maj as u32) << 16) | (min as u32));
        }
        self.push(TAG_LINK_DATE, timestamp);
        self.push(TAG_UPTO_LINK_DATE, timestamp);
        Some(())
    }

    fn non_pe_module_type(&mut self, bytes: &[u8]) {
        if !bytes.starts_with(b"MZ") {
            return;
        }
        if bytes.len() >= 64 {
            if let Some(off) = le_u32(bytes, 0x3c).map(|v| v as usize) {
                if let Some(sig) = bytes.get(off..off + 2) {
                    if sig == b"NE" || sig == b"LE" {
                        self.push(TAG_MODULE_TYPE, 2u32); // MODTYPE_NE
                        return;
                    }
                }
            }
        }
        self.push(TAG_MODULE_TYPE, 1u32); // MODTYPE_DOS
    }

    fn version(&mut self, block: &[u8]) -> Option<()> {
        // VS_FIXEDFILEINFO stores each 64-bit version as two DWORDs,
        // most significant half first, including on little-endian targets.
        let (offset, size, _) = query_ver_node(block, r"\")?;
        let fixed = block.get(offset..offset + size)?;
        if size < 52 || le_u32(fixed, 0)? != 0xfeef04bd {
            return None;
        }
        for (tag, upto_tag, at) in [
            (TAG_BIN_FILE_VERSION, TAG_UPTO_BIN_FILE_VERSION, 8),
            (TAG_BIN_PRODUCT_VERSION, TAG_UPTO_BIN_PRODUCT_VERSION, 16),
        ] {
            let upper = le_u32(fixed, at)? as u64;
            let lower = le_u32(fixed, at + 4)? as u64;
            let ver = (upper << 32) | lower;
            self.push(tag, ver);
            self.push(upto_tag, ver);
        }
        for (tag, at) in [
            (TAG_VERFILEOS, 32),
            (TAG_VERFILETYPE, 36),
            (TAG_VERDATEHI, 44),
            (TAG_VERDATELO, 48),
        ] {
            self.push(tag, le_u32(fixed, at)?);
        }
        let (at, n, false) = query_ver_node(block, r"\VarFileInfo\Translation")? else {
            return None;
        };
        if n < 4 {
            return None;
        }
        let language = le_u16(block, at)?;
        let codepage = le_u16(block, at + 2)?;
        self.push(TAG_VER_LANGUAGE, language);
        for (tag, field) in [
            (TAG_COMPANY_NAME, "CompanyName"),
            (TAG_PRODUCT_NAME, "ProductName"),
            (TAG_PRODUCT_VERSION, "ProductVersion"),
            (TAG_FILE_VERSION, "FileVersion"),
            (TAG_FILE_DESCRIPTION, "FileDescription"),
            (TAG_ORIGINAL_FILENAME, "OriginalFilename"),
            (TAG_INTERNAL_NAME, "InternalName"),
            (TAG_LEGAL_COPYRIGHT, "LegalCopyright"),
        ] {
            let key = format!(r"\StringFileInfo\{language:04x}{codepage:04x}\{field}");
            let Some((offset, len, true)) = query_ver_node(block, &key) else {
                continue;
            };
            let data = block.get(offset..offset + len * 2)?;
            let mut words: Vec<u16> = data
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .take_while(|w| *w != 0)
                .collect();
            words.push(0);
            let boxed = words.into_boxed_slice();
            self.push(tag, boxed.as_ptr() as u64);
            self.strings.push(boxed);
        }
        Some(())
    }
}

fn attributes() -> &'static Mutex<HashMap<usize, FileAttributes>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, FileAttributes>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

pub(super) fn collect_file_attributes(path: &str) -> Result<FileAttributes, u32> {
    with_file(path, 65536, false, |path, size, header| {
        let mut attrs = FileAttributes::default();
        if let Ok(size32) = u32::try_from(size) {
            attrs.push(TAG_SIZE, size32);
        } else {
            // TAG_SIZE is a DWORD. Retain the failed attribute without
            // reporting a truncated size for a large guest file.
            attrs.items.push(Attribute {
                id: TAG_SIZE,
                reserved: 0,
                flags: 2,
                value: 0,
            });
        }
        if size > 0 {
            attrs.push(TAG_CHECKSUM, calculate_file_checksum(&header, size));
        }
        if attrs.pe_header(&header).is_some() {
            if let Some(block) = load_version_blob(path) {
                let _ = attrs.version(&block);
            }
        } else {
            attrs.non_pe_module_type(&header);
        }
        Ok(attrs)
    })
}

pub unsafe extern "win64" fn SdbGetFileAttributes(
    path: LPCWSTR,
    out: *mut *mut u8,
    count: *mut u32,
) -> BOOL {
    let result = (|| {
        if inaccessible(out as usize, 8, true).is_some()
            || inaccessible(count as usize, 4, true).is_some()
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let path = read_terminated_text(path as usize, true, 32768)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
        let mut record = collect_file_attributes(&path)?;
        let n = record.items.len() as u32;
        let base = record.items.as_mut_ptr().cast::<u8>();
        attributes().lock().unwrap().insert(base as usize, record);
        out.write_unaligned(base);
        count.write_unaligned(n);
        Ok(TRUE)
    })();
    result.unwrap_or_else(|e| {
        set_last_error(e);
        FALSE
    })
}

pub extern "win64" fn SdbFreeFileAttributes(data: *mut u8) -> BOOL {
    if attributes()
        .lock()
        .unwrap()
        .remove(&(data as usize))
        .is_some()
    {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_PARAMETER);
        FALSE
    }
}

// The virtual machine's AppPatch directory already supplies
// SdbGetAppPatchDir. Details databases are normal read-only PDBs.
pub unsafe extern "win64" fn SdbOpenApphelpDetailsDatabase(name: LPCWSTR) -> HANDLE {
    if name.is_null() {
        SdbOpenDatabase(to_wide_z(r"C:\Windows\AppPatch\Apphelp.sdb").as_ptr(), 0)
    } else {
        SdbOpenDatabase(name, 0)
    }
}

pub unsafe extern "win64" fn SdbOpenApphelpResourceFile(name: LPCWSTR) -> HMODULE {
    use crate::kernel32::module::LOAD_LIBRARY_AS_DATAFILE;
    let result = (|| {
        let name = if name.is_null() {
            String::from(r"C:\Windows\AppPatch\AcRes.dll")
        } else {
            read_terminated_text(name as usize, true, 32768).map_err(|_| ERROR_INVALID_PARAMETER)?
        };
        // Preflight a normal guest PE while holding a read lease. Datafile
        // mapping never invokes initialization or resolves module imports.
        with_file(&name, 65536, false, |full, _, header| {
            if FileAttributes::default().pe_header(&header).is_none() {
                return Err(193); // ERROR_BAD_EXE_FORMAT
            }
            let loader = crate::try_loader().ok_or(ERROR_MOD_NOT_FOUND)?;
            loader
                .load_library_with_search_path(full, LOAD_LIBRARY_AS_DATAFILE, None)
                .map(|handle| handle as HMODULE)
        })
    })();
    result.unwrap_or_else(|error| {
        set_last_error(error);
        std::ptr::null_mut()
    })
}
