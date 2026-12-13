//! Checked file-layout PE32 / PE32+ ranges and positioned updates shared by
//! ImageHlp operations. The executable loader only accepts AMD64 images.
//! These APIs also operate on ordinary PE32 files, without mapping code.

use crate::kernel32::{file, memory::inaccessible, threads::CloseHandle};
use crate::misc::dbghelp::paths_local::{local_file, local_metadata};
use crate::strings::{le_u16, le_u32, le_u64};
use crate::types::*;
use crate::{path, teb};
use pe_image::consts::{
    IMAGE_DIRECTORY_ENTRY_SECURITY, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_I386,
};
use std::fs::File;
use std::ops::Range;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::Arc;

pub(super) type Result<T> = std::result::Result<T, u32>;
pub(super) const BAD_IMAGE: u32 = err::ERROR_BAD_EXE_FORMAT;
pub(super) const MAX_BYTES: usize = 256 * 1024 * 1024;
pub(super) const TOO_LARGE: u32 = 223;
const READ: u32 = 0x8000_0000;
const WRITE: u32 = 0x4000_0000;
const ALL: u32 = 0x1000_0000;
const CHUNK: usize = 16 * 1024;

pub(super) fn finish(result: Result<()>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(error) => {
            teb::set_last_error(error);
            FALSE
        }
    }
}

pub(super) fn buffer<T>(p: *const T, len: usize, write: bool) -> Result<()> {
    if p.is_null()
        || (p as usize).checked_add(len).is_none()
        || inaccessible(p as usize, len, write).is_some()
    {
        Err(err::ERROR_INVALID_PARAMETER)
    } else {
        Ok(())
    }
}

pub(super) fn callback_ok(callback: LPCVOID) -> bool {
    !callback.is_null()
        && inaccessible(callback as usize, 1, false).is_none()
        && !crate::is_unregistered_host_text(callback as usize)
}

pub(super) fn word(bytes: &[u8], offset: usize) -> Result<u16> {
    le_u16(bytes, offset).ok_or(BAD_IMAGE)
}

pub(super) fn dword(bytes: &[u8], offset: usize) -> Result<u32> {
    le_u32(bytes, offset).ok_or(BAD_IMAGE)
}

