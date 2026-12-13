//! Disk-layout image metadata views. Adapted from Wine 12.0-rc2
//! dlls/imagehlp/access.c, copyright 1998 Patrik Stridvall, with native
//! expectations from dlls/imagehlp/tests/image.c, copyright 2008 Juan Lang,
//! 2010 Andrey Turkin. LGPL-2.1-or-later.
//!
//! Writable views of detached, unsigned files are private snapshots. Only
//! UnMapAndLoad commits edits and recalculates the file checksum.

use super::disk::{self, Layout, Snapshot};

use crate::kernel32::{file, memory, threads::CloseHandle};
use crate::misc::dbghelp::paths_local::{absolute_local, local_file, local_metadata, Unit};
use crate::strings::{le_u16, le_u32};
use crate::types::*;
use std::collections::HashMap;
use std::fs::File;
use std::mem::{offset_of, size_of};
use std::os::unix::fs::FileExt;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

type Result<T> = std::result::Result<T, u32>;

const BAD_IMAGE: u32 = err::ERROR_BAD_EXE_FORMAT;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const DIRECTORY_CONFIG: usize = 10;
const CONFIG64_SIZE: usize = 0x140;

// Win64 LOADED_IMAGE. Explicit padding so the full guest write is initialized.
// Integer addresses are guest-visible but never used as ownership records.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Loaded {
    name: usize,
    handle: usize,
    base: usize,
    nt: usize,
    last_section: usize,
    section_count: u32,
    _pad: u32,
    sections: usize,
    characteristics: u32,
    system: u8,
    dos: u8,
    read_only: u8,
    version: u8,
    links: [usize; 2],
    file_size: u32,
    _tail: u32,
}

const _: () = {
    assert!(size_of::<Loaded>() == 88);
    assert!(offset_of!(Loaded, sections) == 48);
    assert!(offset_of!(Loaded, links) == 64);
    assert!(offset_of!(Loaded, file_size) == 80);
};

struct Header {
    nt: usize,
    sections: usize,
    section_count: u32,
    characteristics: u32,
    unused: (u32, u32),
    config: Result<Vec<u8>>,
    config_start: Option<usize>,
}