pub(super) fn set_dword(bytes: &mut [u8], offset: usize, value: u32) -> Result<()> {
    bytes
        .get_mut(offset..offset + 4)
        .ok_or(BAD_IMAGE)?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

pub(super) fn checksum(bytes: &mut [u8], nt: usize) -> Result<()> {
    let value = super::checksum::bytes_checksum(bytes).ok_or(BAD_IMAGE)?;
    set_dword(bytes, nt + 88, value)
}

pub(super) struct Section {
    pub name: [u8; 8],
    pub raw: Range<usize>,
    pub rva: u32,
    pub flags: u32,
}

/// Every range returned by this table has been bounded by the snapshot.
/// File offsets, including the certificate directory, never alias an RVA.
pub(super) struct Layout {
    pub nt: usize,
    pub pe64: bool,
    pub table: Range<usize>,
    pub sections: Vec<Section>,
    pub raw_end: usize,
    directories: usize,
    count: usize,
    pub headers: usize,
}

impl Layout {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let nt = dword(data, 60)? as usize;
        if !data.starts_with(b"MZ") || nt < 64 || data.get(nt..nt + 4) != Some(b"PE\0\0") {
            return Err(BAD_IMAGE);
        }
        let opt = nt + 24;
        let pe64 = match word(data, opt)? {
            0x10b => false,
            0x20b => true,
            _ => return Err(BAD_IMAGE),
        };
        let directories = opt + if pe64 { 112 } else { 96 };
        let count = dword(data, directories - 4)? as usize;
        let first = opt + word(data, nt + 20)? as usize;
        let n = word(data, nt + 6)? as usize;
        let end = first + 40 * n;
        let headers = dword(data, opt + 60)? as usize;
        if n > 96 || directories + count * 8 > first || !(end..=data.len()).contains(&headers) {
            return Err(BAD_IMAGE);
        }
        let mut raw_end = headers;
        let mut sections = Vec::with_capacity(n);
        let mut occupied = Vec::new();
        let mut virtual_end = headers as u32;
        for row in data[first..end].chunks_exact(40) {
            let rva = dword(row, 12)?;
            let raw_len = dword(row, 16)?;
            let len = dword(row, 8)?.max(raw_len);
            if len != 0 {
                if rva < virtual_end {
                    return Err(BAD_IMAGE);
                }
                virtual_end = rva.checked_add(len).ok_or(BAD_IMAGE)?;
            }
            let start = dword(row, 20)? as usize;
            let raw = if raw_len == 0 {
                0..0
            } else {
                start..start + raw_len as usize
            };
            if !raw.is_empty() {
                if raw.start < headers || raw.end > data.len() {
                    return Err(BAD_IMAGE);
                }
                raw_end = raw_end.max(raw.end);
                occupied.push(raw.clone());
            }
            sections.push(Section {
                name: row[..8].try_into().unwrap(),
                raw,
                rva,
                flags: dword(row, 36)?,
            });
        }
        occupied.sort_unstable_by_key(|range| range.start);
        if occupied.windows(2).any(|r| r[0].end > r[1].start) {
            return Err(BAD_IMAGE);
        }
        Ok(Self {
            nt,
            pe64,
            table: first..end,
            sections,
            raw_end,
            directories,
            count,
            headers,
        })
    }

    pub fn machine(&self, data: &[u8]) -> Result<u16> {
        let machine = word(data, self.nt + 4)?;
        if !matches!(
            (machine, self.pe64),
            (IMAGE_FILE_MACHINE_AMD64, true) | (IMAGE_FILE_MACHINE_I386, false)
        ) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        Ok(machine)
    }

    pub fn image_size(&self, data: &[u8]) -> Result<u32> {
        let size = dword(data, self.nt + 80)?;
        if size < self.headers as u32 {
            return Err(BAD_IMAGE);
        }
        for (entry, section) in data[self.table.clone()]
            .chunks_exact(40)
            .zip(&self.sections)
        {
            let length = dword(entry, 8)?.max(section.raw.len() as u32);
            if section.rva.checked_add(length).is_none_or(|end| end > size) {
                return Err(BAD_IMAGE);
            }
        }
        Ok(size)
    }

    pub fn width(&self) -> usize {
        if self.pe64 {
            8
        } else {
            4
        }
    }

    pub fn base_field(&self) -> usize {
        self.nt + 56 - self.width()
    }

    pub fn value(&self, data: &[u8], offset: usize) -> Result<u64> {
        if self.pe64 {
            le_u64(data, offset).ok_or(BAD_IMAGE)
        } else {
            dword(data, offset).map(u64::from)
        }
    }

    pub fn set_value(&self, data: &mut [u8], offset: usize, value: u64) -> Result<()> {
        if self.pe64 {
            data.get_mut(offset..offset + 8)
                .ok_or(BAD_IMAGE)?
                .copy_from_slice(&value.to_le_bytes());
            Ok(())
        } else {
            set_dword(data, offset, u32::try_from(value).map_err(|_| BAD_IMAGE)?)
        }
    }

    pub fn field(&self, index: usize) -> Result<usize> {
        if index >= self.count {
            return Err(BAD_IMAGE);
        }
        Ok(self.directories + 8 * index)
    }

    pub fn directory(&self, data: &[u8], index: usize) -> Result<(u32, u32)> {
        if index >= self.count {
            return Ok((0, 0));
        }
        let at = self.field(index)?;
        Ok((dword(data, at)?, dword(data, at + 4)?))
    }

    pub fn require_unsigned(&self, data: &[u8]) -> Result<()> {
        if self.directory(data, IMAGE_DIRECTORY_ENTRY_SECURITY)? != (0, 0) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        Ok(())
    }

    /// Only contiguous raw storage qualifies. No zero-filled section tails.
    pub fn tail(&self, rva: u32) -> Result<Range<usize>> {
        if (rva as usize) < self.headers {
            return Ok(rva as usize..self.headers);
        }
        for section in &self.sections {
            if let Some(delta) = rva.checked_sub(section.rva) {
                let at = section.raw.start + delta as usize;
                if at < section.raw.end {
                    return Ok(at..section.raw.end);
                }
            }
        }
        Err(BAD_IMAGE)
    }

    pub fn offset(&self, rva: u32, len: usize) -> Result<usize> {
        let range = self.tail(rva)?;
        if range.len() < len {
            return Err(BAD_IMAGE);
        }
        Ok(range.start)
    }
}

fn io_error(error: std::io::Error) -> u32 {
    errno_to_win32(error.raw_os_error().unwrap_or_default())
}

struct Owned(usize);

impl Drop for Owned {
    fn drop(&mut self) {
        let last = teb::last_error();
        unsafe {
            CloseHandle(self.0 as HANDLE);
        }
        teb::set_last_error(last);
    }
}

// Nonblocking guest byte-range locks coordinate with ReadFile / WriteFile
// on other handles. No guard survives a call to a guest status routine.
struct RangeLock(HANDLE);

impl RangeLock {
    fn acquire(handle: HANDLE, write: bool) -> Result<Self> {
        let result = unsafe {
            if write {
                file::LockFile(handle, 0, 0, u32::MAX, 0)
            } else {
                let mut ov = std::mem::zeroed::<file::OVERLAPPED>();
                file::LockFileEx(handle, 1, 0, u32::MAX, 0, &mut ov)
            }
        };
        if result == FALSE {
            Err(teb::last_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for RangeLock {
    fn drop(&mut self) {
        let last = teb::last_error();
        unsafe {
            file::UnlockFile(self.0, 0, 0, u32::MAX, 0);
        }
        teb::set_last_error(last);
    }
}

pub(crate) struct Snapshot {
    pub bytes: Vec<u8>,
    handle: usize,
    object: Arc<file::FileObj>,
    _owner: Option<Owned>,
}

// A loaded PE belongs to the loader. A path alias must not make its
// backing file eligible for offline edits.
pub(super) fn require_detached(name: &str, meta: &std::fs::Metadata) -> Result<()> {
    if let Some(loader) = crate::try_loader() {
        if loader
            .module_path(None)
            .is_some_and(|main| main.eq_ignore_ascii_case(name))
            || loader.loaded_modules().into_iter().any(|(base, _, path)| {
                path.eq_ignore_ascii_case(name)
                    || loader.mapped_image_identity(base) == Some((meta.dev(), meta.ino()))
            })
        {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }
    Ok(())
}

fn validate(obj: &file::FileObj, writing: bool) -> Result<usize> {
    if obj.kind != file::FileKind::Disk {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if obj.access & (READ | ALL | 1) == 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if obj.flags & 0x4000_0000 != 0 {
        // FILE_FLAG_OVERLAPPED
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let meta = local_metadata(obj.file(), &obj.win_path)?;
    if writing {
        require_detached(&obj.win_path, &meta)?;
    }
    if writing
        && (obj.access & (WRITE | ALL | 2) == 0
            || obj.append
            || meta.nlink() != 1
            || path::is_protected_fd(obj.fd())
            || obj
                .host_path
                .as_deref()
                .is_none_or(path::is_protected_host_remove_or_rename))
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if meta.len() > MAX_BYTES as u64 {
        return Err(TOO_LARGE);
    }
    Ok(meta.len() as usize)
}

impl Snapshot {
    pub fn open(name: &str, writing: bool) -> Result<Self> {
        local_file(name)?;
        let access = if writing { READ | WRITE } else { READ };
        let owned =
            Owned(file::create_file(name, access, 3, file::FILE_ATTRIBUTE_NORMAL)? as usize);
        let mut snapshot = Self::read(owned.0 as HANDLE, writing)?;
        snapshot._owner = Some(owned);
        Ok(snapshot)
    }

    pub fn read(handle: HANDLE, writing: bool) -> Result<Self> {
        let object = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
        let len = validate(&object, writing)?;
        let _lock = RangeLock::acquire(handle, false)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        bytes.resize(len, 0);
        object
            .file()
            .read_exact_at(&mut bytes, 0)
            .map_err(io_error)?;
        if object.file().metadata().map_err(io_error)?.len() != len as u64 {
            return Err(err::ERROR_SHARING_VIOLATION);
        }
        Ok(Self {
            bytes,
            handle: handle as usize,
            object,
            _owner: None,
        })
    }

    pub fn stage(&self) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        data.try_reserve_exact(self.bytes.len())
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        data.extend_from_slice(&self.bytes);
        Ok(data)
    }

    /// Compare after callbacks, under an exclusive lock. Use the original
    /// descriptor and positioned I/O so the caller's seek position survives.
    pub fn commit(&self, after: &[u8]) -> Result<()> {
        Self::commit_set(&[(self, Some(after))])
    }

    // The binder can update a whole graph of interdependent images. Take
    // all guest byte locks before checking the first input, keep read-only
    // dependencies stable too, then restore prior writes on any I/O error.
    pub(super) fn commit_set(files: &[(&Self, Option<&[u8]>)]) -> Result<()> {
        let mut locks = Vec::with_capacity(files.len());
        for &(snapshot, stage) in files {
            if stage.is_some_and(|bytes| bytes.len() > MAX_BYTES) {
                return Err(TOO_LARGE);
            }
            locks.push(RangeLock::acquire(
                snapshot.handle as HANDLE,
                stage.is_some(),
            )?);
        }
        for &(snapshot, stage) in files {
            snapshot.check_contents(stage.is_some())?;
        }
        for (i, &(snapshot, stage)) in files.iter().enumerate() {
            let Some(after) = stage else { continue };
            if let Err(error) = write_changed(snapshot.object.file(), &snapshot.bytes, after) {
                let mut failed = false;
                for &(original, stage) in files[..=i].iter().rev() {
                    let Some(updated) = stage else { continue };
                    if let Err(restore) =
                        write_changed(original.object.file(), updated, &original.bytes)
                    {
                        log::error!(
                            "ImageHlp update failed ({error}), restoration failed ({restore})"
                        );
                        failed = true;
                    }
                }
                return Err(if failed {
                    err::ERROR_GEN_FAILURE
                } else {
                    error
                });
            }
        }
        Ok(())
    }

    pub fn verify(&self) -> Result<()> {
        let _lock = RangeLock::acquire(self.handle as HANDLE, false)?;
        self.check_contents(false)
    }

    fn check_contents(&self, writing: bool) -> Result<()> {
        if !file::get_file(self.handle as HANDLE).is_some_and(|obj| Arc::ptr_eq(&obj, &self.object))
        {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        if validate(&self.object, writing)? != self.bytes.len() {
            return Err(err::ERROR_SHARING_VIOLATION);
        }
        let file = self.object.file();
        let mut check = [0u8; CHUNK];
        for (i, original) in self.bytes.chunks(CHUNK).enumerate() {
            let read = &mut check[..original.len()];
            file.read_exact_at(read, (i * CHUNK) as u64)
                .map_err(io_error)?;
            if read != original {
                return Err(err::ERROR_SHARING_VIOLATION);
            }
        }
        Ok(())
    }
}

fn write_changed(file: &File, old: &[u8], new: &[u8]) -> Result<()> {
    // Append and update tail blocks first, then publish header changes.
    for (i, chunk) in new.chunks(CHUNK).enumerate().rev() {
        let start = i * CHUNK;
        if old.get(start..start + chunk.len()) != Some(chunk) {
            file.write_all_at(chunk, start as u64).map_err(io_error)?;
        }
    }
    if old.len() != new.len() {
        file.set_len(new.len() as u64).map_err(io_error)?;
    }
    Ok(())
}

pub(super) struct Import {
    pub descriptor: usize,
    pub lookup: Range<usize>,
    pub iat: Range<usize>,
}

impl Layout {
    /// Keep descriptor and thunk offsets for both BindImageEx and the
    /// selective digest. The IAT includes its terminal zero entry.
    pub fn imports(&self, data: &[u8]) -> Result<Vec<Import>> {
        let (start, len) = self.directory(data, pe_image::consts::IMAGE_DIRECTORY_ENTRY_IMPORT)?;
        if (start, len) == (0, 0) {
            return Ok(Vec::new());
        }
        let off = self.offset(start, len as usize)?;
        let width = if self.pe64 { 8 } else { 4 };
        let mut imports = Vec::new();
        let mut budget = data.len() / width;
        for item in (off..off + len as usize).step_by(20) {
            if item + 20 > off + len as usize {
                break;
            }
            let lookup = dword(data, item)?;
            let name = dword(data, item + 12)?;
            let first = dword(data, item + 16)?;
            if (lookup, name, first) == (0, 0, 0) {
                return Ok(imports);
            }
            if first == 0 || name == 0 || imports.len() >= 4096 {
                return Err(BAD_IMAGE);
            }
            let source = self.tail(if lookup == 0 { first } else { lookup })?;
            let mut used = 0;
            for slot in data[source.clone()].chunks_exact(width) {
                budget = budget.checked_sub(1).ok_or(BAD_IMAGE)?;
                used += width;
                if slot.iter().all(|&byte| byte == 0) {
                    break;
                }
            }
            if used == 0
                || data[source.start + used - width..source.start + used]
                    .iter()
                    .any(|&b| b != 0)
            {
                return Err(BAD_IMAGE);
            }
            let dest = self.offset(first, used)?;
            imports.push(Import {
                descriptor: item,
                lookup: source.start..source.start + used,
                iat: dest..dest + used,
            });
        }
        Err(BAD_IMAGE)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    pub const NT: usize = 0x80;
    pub const OPT: usize = NT + 24;
    pub const ROOT: &str = r"J:\ImageRecords";
    pub const NAME: &str = r"J:\ImageRecords\sample.dll";
    pub const IMAGE: LPCSTR = c"J:\\ImageRecords\\sample.dll".as_ptr().cast();

    pub struct Fixture {
        pub dir: PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
    }
    impl Fixture {
        pub fn new() -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            let dir = std::env::temp_dir().join(format!(
                "pf_image_records_{}_{}",
                std::process::id(),
                stamp.as_nanos()
            ));
            fs::create_dir(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(ROOT, &dir);
            Self { dir, _mount }
        }
        pub fn put(&self, data: &[u8]) {
            fs::write(self.dir.join("sample.dll"), data).unwrap();
        }
        pub fn get(&self) -> Vec<u8> {
            fs::read(self.dir.join("sample.dll")).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    pub fn put(data: &mut [u8], offset: usize, value: u32) {
        set_dword(data, offset, value).unwrap();
    }

    // Two data-only file sections. The first has CNT_CODE for digest ordering.
    pub fn image(pe64: bool) -> Vec<u8> {
        let mut data = vec![0; 0x600];
        data[..2].copy_from_slice(b"MZ");
        put(&mut data, 60, NT as u32);
        data[NT..NT + 4].copy_from_slice(b"PE\0\0");
        put(&mut data, NT + 4, if pe64 { 0x28664 } else { 0x2014c });
        put(&mut data, NT + 8, 0x1234_5678);
        let len = if pe64 { 240 } else { 224 };
        put(&mut data, NT + 20, len | 0x2002_0000);
        put(&mut data, OPT, if pe64 { 0x20b } else { 0x10b });
        put(&mut data, OPT + 8, 0x200);
        put(&mut data, OPT + if pe64 { 24 } else { 28 }, 0x400000);
        put(&mut data, OPT + 32, 0x1000);
        put(&mut data, OPT + 36, 0x200);
        put(&mut data, OPT + 56, 0x3000);
        put(&mut data, OPT + 60, 0x200);
        put(&mut data, OPT + 64, 0xabcd);
        let dirs = OPT + if pe64 { 112 } else { 96 };
        put(&mut data, dirs - 4, 16);
        let table = OPT + len as usize;
        for (n, name) in [b".text\0\0\0", b".idata\0\0"].iter().enumerate() {
            let at = table + 40 * n;
            data[at..at + 8].copy_from_slice(*name);
            put(&mut data, at + 8, 0x200);
            put(&mut data, at + 12, (n as u32 + 1) * 0x1000);
            put(&mut data, at + 16, 0x200);
            put(&mut data, at + 20, (n as u32 + 1) * 0x200);
            put(
                &mut data,
                at + 36,
                if n == 0 { 0x4000_0020 } else { 0x4000_0040 },
            );
        }
        data[0x200..0x400].fill(0x57);
        data
    }

    pub fn imported(pe64: bool) -> Vec<u8> {
        let mut data = image(pe64);
        let dirs = OPT + if pe64 { 112 } else { 96 };
        put(&mut data, dirs + 8, 0x2000);
        put(&mut data, dirs + 12, 40);
        put(&mut data, 0x400, 0x2028);
        put(&mut data, 0x40c, 0x2090);
        let iat = if pe64 { 0x2038 } else { 0x2030 };
        put(&mut data, 0x410, iat);
        put(&mut data, 0x428, 0x2060);
        put(&mut data, (iat - 0x2000) as usize + 0x400, 0x2060);
        data[0x462..0x467].copy_from_slice(b"Test\0");
        data[0x490..0x499].copy_from_slice(b"peer.dll\0");
        data
    }

    /// Attach a debug row beyond the import/relocation fixture data.
    pub fn with_fpo(mut data: Vec<u8>) -> Vec<u8> {
        let layout = Layout::parse(&data).unwrap();
        let index = layout
            .field(pe_image::consts::IMAGE_DIRECTORY_ENTRY_DEBUG)
            .unwrap();
        put(&mut data, index, 0x20c0);
        put(&mut data, index + 4, 28);
        put(&mut data, 0x4cc, 3);
        put(&mut data, 0x4d0, 32);
        put(&mut data, 0x4d4, 0x2100);
        put(&mut data, 0x4d8, 0x500);
        data[0x500..0x520].fill(0x5c);
        data
    }

    #[test]
    fn commit_set_checks_every_input_before_beginning_writes() {
        let f = Fixture::new();
        let first = image(true);
        let second = imported(true);
        f.put(&first);
        fs::write(f.dir.join("other.dll"), &second).unwrap();
        let a = Snapshot::open(NAME, true).unwrap();
        let b = Snapshot::open(&format!(r"{ROOT}\other.dll"), true).unwrap();
        let mut staged = a.stage().unwrap();
        staged[0x217] = 0x11;
        let mut changed = b.stage().unwrap();
        changed[0x218] = 0xdd;
        fs::write(f.dir.join("other.dll"), &changed).unwrap();
        assert_eq!(
            Snapshot::commit_set(&[(&a, Some(&staged)), (&b, None)]),
            Err(err::ERROR_SHARING_VIOLATION)
        );
        assert_eq!(f.get(), first);
        assert_eq!(fs::read(f.dir.join("other.dll")).unwrap(), changed);
        fs::write(f.dir.join("other.dll"), &second).unwrap();
        Snapshot::commit_set(&[(&a, Some(&staged)), (&b, Some(&changed))]).unwrap();
        assert_eq!(f.get(), staged);
        assert_eq!(fs::read(f.dir.join("other.dll")).unwrap(), changed);
    }

    #[test]
    fn failed_range_and_conflicting_snapshot_never_overwrite_other_data() {
        let fixture = Fixture::new();
        let mut data = image(true);
        fixture.put(&data);
        let snapshot = Snapshot::open(NAME, true).unwrap();
        let mut staged = snapshot.stage().unwrap();
        staged[0x222] = 0x80;
        let other = file::create_file(NAME, READ | WRITE, 3, 0).unwrap();
        unsafe {
            assert_eq!(file::LockFile(other, 0x222, 0, 1, 0), TRUE);
            assert_eq!(snapshot.commit(&staged), Err(33));
            assert_eq!(fixture.get(), data);
            assert_eq!(file::UnlockFile(other, 0x222, 0, 1, 0), TRUE);
            CloseHandle(other);
        }
        data[0x231] = 0x19;
        fixture.put(&data);
        assert_eq!(snapshot.commit(&staged), Err(err::ERROR_SHARING_VIOLATION));
        assert_eq!(fixture.get(), data);
    }
}