fn read_config(file: &File, at: usize, size: usize, pe64: bool) -> Result<Vec<u8>> {
    // On Win64 the output type is IMAGE_LOAD_CONFIG_DIRECTORY64. A PE32
    // structure has different field widths and order and cannot be copied
    // into this output as-is. Do not expose it as a valid 64-bit directory.
    if !pe64 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if size < 4 {
        return Err(BAD_IMAGE);
    }
    let mut bytes = vec![0; size.min(CONFIG64_SIZE)];
    file.read_exact_at(&mut bytes, at as u64)
        .map_err(|_| BAD_IMAGE)?;
    let declared = le_u32(&bytes, 0).ok_or(BAD_IMAGE)? as usize;
    if declared < 4 || declared > size || declared % 4 != 0 {
        return Err(BAD_IMAGE);
    }
    if declared > CONFIG64_SIZE {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    // Older directories are smaller. Do not touch the caller's bytes
    // beyond the declared structure or copy arbitrary trailing file data.
    bytes.truncate(declared);
    Ok(bytes)
}

fn parse_header(file: &File, len: usize) -> Result<Header> {
    // Read metadata from the open descriptor instead of dereferencing a
    // possibly truncated mapped file. Never allocate a file-sized buffer.
    let mut dos = [0; 64];
    file.read_exact_at(&mut dos, 0).map_err(|_| BAD_IMAGE)?;
    let nt = le_u32(&dos, 60).ok_or(BAD_IMAGE)? as usize;
    if !dos.starts_with(b"MZ") || !(64..=16 * 1024 * 1024).contains(&nt) || nt + 24 > len {
        return Err(BAD_IMAGE);
    }
    let mut coff = [0; 24];
    file.read_exact_at(&mut coff, nt as u64)
        .map_err(|_| BAD_IMAGE)?;
    let count = usize::from(le_u16(&coff, 6).ok_or(BAD_IMAGE)?);
    let optional = nt + 24;
    let optional_len = usize::from(le_u16(&coff, 20).ok_or(BAD_IMAGE)?);
    let sections = optional + optional_len;
    let table_end = sections + count * 40;
    if !coff.starts_with(b"PE\0\0") || table_end > len || optional_len < 96 {
        return Err(BAD_IMAGE);
    }
    let mut data = vec![0; table_end];
    file.read_exact_at(&mut data, 0).map_err(|_| BAD_IMAGE)?;
    if data[..64] != dos || data[nt..optional] != coff {
        return Err(BAD_IMAGE);
    }
    // pe_image::Pe requires a runnable AMD64 image. The header probe also
    // recognizes PE32 and non-AMD64 PE32+ data, which ImageHlp can inspect.
    if matches!(
        pe_image::probe_pe_arch_bytes(&data),
        pe_image::PeArchProbe::NotPe
    ) {
        return Err(BAD_IMAGE);
    }
    let pe64 = match le_u16(&data, optional) {
        Some(0x10b) => false,
        Some(0x20b) => true,
        _ => return Err(BAD_IMAGE),
    };
    let directories = optional + if pe64 { 112 } else { 96 };
    let directory_count = le_u32(&data, directories - 4).ok_or(BAD_IMAGE)? as usize;
    let headers = le_u32(&data, optional + 60).ok_or(BAD_IMAGE)? as usize;
    if directories + 8 * directory_count > sections || table_end > headers || headers > len {
        return Err(BAD_IMAGE);
    }
    let mut used = table_end;
    let mut config_range = None;
    for i in 0..directory_count {
        let entry = directories + i * 8;
        let rva = le_u32(&data, entry).ok_or(BAD_IMAGE)? as usize;
        let size = le_u32(&data, entry + 4).ok_or(BAD_IMAGE)? as usize;
        if rva == 0 || size == 0 {
            continue;
        }
        if rva < headers {
            // A bound import or other directory can occupy otherwise
            // unused bytes after the last section header.
            if rva + size > headers {
                return Err(BAD_IMAGE);
            }
            used = used.max(rva + size);
        }
        if i == DIRECTORY_CONFIG {
            config_range = Some((rva, size));
        }
    }
    let mut config_offset = config_range.filter(|&(rva, _)| rva < headers);
    for section in data[sections..].chunks_exact(40) {
        let rva = le_u32(section, 12).ok_or(BAD_IMAGE)? as usize;
        let size = le_u32(section, 16).ok_or(BAD_IMAGE)? as usize;
        let raw = le_u32(section, 20).ok_or(BAD_IMAGE)? as usize;
        if size == 0 {
            continue; // Uninitialized data has no file extent.
        }
        if raw < headers || raw + size > len {
            return Err(BAD_IMAGE);
        }
        if let Some((start, span)) = config_range {
            if config_offset.is_none() && start >= rva && start - rva + span <= size {
                config_offset = Some((raw + start - rva, span));
            }
        }
    }
    let config = match config_offset {
        Some((offset, size)) => read_config(file, offset, size, pe64),
        None if config_range.is_some() => Err(BAD_IMAGE),
        None => Err(err::ERROR_NOT_FOUND),
    };
    Ok(Header {
        nt,
        sections,
        section_count: count as u32,
        characteristics: u32::from(le_u16(&coff, 22).ok_or(BAD_IMAGE)?),
        unused: (used as u32, (headers - used) as u32),
        config,
        config_start: config_offset.map(|(offset, _)| offset),
    })
}

pub(super) unsafe fn find_image(name: LPCSTR, paths: LPCSTR, dll: bool) -> Result<String> {
    let name = u8::read(name, 260)?;
    let paths = u8::read(paths, 32768)?;
    if name.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // Reject network and device namespaces before SearchPathA can
    // canonicalize them. Verify the resulting mounted file separately.
    absolute_local(&name)?;
    for dir in paths.split(';').filter(|s| !s.is_empty()) {
        absolute_local(dir)?;
    }
    let mut result = [0; 260];
    let mut name = name.into_bytes();
    name.push(0);
    let mut paths = paths.into_bytes();
    paths.push(0);
    let extension = if dll { b".DLL\0" } else { b".EXE\0" };
    let len = file::SearchPathA(
        paths.as_ptr(),
        name.as_ptr(),
        extension.as_ptr(),
        result.len() as u32,
        result.as_mut_ptr(),
        null_mut(),
    ) as usize;
    if len == 0 {
        return Err(crate::teb::last_error());
    }
    if len >= result.len() {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    let full =
        String::from_utf8(result[..len].to_vec()).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)?;
    local_file(&full)?;
    Ok(full)
}

struct FileHandle(usize);

impl Drop for FileHandle {
    fn drop(&mut self) {
        // File handles in the kernel table are monotonic. A guest may
        // have closed its borrowed handle before dropping the image.
        let handle = self.0 as HANDLE;
        if file::get_file(handle).is_some() {
            unsafe {
                CloseHandle(handle);
            }
        }
    }
}

struct View {
    handle: FileHandle,
    name: Box<[u8]>,
    path: String,
    base: usize,
    size: u32,
    header: Header,
    snapshot: Option<Snapshot>,
    // ImageLoad owns its LOADED_IMAGE. MapAndLoad uses the caller's storage.
    owned: Option<Box<Loaded>>,
}

impl View {
    fn open(path: String, writable: bool) -> Result<Self> {
        if writable {
            let host = local_file(&path)?;
            let info = std::fs::symlink_metadata(host)
                .map_err(|error| errno_to_win32(error.raw_os_error().unwrap_or_default()))?;
            disk::require_detached(&path, &info)?;
        }
        let access = if writable { 0xc000_0000 } else { 0x8000_0000 };
        let handle = file::create_file(&path, access, 3, file::FILE_ATTRIBUTE_NORMAL)?;
        let handle = FileHandle(handle as usize);
        let opened = file::get_file(handle.0 as HANDLE).ok_or(err::ERROR_INVALID_HANDLE)?;
        let live = local_metadata(opened.file(), &path)?;
        let size = u32::try_from(live.len()).map_err(|_| err::ERROR_BAD_LENGTH)?;
        let header = parse_header(opened.file(), size as usize)?;
        let snapshot = if writable {
            let snapshot = Snapshot::read(handle.0 as HANDLE, true)?;
            let layout = Layout::parse(&snapshot.bytes)?;
            layout.require_unsigned(&snapshot.bytes)?;
            if snapshot.bytes.len() != size as usize
                || layout.nt != header.nt
                || layout.table.start != header.sections
            {
                return Err(err::ERROR_SHARING_VIOLATION);
            }
            Some(snapshot)
        } else {
            None
        };

        // ImageHlp owns this view until its matching unload. Register it as
        // MEM_MAPPED, but don't give UnmapViewOfFile a second way to release
        // the address and let a stale ImageUnload unmap an unrelated view.
        let base = unsafe {
            libc::mmap(
                null_mut(),
                size as usize,
                if writable {
                    libc::PROT_READ | libc::PROT_WRITE
                } else {
                    libc::PROT_READ
                },
                if writable {
                    libc::MAP_PRIVATE | libc::MAP_ANON
                } else {
                    libc::MAP_SHARED
                },
                if writable { -1 } else { opened.fd() },
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(errno_to_win32(last_errno()));
        }
        if let Some(snapshot) = &snapshot {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    snapshot.bytes.as_ptr(),
                    base.cast::<u8>(),
                    snapshot.bytes.len(),
                );
            }
        }
        let base = base as usize;
        let protection = if writable {
            memory::PAGE_READWRITE
        } else {
            memory::PAGE_READONLY
        };
        memory::register_mapped_view(base, size as usize, protection);
        let mut name = path.as_bytes().to_vec();
        name.push(0);
        Ok(Self {
            handle,
            name: name.into_boxed_slice(),
            path,
            base,
            size,
            header,
            snapshot,
            owned: None,
        })
    }

    fn flush(&self) -> Result<()> {
        let Some(snapshot) = &self.snapshot else {
            return Ok(());
        };
        let mut current = snapshot.stage()?;
        if !crate::crash::safe_read(self.base as u64, &mut current) {
            return Err(err::ERROR_NOACCESS);
        }
        let layout = Layout::parse(&current)?;
        if layout.nt != self.header.nt {
            return Err(BAD_IMAGE);
        }
        layout.require_unsigned(&current)?;
        disk::checksum(&mut current, layout.nt)?;
        snapshot.commit(&current)
    }

    fn describe(&mut self, address: usize) -> Loaded {
        let links = address + offset_of!(Loaded, links);
        let sections = self.base + self.header.sections;
        Loaded {
            name: self.name.as_mut_ptr() as usize,
            handle: self.handle.0,
            base: self.base,
            nt: self.base + self.header.nt,
            last_section: sections,
            section_count: self.header.section_count,
            sections,
            characteristics: self.header.characteristics,
            system: u8::from(self.header.characteristics & 0x1000 != 0),
            read_only: u8::from(self.snapshot.is_none()),
            version: 1,
            links: [links, links],
            file_size: self.size,
            ..Loaded::default()
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        memory::unregister_mapped_view(self.base, self.size as usize);
        unsafe {
            libc::munmap(self.base as LPVOID, self.size as usize);
        }
    }
}

#[derive(Default)]
struct Images {
    views: HashMap<usize, View>,
    order: Vec<usize>,
    // Only the sentinel is exposed to guests, never the registry itself.
    head: Box<[usize; 2]>,
}

impl Images {
    fn find(&self, path: &str) -> Option<usize> {
        self.order
            .iter()
            .copied()
            .find(|id| self.views[id].path.eq_ignore_ascii_case(path))
    }

    fn relink(&mut self) {
        // Rebuild from our own order, never by following mutable guest links.
        let sentinel = self.head.as_mut_ptr() as usize;
        let links = |i: usize| {
            self.order
                .get(i)
                .map_or(sentinel, |p| p + offset_of!(Loaded, links))
        };
        *self.head = [links(0), links(self.order.len().wrapping_sub(1))];
        for (i, key) in self.order.iter().enumerate() {
            let record = self.views.get_mut(key).unwrap().owned.as_mut().unwrap();
            record.links = [links(i + 1), links(i.wrapping_sub(1))];
        }
    }
}

fn images() -> &'static Mutex<Images> {
    static IMAGES: OnceLock<Mutex<Images>> = OnceLock::new();
    IMAGES.get_or_init(Mutex::default)
}

unsafe fn load(
    name: LPCSTR,
    paths: LPCSTR,
    dll: bool,
    caller: Option<LPVOID>,
    writable: bool,
) -> Result<LPVOID> {
    let path = find_image(name, paths, dll)?;
    if caller.is_none() {
        if let Some(address) = images().lock().unwrap().find(&path) {
            return Ok(address as LPVOID);
        }
    }
    let mut view = View::open(path, writable)?;
    let mut registry = images().lock().unwrap();
    let address = if let Some(out) = caller {
        if registry.views.contains_key(&(out as usize)) {
            return Err(err::ERROR_ALREADY_EXISTS);
        }
        if memory::inaccessible(out as usize, size_of::<Loaded>(), true).is_some() {
            return Err(err::ERROR_NOACCESS);
        }
        out as usize
    } else {
        // Another caller may have installed this image during I/O.
        if let Some(address) = registry.find(&view.path) {
            return Ok(address as LPVOID);
        }
        let mut record = Box::<Loaded>::default();
        let address = record.as_mut() as *mut Loaded as usize;
        view.owned = Some(record);
        address
    };
    let description = view.describe(address);
    if let Some(record) = view.owned.as_mut() {
        **record = description;
        registry.order.insert(0, address);
    } else {
        (address as *mut Loaded).write_unaligned(description);
    }
    registry.views.insert(address, view);
    if caller.is_none() {
        registry.relink();
    }
    Ok(address as LPVOID)
}

fn unload(image: LPVOID, owned: bool) -> Result<BOOL> {
    let address = image as usize;
    let mut registry = images().lock().unwrap();
    let view = registry
        .views
        .get(&address)
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    if view.owned.is_some() != owned {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if crate::handles::is_protected_from_close(view.handle.0 as HANDLE) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let removed = registry.views.remove(&address);
    if owned {
        registry.order.retain(|&p| p != address);
        registry.relink();
    }
    // Closing the file can cancel pending I/O. Do that outside our mutex.
    drop(registry);
    if let Some(view) = removed {
        view.flush()?;
    }
    Ok(TRUE)
}

fn finish<T>(result: Result<T>, failure: T) -> T {
    result.unwrap_or_else(|error| {
        crate::teb::set_last_error(error);
        failure
    })
}

pub unsafe extern "win64" fn MapAndLoad(
    name: LPCSTR,
    paths: LPCSTR,
    image: LPVOID,
    dot_dll: BOOL,
    read_only: BOOL,
) -> BOOL {
    if image.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    finish(
        load(
            name,
            paths,
            dot_dll != FALSE,
            Some(image),
            read_only == FALSE,
        )
        .map(|_| TRUE),
        FALSE,
    )
}

pub unsafe extern "win64" fn UnMapAndLoad(image: LPVOID) -> BOOL {
    finish(unload(image, false), FALSE)
}

pub unsafe extern "win64" fn ImageLoad(name: LPCSTR, paths: LPCSTR) -> LPVOID {
    finish(load(name, paths, true, None, false), null_mut())
}

pub unsafe extern "win64" fn ImageUnload(image: LPVOID) -> BOOL {
    finish(unload(image, true), FALSE)
}

pub unsafe extern "win64" fn GetImageUnusedHeaderBytes(image: LPVOID, count: *mut u32) -> u32 {
    let registry = images().lock().unwrap();
    if let Some(view) = registry
        .views
        .get(&(image as usize))
        .filter(|_| !count.is_null())
    {
        let (offset, length) = view.header.unused;
        if memory::inaccessible(count as usize, size_of::<u32>(), true).is_some() {
            crate::teb::set_last_error(err::ERROR_NOACCESS);
            return 0;
        }
        count.write_unaligned(length);
        return offset;
    }
    crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    0
}

pub unsafe extern "win64" fn GetImageConfigInformation(image: LPVOID, output: LPVOID) -> BOOL {
    let registry = images().lock().unwrap();
    let Some(view) = registry
        .views
        .get(&(image as usize))
        .filter(|_| !output.is_null())
    else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    match &view.header.config {
        Ok(bytes) => {
            if memory::inaccessible(output as usize, bytes.len(), true).is_some() {
                crate::teb::set_last_error(err::ERROR_NOACCESS);
                return FALSE;
            }
            if let (Some(_), Some(at)) = (&view.snapshot, view.header.config_start) {
                let mut current = [0u8; CONFIG64_SIZE];
                if !crate::crash::safe_read((view.base + at) as u64, &mut current[..bytes.len()])
                    || le_u32(&current, 0) != Some(bytes.len() as u32)
                {
                    crate::teb::set_last_error(BAD_IMAGE);
                    return FALSE;
                }
                std::ptr::copy_nonoverlapping(current.as_ptr(), output.cast(), bytes.len());
            } else {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output.cast(), bytes.len());
            }
            TRUE
        }
        Err(error) => {
            let error = *error;
            drop(registry);
            if error == err::ERROR_NOT_SUPPORTED {
                log::warn!("GetImageConfigInformation supports PE32+ directories up to {CONFIG64_SIZE} bytes");
            }
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

unsafe fn set_config(image: LPVOID, input: LPCVOID) -> Result<()> {
    let registry = images().lock().unwrap();
    let view = registry
        .views
        .get(&(image as usize))
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    disk::buffer(input, 4, false)?;
    if view.snapshot.is_none() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let at = view.header.config_start.ok_or(err::ERROR_NOT_FOUND)?;
    let existing = view.header.config.as_ref().map_err(|&error| error)?;
    // A replacement must fit the existing, versioned PE32+ directory. Do
    // not change directory sizes or repurpose unrelated section bytes.
    let size = input.cast::<u32>().read_unaligned() as usize;
    if size != existing.len() {
        return Err(err::ERROR_BAD_LENGTH);
    }
    disk::buffer(input, size, false)?;
    let dst = (view.base + at) as *mut u8;
    disk::buffer(dst, size, true)?;
    std::ptr::copy(input.cast::<u8>(), dst, size);
    Ok(())
}

pub unsafe extern "win64" fn SetImageConfigInformation(image: LPVOID, input: LPCVOID) -> BOOL {
    disk::finish(set_config(image, input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{strings, teb};
    use std::path::PathBuf;
    use std::ptr::null;

    const NT: usize = 0x50;
    const OPTIONAL: usize = NT + 24;
    const CONFIG: usize = OPTIONAL + 112 + DIRECTORY_CONFIG * 8;

    struct Fixture {
        dir: PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "imagehlp_views_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&dir).unwrap();
            let mount = crate::path::tests::scoped_mount_for_test(r"Q:\ImageViews", &dir);
            Self { dir, _mount: mount }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn put(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    // Wine tests/image.c uses a PE32 with three sections, an NT header
    // at 0x50 and 512 header bytes. No executable payload is required.
    fn image(pe64: bool) -> Vec<u8> {
        let mut data = vec![0; 0x600];
        data[..2].copy_from_slice(b"MZ");
        put(&mut data, 0x3c, NT as u32);
        data[NT..NT + 4].copy_from_slice(b"PE\0\0");
        put(&mut data, NT + 4, if pe64 { 0x38664 } else { 0x3014c });
        let size = if pe64 { 240 } else { 224 };
        put(
            &mut data,
            NT + 20,
            size | if pe64 { 0x0022_0000 } else { 0x0102_0000 },
        );
        put(&mut data, OPTIONAL, if pe64 { 0x20b } else { 0x10b });
        put(&mut data, OPTIONAL + 56, 0x4000);
        put(&mut data, OPTIONAL + 60, 0x200);
        put(&mut data, OPTIONAL + if pe64 { 108 } else { 92 }, 16);
        let sections = OPTIONAL + size as usize;
        for (i, name) in [".text", ".bss", ".idata"].iter().enumerate() {
            let at = sections + 40 * i;
            data[at..at + name.len()].copy_from_slice(name.as_bytes());
            put(&mut data, at + 12, (i as u32 + 1) * 0x1000);
            if i != 1 {
                put(&mut data, at + 16, 0x200);
                put(&mut data, at + 20, if i == 0 { 0x200 } else { 0x400 });
            }
        }
        if pe64 {
            put(&mut data, CONFIG, 0x3010);
            put(&mut data, CONFIG + 4, 0x80);
            put(&mut data, 0x410, 0x60);
            put(&mut data, 0x414, 0x12345678);
            put(&mut data, 0x410 + 0x58, 0x40001000);
        }
        data
    }

    #[test]
    fn owned_list_deduplicates_and_unlinks_without_following_guest_links() {
        let temp = Fixture::new();
        let bytes = image(false);
        std::fs::write(temp.dir.join("One.dll"), &bytes).unwrap();
        std::fs::write(temp.dir.join("Two.dll"), &bytes).unwrap();
        unsafe {
            let path = c"Q:\\ImageViews\\One.dll".as_ptr().cast();
            let first = ImageLoad(path, null());
            assert!(!first.is_null());
            assert_eq!(ImageLoad(path, null()), first);
            let before = first.cast::<Loaded>().read_unaligned();
            assert_eq!(
                strings::from_ansi(before.name as LPCSTR),
                r"Q:\ImageViews\One.dll"
            );
            assert_eq!(before.section_count, 3);
            assert_eq!(before.nt, before.base + NT);
            assert_eq!(before.sections, before.base + OPTIONAL + 224);
            assert_eq!(before.last_section, before.sections);
            assert_eq!(before.characteristics, 0x102);
            assert_eq!(before.file_size, 0x600);
            assert_eq!(
                (before.system, before.dos, before.read_only, before.version),
                (0, 0, 1, 1)
            );
            assert_eq!(
                strings::from_ansi((before.sections + 80) as LPCSTR),
                ".idata"
            );
            let mut count = 0;
            assert_eq!(GetImageUnusedHeaderBytes(first, &mut count), 448);
            assert_eq!(count, 64);
            assert_eq!(UnMapAndLoad(first), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let second = ImageLoad(c"Two".as_ptr().cast(), c"Q:\\ImageViews".as_ptr().cast());
            assert!(!second.is_null());
            assert_ne!(first, second);
            let next = second.cast::<Loaded>().read_unaligned();
            assert_eq!(next.links[0], first as usize + offset_of!(Loaded, links));
            assert_eq!(
                first.cast::<Loaded>().read_unaligned().links[1],
                second as usize + offset_of!(Loaded, links)
            );
            // Pointers in guest memory are not an authority to free a view,
            // close another file, or choose the next link to modify.
            second.byte_add(64).cast::<usize>().write_unaligned(0);
            second
                .byte_add(8)
                .cast::<usize>()
                .write_unaligned(before.handle);
            assert_eq!(ImageUnload(second), TRUE);
            assert_eq!(first.cast::<Loaded>().read_unaligned().links, before.links);
            assert!(file::get_file(before.handle as HANDLE).is_some());
            assert!(file::get_file(next.handle as HANDLE).is_none());
            assert_eq!(ImageUnload(first), TRUE);
            assert!(file::get_file(before.handle as HANDLE).is_none());
            assert_eq!(ImageUnload(first), FALSE);
            assert_eq!(GetImageUnusedHeaderBytes(first, &mut count), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn caller_owned_read_only_mapping_has_bounded_config_and_no_disk_changes() {
        let temp = Fixture::new();
        let mut bytes = image(true);
        // A bound-import table resides in the header after the section table.
        put(&mut bytes, CONFIG + 8, 480);
        put(&mut bytes, CONFIG + 12, 8);
        let file_path = temp.dir.join("Sample.exe");
        std::fs::write(&file_path, &bytes).unwrap();
        let mut storage = [0xa5u8; 90];
        let mut config = [0xa5u8; 322];
        let mut count = [0xa5u8; 6];
        unsafe {
            let output = storage.as_mut_ptr().add(1).cast();
            let name = c"Sample".as_ptr().cast();
            let dirs = c"Q:\\NotHere;Q:\\ImageViews".as_ptr().cast();
            assert_eq!(MapAndLoad(name, dirs, output, FALSE, TRUE), TRUE);
            assert_eq!(
                SetImageConfigInformation(output, config.as_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            let record = output.cast::<Loaded>().read_unaligned();
            assert_eq!(record.links, [output as usize + 64; 2]);
            assert_eq!(record.file_size, 0x600);
            assert_eq!((storage[0], storage[89]), (0xa5, 0xa5));
            assert_eq!(
                std::slice::from_raw_parts(record.base as *const u8, bytes.len()),
                &bytes[..]
            );
            let vm = memory::query(record.base).unwrap();
            assert_eq!(
                (vm.ty, vm.protect),
                (memory::MEM_MAPPED, memory::PAGE_READONLY)
            );
            // Neither getter may write into a read-only mapped image.
            assert_eq!(
                GetImageUnusedHeaderBytes(output, record.base as *mut u32),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                GetImageConfigInformation(output, record.base as LPVOID),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                MapAndLoad(name, dirs, record.base as LPVOID, FALSE, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                GetImageUnusedHeaderBytes(output, count.as_mut_ptr().add(1).cast()),
                488
            );
            assert_eq!(count, [0xa5, 24, 0, 0, 0, 0xa5]);
            assert_eq!(
                GetImageConfigInformation(output, config.as_mut_ptr().add(1).cast()),
                TRUE
            );
            assert_eq!(&config[1..97], &bytes[0x410..0x470]);
            assert_eq!(config[0], 0xa5);
            assert!(config[97..].iter().all(|&v| v == 0xa5));
            assert_eq!(ImageUnload(output), FALSE);
            assert_eq!(MapAndLoad(name, dirs, output, FALSE, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(UnMapAndLoad(output), TRUE);
            assert!(file::get_file(record.handle as HANDLE).is_none());
            assert_eq!(UnMapAndLoad(output), FALSE);
            assert_eq!(
                GetImageConfigInformation(output, config.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
        assert_eq!(std::fs::read(file_path).unwrap(), bytes);
    }

    #[test]
    fn writable_view_updates_existing_config_on_unload_and_checks_snapshot() {
        let temp = Fixture::new();
        let disk = temp.dir.join("record.dll");
        let name = c"Q:\\ImageViews\\record.dll".as_ptr().cast();
        let mut data = image(true);
        std::fs::write(&disk, &data).unwrap();
        let mut raw = [0xccu8; 90];
        let mut config = [0xadu8; 98];
        unsafe {
            let out = raw.as_mut_ptr().add(1).cast();
            let cfg = config.as_mut_ptr().add(1).cast();
            assert_eq!(MapAndLoad(name, null(), out, TRUE, FALSE), TRUE);
            let record = out.cast::<Loaded>().read_unaligned();
            assert_eq!(record.read_only, 0);
            assert_eq!(
                memory::query(record.base).unwrap().protect,
                memory::PAGE_READWRITE
            );
            assert_eq!(GetImageConfigInformation(out, cfg), TRUE);
            put(&mut config, 1, 0x80);
            assert_eq!(SetImageConfigInformation(out, cfg), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_BAD_LENGTH);
            assert_eq!(GetImageConfigInformation(out, cfg), TRUE);
            assert_eq!(le_u32(&config, 1), Some(0x60));
            put(&mut config, 5, 0x8765_4321);
            assert_eq!(SetImageConfigInformation(out, cfg), TRUE);
            config.fill(0xad);
            assert_eq!(GetImageConfigInformation(out, cfg), TRUE);
            assert_eq!(le_u32(&config, 5), Some(0x8765_4321));
            assert_eq!((config[0], config[97]), (0xad, 0xad));
            assert_eq!(std::fs::read(&disk).unwrap(), data);
            assert_eq!(UnMapAndLoad(out), TRUE);
            assert_eq!(SetImageConfigInformation(out, cfg), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            put(&mut data, 0x414, 0x8765_4321);
            disk::checksum(&mut data, NT).unwrap();
            assert_eq!(std::fs::read(&disk).unwrap(), data);

            assert_eq!(MapAndLoad(name, null(), out, TRUE, FALSE), TRUE);
            put(&mut config, 5, 0x1111_2222);
            assert_eq!(SetImageConfigInformation(out, cfg), TRUE);
            data[0x300] = 0x55;
            std::fs::write(&disk, &data).unwrap();
            assert_eq!(UnMapAndLoad(out), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(std::fs::read(&disk).unwrap(), data);

            let security = OPTIONAL + 112 + 4 * 8;
            put(&mut data, security, 0x600);
            put(&mut data, security + 4, 8);
            data.extend_from_slice(&[8, 0, 0, 0, 0, 2, 2, 0]);
            std::fs::write(&disk, &data).unwrap();
            raw.fill(0xcc);
            assert_eq!(MapAndLoad(name, null(), out, TRUE, FALSE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(raw, [0xcc; 90]);
            assert_eq!(std::fs::read(&disk).unwrap(), data);
        }
    }

    #[test]
    fn search_rejects_device_paths_and_linked_files_before_mapping() {
        let temp = Fixture::new();
        let disk = temp.dir.join("sample.dll");
        std::fs::write(&disk, image(true)).unwrap();
        std::os::unix::fs::symlink(&disk, temp.dir.join("link.dll")).unwrap();
        unsafe {
            for name in [
                c"\\\\.\\Q:\\ImageViews\\sample.dll",
                c"\\??\\Q:\\ImageViews\\sample.dll",
                c"//server/share/sample.dll",
            ] {
                assert!(ImageLoad(name.as_ptr().cast(), null()).is_null());
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }
            assert!(ImageLoad(
                c"sample.dll".as_ptr().cast(),
                c"Q:\\ImageViews;\\\\.\\Q:\\Other".as_ptr().cast(),
            )
            .is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(ImageLoad(c"Q:\\ImageViews\\link.dll".as_ptr().cast(), null()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
        }
    }

    #[test]
    fn malformed_headers_and_unsupported_configs_are_not_copied() {
        let temp = Fixture::new();
        let disk = temp.dir.join("bad.dll");
        let name = c"Q:\\ImageViews\\bad.dll".as_ptr().cast();
        let mut out = [0xa5u8; CONFIG64_SIZE];
        unsafe {
            assert_eq!(MapAndLoad(null(), null(), null_mut(), TRUE, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(ImageLoad(name, null()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            for (at, val) in [
                (0x3c, u32::MAX),
                (OPTIONAL + 60, 100),
                (OPTIONAL + 108, 0x10000),
                (OPTIONAL + 240 + 20, 0xffff_fff0),
            ] {
                let mut data = image(true);
                put(&mut data, at, val);
                std::fs::write(&disk, data).unwrap();
                assert!(ImageLoad(name, null()).is_null());
                assert_eq!(teb::last_error(), BAD_IMAGE);
            }
            for (at, val, error) in [
                (CONFIG, 0, err::ERROR_NOT_FOUND),
                (CONFIG, 0x31f0, BAD_IMAGE),
                (0x410, 0x84, BAD_IMAGE),
                (0x410, 0x03, BAD_IMAGE),
                (0x410, 0x47, BAD_IMAGE),
            ] {
                let mut data = image(true);
                put(&mut data, at, val);
                std::fs::write(&disk, data).unwrap();
                let image = ImageLoad(name, null());
                assert!(!image.is_null());
                assert_eq!(
                    GetImageConfigInformation(image, out.as_mut_ptr().cast()),
                    FALSE
                );
                assert_eq!(teb::last_error(), error);
                assert_eq!(out, [0xa5; CONFIG64_SIZE]);
                assert_eq!(ImageUnload(image), TRUE);
            }
            for pe64 in [true, false] {
                let mut data = image(pe64);
                let entry = CONFIG - if pe64 { 0 } else { 16 };
                let size = if pe64 { CONFIG64_SIZE as u32 + 8 } else { 0x48 };
                put(&mut data, entry, 0x3010);
                put(&mut data, entry + 4, size);
                put(&mut data, 0x410, size);
                std::fs::write(&disk, data).unwrap();
                let view = ImageLoad(name, null());
                assert!(!view.is_null());
                assert_eq!(
                    GetImageConfigInformation(view, out.as_mut_ptr().cast()),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert_eq!(out, [0xa5; CONFIG64_SIZE]);
                assert_eq!(ImageUnload(view), TRUE);
            }
        }
    }

    #[test]
    fn mapped_exports_match_win64_call_shapes() {
        macro_rules! check {
            ($name:ident, $ret:ty, $($ty:ty),*) => {{
                let typed: unsafe extern "win64" fn($($ty),*) -> $ret = $name;
                assert_eq!(crate::lookup("imagehlp.dll", stringify!($name)), Some(typed as *const ()));
            }};
        }
        check!(MapAndLoad, BOOL, LPCSTR, LPCSTR, LPVOID, BOOL, BOOL);
        check!(UnMapAndLoad, BOOL, LPVOID);
        check!(ImageLoad, LPVOID, LPCSTR, LPCSTR);
        check!(ImageUnload, BOOL, LPVOID);
        check!(GetImageUnusedHeaderBytes, u32, LPVOID, *mut u32);
        check!(GetImageConfigInformation, BOOL, LPVOID, LPVOID);
        check!(SetImageConfigInformation, BOOL, LPVOID, LPCVOID);
    }
}
