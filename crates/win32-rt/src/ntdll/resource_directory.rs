//! Read-only PE resource directory lookup in live guest images.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/resource.c and include/winternl.h.
//! Copyright the Wine project
//! Copyright 1993 Robert J. Amstadt
//! Copyright 1995 Thomas Sandford
//! Copyright 1995, 2003 Alexandre Julliard
//! Copyright 1996 Martin von Loewis
//! Copyright 1997 Marcus Meissner
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::loader_info::{nul_terminated, GuestImage, STATUS_INVALID_IMAGE_FORMAT};
use super::rtl_locale::resource_language_order;
use super::{
    STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_PARAMETER,
    STATUS_NO_MEMORY, STATUS_SUCCESS,
};
use crate::crash::safe_read;
use crate::kernel32::memory::inaccessible;
use crate::types::{HMODULE, NTSTATUS};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::rc::Rc;
use std::sync::Arc;

const STATUS_RESOURCE_DATA_NOT_FOUND: NTSTATUS = 0xc000_0089u32 as i32;
const STATUS_RESOURCE_TYPE_NOT_FOUND: NTSTATUS = 0xc000_008au32 as i32;
const STATUS_RESOURCE_NAME_NOT_FOUND: NTSTATUS = 0xc000_008bu32 as i32;
const STATUS_RESOURCE_LANG_NOT_FOUND: NTSTATUS = 0xc000_0204u32 as i32;
const STATUS_INTEGER_OVERFLOW: NTSTATUS = 0xc000_0095u32 as i32;
const DIRECTORY: u32 = 0x8000_0000;
const NAME_STRING: u32 = 0x8000_0000;

fn read<const N: usize>(address: usize) -> Result<[u8; N], NTSTATUS> {
    let mut data = [0; N];
    if address.checked_add(N).is_some() && safe_read(address as u64, &mut data) {
        Ok(data)
    } else {
        Err(STATUS_ACCESS_VIOLATION)
    }
}

// The directory extent is checked when opening the image. Filter fields
// live in a separate caller-owned buffer and require their own VM check.
fn filter_field<const N: usize>(at: usize) -> Result<[u8; N], NTSTATUS> {
    if inaccessible(at, N, false).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    read(at)
}

fn address(tree: &GuestImage, offset: usize, bytes: usize) -> Result<usize, NTSTATUS> {
    tree.range(offset, bytes)
        .ok_or(STATUS_RESOURCE_DATA_NOT_FOUND)
}

fn bytes(tree: &GuestImage, offset: usize, length: usize) -> Result<Vec<u8>, NTSTATUS> {
    if length == 0 {
        return Ok(Vec::new());
    }
    let at = address(tree, offset, length)?;
    let mut data = vec![0; length];
    if safe_read(at as u64, &mut data) {
        Ok(data)
    } else {
        Err(STATUS_ACCESS_VIOLATION)
    }
}

fn wide(data: &[u8]) -> Vec<u16> {
    data.chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResourceKey {
    Id(u16),
    Name(Vec<u16>),
}

impl ResourceKey {
    fn from_info(field: usize) -> Result<Self, NTSTATUS> {
        let value = usize::from_le_bytes(filter_field(field)?);
        if value < 0x10000 {
            return Ok(Self::Id(value as u16));
        }
        // Resource name lengths on disk are USHORTs. Guest search keys are
        // NUL-terminated UTF-16, including when the address is odd.
        let name = nul_terminated::<2>(value, 2 * 0x10000).ok_or(STATUS_ACCESS_VIOLATION)?;
        Ok(Self::Name(wide(&name)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Directory,
    Data,
}

// IMAGE_RESOURCE_DIRECTORY offsets (including the string offsets in its
// entries) are relative to the root of .rsrc.
struct Entries<'a> {
    tree: &'a GuestImage,
    named: usize,
    data: Vec<u8>,
}

impl<'a> Entries<'a> {
    fn at(tree: &'a GuestImage, offset: usize) -> Result<Self, NTSTATUS> {
        let header = read::<16>(address(tree, offset, 16)?)?;
        let named = u16::from_le_bytes([header[12], header[13]]) as usize;
        let ids = u16::from_le_bytes([header[14], header[15]]) as usize;
        let data = bytes(tree, offset + 16, (named + ids) * 8)?;
        Ok(Self { tree, named, data })
    }

    fn child(&self, item: &[u8], kind: Target) -> Result<Option<usize>, NTSTATUS> {
        let target = u32::from_le_bytes(item[4..8].try_into().unwrap());
        if (target & DIRECTORY != 0) != (kind == Target::Directory) {
            return Ok(None);
        }
        let offset = (target & !DIRECTORY) as usize;
        address(self.tree, offset, 16)?;
        Ok(Some(offset))
    }

    fn name(&self, field: u32) -> Result<(usize, usize), NTSTATUS> {
        if field & NAME_STRING == 0 {
            return Err(STATUS_RESOURCE_DATA_NOT_FOUND);
        }
        let at = (field & !NAME_STRING) as usize;
        let units = u16::from_le_bytes(read(address(self.tree, at, 2)?)?) as usize;
        address(self.tree, at, 2 + units * 2)?;
        Ok((at, units))
    }

    fn find(&self, key: &ResourceKey, kind: Target) -> Result<Option<usize>, NTSTATUS> {
        let (mut lo, mut hi) = match key {
            ResourceKey::Id(_) => (self.named, self.data.len() / 8),
            ResourceKey::Name(_) => (0, self.named),
        };
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let item = &self.data[mid * 8..mid * 8 + 8];
            let field = u32::from_le_bytes(item[..4].try_into().unwrap());
            let order = match key {
                ResourceKey::Id(id) if field <= u16::MAX as u32 => (field as u16).cmp(id),
                ResourceKey::Name(name) => {
                    let (at, units) = self.name(field)?;
                    let stored = bytes(self.tree, at + 2, units * 2)?;
                    wide(&stored).cmp(name)
                }
                _ => return Err(STATUS_RESOURCE_DATA_NOT_FOUND),
            };
            match order {
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
                Ordering::Equal => return self.child(item, kind),
            }
        }
        Ok(None)
    }

    fn language(&self, lcid: u32, kind: Target) -> Result<usize, NTSTATUS> {
        for lang in resource_language_order(lcid) {
            if let Some(offset) = self.find(&ResourceKey::Id(lang), kind)? {
                return Ok(offset);
            }
        }
        if lcid & 0x03ff == 0 {
            for item in self.data.chunks_exact(8) {
                if let Some(offset) = self.child(item, kind)? {
                    return Ok(offset);
                }
            }
        }
        Err(STATUS_RESOURCE_LANG_NOT_FOUND)
    }
}

fn find_directory(tree: &GuestImage, info: usize, level: u32) -> Result<usize, NTSTATUS> {
    find_entry(tree, info, level, Target::Directory)
}

fn find_entry(
    tree: &GuestImage,
    info: usize,
    level: u32,
    target: Target,
) -> Result<usize, NTSTATUS> {
    // LDR_RESOURCE_INFO on Win64 has two ULONG_PTRs followed by a ULONG.
    // Only read the components requested by the caller.
    let field = |offset| info.checked_add(offset).ok_or(STATUS_ACCESS_VIOLATION);
    let mut offset = 0;
    if level > 0 {
        offset = Entries::at(tree, offset)?
            .find(
                &ResourceKey::from_info(info)?,
                if level == 1 {
                    target
                } else {
                    Target::Directory
                },
            )?
            .ok_or(STATUS_RESOURCE_TYPE_NOT_FOUND)?;
    }
    if level > 1 {
        offset = Entries::at(tree, offset)?
            .find(
                &ResourceKey::from_info(field(8)?)?,
                if level == 2 {
                    target
                } else {
                    Target::Directory
                },
            )?
            .ok_or(STATUS_RESOURCE_NAME_NOT_FOUND)?;
    }
    if level > 3 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if level == 3 {
        let lcid = u32::from_le_bytes(filter_field(field(16)?)?);
        offset = Entries::at(tree, offset)?.language(lcid, target)?;
    }
    let result = address(tree, offset, 16)?;
    read::<16>(result)?;
    Ok(result)
}

/// A bounded view of the resource tree. Keep this view alive over all
/// metadata reads and payload copies so that a concurrent FreeLibrary cannot
/// unmap a tagged data file between validation and the caller's last read.
pub(crate) struct ResourceImage {
    image: GuestImage,
    tree: GuestImage,
    _guard: Option<Arc<dyn Send + Sync>>,
}

impl ResourceImage {
    pub(crate) fn open(module: HMODULE) -> Result<Self, NTSTATUS> {
        Self::open_optional(module)?.ok_or(STATUS_RESOURCE_DATA_NOT_FOUND)
    }

    /// A well-formed image without resources is an ordinary file for
    /// GetFileMUIInfo. Keep this case distinct from malformed data and
    /// invalid or stale module handles.
    pub(crate) fn open_optional(module: HMODULE) -> Result<Option<Self>, NTSTATUS> {
        let loader = crate::try_loader().ok_or(STATUS_RESOURCE_DATA_NOT_FOUND)?;
        let handle = if module.is_null() {
            loader
                .get_module_handle(None)
                .ok_or(STATUS_RESOURCE_DATA_NOT_FOUND)?
        } else {
            module as usize
        };
        let (base, size, guard) = if handle & 3 != 0 {
            let (base, size, mapping) = loader
                .datafile_mapping(handle)
                .ok_or(STATUS_RESOURCE_DATA_NOT_FOUND)?;
            // Both data-file tags use virtual section RVAs in this loader.
            (base, size, Some(mapping))
        } else if let Some((size, _)) = loader.module_image_info(handle) {
            (handle, size as usize, None)
        } else {
            let (size, guard) = super::alternate_resources::pin(handle)
                .ok_or(STATUS_RESOURCE_DATA_NOT_FOUND)?;
            (handle, size, Some(guard))
        };
        Self::from_mapping(GuestImage { base, size }, guard)
    }

    fn from_mapping(
        image: GuestImage,
        guard: Option<Arc<dyn Send + Sync>>,
    ) -> Result<Option<Self>, NTSTATUS> {
        let resource_error = |status| match status {
            STATUS_INVALID_IMAGE_FORMAT => STATUS_RESOURCE_DATA_NOT_FOUND,
            _ => status,
        };
        let headers = image.headers().map_err(resource_error)?;
        let Some(tree) = headers.directory(2).map_err(resource_error)? else {
            return Ok(None);
        };
        let image = headers.image;
        address(&tree, 0, 16)?;
        if inaccessible(tree.base, tree.size, false).is_some() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        Ok(Some(Self {
            image,
            tree,
            _guard: guard,
        }))
    }

    pub(crate) fn bounds(&self) -> (usize, usize, usize, usize) {
        (
            self.image.base,
            self.image.size,
            self.tree.base,
            self.tree.size,
        )
    }

    /// Resolve all three levels to an absolute IMAGE_RESOURCE_DATA_ENTRY
    /// address (HRSRC). Win32 callers normalize their names before lookup.
    pub(crate) fn find_resource(
        &self,
        ty: &ResourceKey,
        name: &ResourceKey,
        lang: u16,
    ) -> Result<usize, NTSTATUS> {
        let type_dir = Entries::at(&self.tree, 0)?
            .find(ty, Target::Directory)?
            .ok_or(STATUS_RESOURCE_TYPE_NOT_FOUND)?;
        let name_dir = Entries::at(&self.tree, type_dir)?
            .find(name, Target::Directory)?
            .ok_or(STATUS_RESOURCE_NAME_NOT_FOUND)?;
        let leaf = Entries::at(&self.tree, name_dir)?.language(u32::from(lang), Target::Data)?;
        address(&self.tree, leaf, 16)
    }

    /// IMAGE_RESOURCE_DATA_ENTRY itself must fit in the resource directory.
    /// Its data RVA is relative to the entire image.
    pub(crate) fn payload(&self, entry: usize) -> Result<(usize, usize), NTSTATUS> {
        let offset = entry
            .checked_sub(self.tree.base)
            .ok_or(STATUS_RESOURCE_DATA_NOT_FOUND)?;
        let data = read::<16>(address(&self.tree, offset, 16)?)?;
        let rva = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
        let length = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        if rva == 0 {
            return Err(STATUS_RESOURCE_DATA_NOT_FOUND);
        }
        let start = address(&self.image, rva, length.max(1))?;
        if inaccessible(start, length.max(1), false).is_some() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        Ok((start, length))
    }
}

pub unsafe extern "win64" fn LdrFindResourceDirectory_U(
    module: HMODULE,
    info: *const c_void,
    level: u32,
    out: *mut *const c_void,
) -> NTSTATUS {
    if module.is_null() {
        return STATUS_RESOURCE_DATA_NOT_FOUND;
    }
    let image = match ResourceImage::open(module) {
        Ok(image) => image,
        Err(status) => return status,
    };
    match find_directory(&image.tree, info as usize, level) {
        Err(status) => status,
        Ok(_)
            if out.is_null() || inaccessible(out as usize, size_of::<usize>(), true).is_some() =>
        {
            STATUS_ACCESS_VIOLATION
        }
        Ok(directory) => {
            out.write_unaligned(directory as *const c_void);
            STATUS_SUCCESS
        }
    }
}

pub unsafe extern "win64" fn LdrFindResource_U(
    module: HMODULE,
    info: *const c_void,
    level: u32,
    out: *mut *const c_void,
) -> NTSTATUS {
    if module.is_null() {
        return STATUS_RESOURCE_DATA_NOT_FOUND;
    }
    let image = match ResourceImage::open(module) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let leaf = match find_entry(&image.tree, info as usize, level, Target::Data) {
        Ok(entry) => entry,
        Err(status) => return status,
    };
    super::registry::write(out.cast(), &leaf.to_le_bytes())
        .err()
        .unwrap_or(STATUS_SUCCESS)
}

pub unsafe extern "win64" fn LdrAccessResource(
    module: HMODULE,
    entry: *const c_void,
    data: *mut *mut c_void,
    size: *mut u32,
) -> NTSTATUS {
    if module.is_null() {
        return STATUS_RESOURCE_DATA_NOT_FOUND;
    }
    let image = match ResourceImage::open(module) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let (ptr, length) = match image.payload(entry as usize) {
        Ok(v) => v,
        Err(status) => return status,
    };
    if !size.is_null() && super::registry::writable(size.cast(), 4).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if !data.is_null() && super::registry::write(data.cast(), &ptr.to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if !size.is_null()
        && super::registry::write(size.cast(), &(length as u32).to_le_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

const STATUS_MESSAGE_NOT_FOUND: NTSTATUS = 0xc000_0109u32 as i32;

fn message_entry(data: GuestImage, id: u32) -> Result<usize, NTSTATUS> {
    let count = u32::from_le_bytes(read(address(&data, 0, 4)?)?) as usize;
    let header_len = 4 + count * 12;
    address(&data, 0, header_len)?;
    for i in 0..count {
        let block = read::<12>(address(&data, 4 + i * 12, 12)?)?;
        let low = u32::from_le_bytes(block[..4].try_into().unwrap());
        let high = u32::from_le_bytes(block[4..8].try_into().unwrap());
        if !(low..=high).contains(&id) {
            continue;
        }
        let mut offset = u32::from_le_bytes(block[8..12].try_into().unwrap()) as usize;
        if offset < header_len || (id - low) as usize >= data.size.saturating_sub(offset) / 4 {
            return Err(STATUS_RESOURCE_DATA_NOT_FOUND);
        }
        for current in low..=id {
            let start = address(&data, offset, 4)?;
            let len = u16::from_le_bytes(read(start)?) as usize;
            if len < 4 {
                return Err(STATUS_RESOURCE_DATA_NOT_FOUND);
            }
            address(&data, offset, len)?;
            if current == id {
                return Ok(start);
            }
            offset += len;
        }
    }
    Err(STATUS_MESSAGE_NOT_FOUND)
}
pub unsafe extern "win64" fn RtlFindMessage(
    module: HMODULE,
    resource_type: u32,
    language: u32,
    id: u32,
    output: *mut *const c_void,
) -> NTSTATUS {
    if module.is_null() {
        return STATUS_RESOURCE_DATA_NOT_FOUND;
    }
    let image = match ResourceImage::open(module) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let info = [resource_type as usize, 1, language as usize];
    let result = find_entry(&image.tree, info.as_ptr() as usize, 3, Target::Data)
        .and_then(|entry| image.payload(entry))
        .and_then(|(base, size)| message_entry(GuestImage { base, size }, id));
    match result {
        Err(status) => status,
        Ok(entry) => super::registry::write(output.cast(), &entry.to_le_bytes())
            .err()
            .unwrap_or(STATUS_SUCCESS),
    }
}

// LdrEnumResources is a stub in Wine 12.0-rc2. The calling convention and
// LDR_ENUM_RESOURCE_ENTRY layout follow PHNT's ntldr.h. Count and filter
// semantics were checked against the public ReactOS ntdll API tests.
// Implemented independently on the same bounded reader used for lookup.
#[repr(C)]
struct ResourceRecord {
    path: [usize; 3],
    data: usize,
    size: u32,
    reserved: u32,
}

const _: () = assert!(size_of::<ResourceRecord>() == 40);

enum RecordTarget {
    Branch(Rc<RecordList>),
    Data(usize, u32),
}

#[derive(Default)]
struct RecordList {
    count: u32,
    items: Vec<(usize, RecordTarget)>,
}

impl RecordList {
    // The caller validates the entire destination span before the first
    // write. Never borrow a typed slice of potentially unaligned memory.
    unsafe fn write(
        &self,
        mut path: [usize; 3],
        depth: usize,
        out: *mut ResourceRecord,
        capacity: usize,
    ) -> usize {
        let mut used = 0;
        for &(key, ref target) in &self.items {
            if used == capacity {
                break;
            }
            path[depth] = key;
            match target {
                RecordTarget::Branch(child) => {
                    used += child.write(path, depth + 1, out.add(used), capacity - used);
                }
                RecordTarget::Data(data, size) => {
                    out.add(used).write_unaligned(ResourceRecord {
                        path,
                        data: *data,
                        size: *size,
                        reserved: 0,
                    });
                    used += 1;
                }
            }
        }
        used
    }
}

struct ResourceQuery<'a> {
    image: &'a ResourceImage,
    filter: [Option<ResourceKey>; 3],
    directories: HashMap<(usize, usize), Rc<RecordList>>,
    names: HashMap<usize, [bool; 2]>,
    remaining: usize,
}

impl<'a> ResourceQuery<'a> {
    fn new(image: &'a ResourceImage, info: usize, level: u32) -> Result<Self, NTSTATUS> {
        let mut filter = [None, None, None];
        // Only type, name and LANGID select entries. A larger count must
        // not read beyond the language field or change the search depth.
        for (index, field) in filter.iter_mut().take(level as usize).enumerate() {
            let at = info
                .checked_add(index * size_of::<usize>())
                .ok_or(STATUS_ACCESS_VIOLATION)?;
            *field = Some(if index == 2 {
                ResourceKey::Id(u16::from_le_bytes(filter_field(at)?))
            } else {
                ResourceKey::from_info(at)?
            });
        }
        Ok(Self {
            image,
            filter,
            directories: HashMap::new(),
            names: HashMap::new(),
            remaining: image.tree.size,
        })
    }

    fn selected(
        &mut self,
        dir: &Entries,
        depth: usize,
        index: usize,
        item: &[u8],
    ) -> Result<Option<usize>, NTSTATUS> {
        let field = u32::from_le_bytes(item[..4].try_into().unwrap());
        let filter = self.filter[depth].as_ref();
        if index >= dir.named {
            let id = u16::try_from(field).map_err(|_| STATUS_RESOURCE_DATA_NOT_FOUND)?;
            return Ok(filter
                .is_none_or(|f| *f == ResourceKey::Id(id))
                .then_some(id as usize));
        }
        let (at, units) = dir.name(field)?;
        if let Some(filter) = filter {
            let ResourceKey::Name(name) = filter else {
                return Ok(None);
            };
            if name.len() != units {
                return Ok(None);
            }
            // A shared string offset must not make us read and compare the
            // same long string for each type or name referring to it.
            if !self.names.contains_key(&at) {
                self.remaining = self
                    .remaining
                    .checked_sub(2 + units * 2)
                    .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
                let key = ResourceKey::Name(wide(&bytes(dir.tree, at + 2, units * 2)?));
                let matches = [0, 1].map(|i| self.filter[i].as_ref() == Some(&key));
                self.names.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
                self.names.insert(at, matches);
            }
            if !self.names[&at][depth] {
                return Ok(None);
            }
        }
        // Return the original guest length-prefixed directory string.
        Ok(Some(dir.tree.base + at))
    }

    fn scan(&mut self, depth: usize, offset: usize) -> Result<Rc<RecordList>, NTSTATUS> {
        // Several type/name entries may share a subtree. Count those
        // logical paths separately without expanding the tree in memory.
        if let Some(known) = self.directories.get(&(depth, offset)) {
            return Ok(Rc::clone(known));
        }
        let dir = Entries::at(&self.image.tree, offset)?;
        self.remaining = self
            .remaining
            .checked_sub(16 + dir.data.len())
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        if depth == 2 && dir.named != 0 {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        let mut list = RecordList::default();
        for (index, item) in dir.data.chunks_exact(8).enumerate() {
            let Some(key) = self.selected(&dir, depth, index, item)? else {
                continue;
            };
            let kind = if depth == 2 {
                Target::Data
            } else {
                Target::Directory
            };
            let next = dir.child(item, kind)?.ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
            let (count, target) = if kind == Target::Data {
                let entry = address(&self.image.tree, next, 16)?;
                let (data, size) = self.image.payload(entry)?;
                (1, RecordTarget::Data(data, size as u32))
            } else {
                let branch = self.scan(depth + 1, next)?;
                if branch.count == 0 {
                    continue;
                }
                (branch.count, RecordTarget::Branch(branch))
            };
            list.count = list
                .count
                .checked_add(count)
                .ok_or(STATUS_INTEGER_OVERFLOW)?;
            list.items.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
            list.items.push((key, target));
        }
        let list = Rc::new(list);
        self.directories
            .try_reserve(1)
            .map_err(|_| STATUS_NO_MEMORY)?;
        self.directories.insert((depth, offset), Rc::clone(&list));
        Ok(list)
    }
}

unsafe fn enumerate_resources(
    image: &ResourceImage,
    info: usize,
    level: u32,
    count: *mut u32,
    capacity: u32,
    output: *mut c_void,
) -> Result<(), NTSTATUS> {
    let mut query = ResourceQuery::new(image, info, level)?;
    let list = query.scan(0, 0).map_err(|status| match status {
        STATUS_RESOURCE_DATA_NOT_FOUND => STATUS_INVALID_IMAGE_FORMAT,
        _ => status,
    })?;
    let take = if output.is_null() {
        0
    } else {
        capacity.min(list.count)
    };
    if take != 0 {
        let bytes = (take as usize)
            .checked_mul(size_of::<ResourceRecord>())
            .ok_or(STATUS_INTEGER_OVERFLOW)?;
        if inaccessible(output as usize, bytes, true).is_some() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        list.write([0; 3], 0, output.cast(), take as usize);
    }
    count.write_unaligned(list.count);
    if take < list.count {
        Err(STATUS_INFO_LENGTH_MISMATCH)
    } else {
        Ok(())
    }
}

pub unsafe extern "win64" fn LdrEnumResources(
    module: HMODULE,
    info: *const usize,
    level: u32,
    count: *mut u32,
    output: *mut c_void,
) -> NTSTATUS {
    if count.is_null() || inaccessible(count as usize, size_of::<u32>(), true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    let capacity = count.read_unaligned();
    count.write_unaligned(0);
    if module.is_null() {
        return STATUS_RESOURCE_DATA_NOT_FOUND;
    }
    let image = match ResourceImage::open(module) {
        Ok(image) => image,
        Err(status) => return status,
    };
    match enumerate_resources(&image, info as usize, level, count, capacity, output) {
        Ok(()) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_directory_has_the_win64_signature_and_address() {
        let entry: unsafe extern "win64" fn(
            HMODULE,
            *const c_void,
            u32,
            *mut *const c_void,
        ) -> NTSTATUS = LdrFindResourceDirectory_U;
        assert_eq!(
            crate::lookup("ntdll.dll", "LdrFindResourceDirectory_U"),
            Some(entry as *const ())
        );
        let enumerate: unsafe extern "win64" fn(
            HMODULE,
            *const usize,
            u32,
            *mut u32,
            *mut c_void,
        ) -> NTSTATUS = LdrEnumResources;
        assert_eq!(
            crate::lookup("ntdll.dll", "LdrEnumResources"),
            Some(enumerate as *const ())
        );
    }

    fn put(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn directory(data: &mut [u8], offset: usize, named: u16, entries: &[(u32, u32)]) {
        let ids = entries.len() as u16 - named;
        put(data, offset + 12, u32::from(named) | u32::from(ids) << 16);
        for (i, &(key, target)) in entries.iter().enumerate() {
            put(data, offset + 16 + i * 8, key);
            put(data, offset + 20 + i * 8, target);
        }
    }

    #[test]
    fn resource_tree_obeys_component_depth_case_and_language_fallback() {
        let mut raw = [0u8; 513];
        let data = &mut raw[1..];
        let base = data.as_mut_ptr() as usize;
        let tree = GuestImage {
            base,
            size: data.len(),
        };
        directory(
            data,
            0,
            1,
            &[
                (NAME_STRING | 0x31, DIRECTORY | 0x41),
                (10, DIRECTORY | 0x41),
                (24, DIRECTORY | 0x61),
            ],
        );
        data[0x31..0x39].copy_from_slice(&[3, 0, b'A', 0, b'b', 0, b'c', 0]);
        directory(data, 0x41, 0, &[(1, DIRECTORY | 0x81)]);
        directory(
            data,
            0x81,
            0,
            &[
                (9, DIRECTORY | 0xb1),
                (0x409, 0x181), // Data leaf should be skipped.
                (0x411, DIRECTORY | 0xd1),
            ],
        );
        assert_eq!(find_directory(&tree, 0, 0), Ok(base));
        assert_eq!(find_directory(&tree, 0, 1), Err(STATUS_ACCESS_VIOLATION));

        let mut request = [0u8; 22];
        let info = request.as_mut_ptr() as usize + 1;
        let set = |at: usize, value: u32| unsafe {
            ((info + at) as *mut u32).write_unaligned(value);
        };
        set(0, 10);
        set(8, 1);
        set(16, 0x411);
        assert_eq!(find_directory(&tree, info, 1), Ok(base + 0x41));
        assert_eq!(find_directory(&tree, info, 2), Ok(base + 0x81));
        assert_eq!(find_directory(&tree, info, 3), Ok(base + 0xd1));
        assert_eq!(
            find_directory(&tree, info, 4),
            Err(STATUS_INVALID_PARAMETER)
        );
        set(16, 0x409);
        assert_eq!(find_directory(&tree, info, 3), Ok(base + 0xb1));
        set(16, 0x407);
        assert_eq!(
            find_directory(&tree, info, 3),
            Err(STATUS_RESOURCE_LANG_NOT_FOUND)
        );
        set(16, 0);
        assert_eq!(find_directory(&tree, info, 3), Ok(base + 0xb1));
        set(8, 2);
        assert_eq!(
            find_directory(&tree, info, 2),
            Err(STATUS_RESOURCE_NAME_NOT_FOUND)
        );
        set(0, 24);
        assert_eq!(find_directory(&tree, info, 1), Ok(base + 0x61));
        set(0, 12);
        assert_eq!(
            find_directory(&tree, info, 1),
            Err(STATUS_RESOURCE_TYPE_NOT_FOUND)
        );

        let mut key = [0u8; 9];
        key[1..].copy_from_slice(&[b'A', 0, b'b', 0, b'c', 0, 0, 0]);
        unsafe { (info as *mut usize).write_unaligned(key.as_ptr().add(1) as usize) };
        assert_eq!(find_directory(&tree, info, 1), Ok(base + 0x41));
        let lower = [0, b'a', 0, b'b', 0, b'c', 0, 0, 0];
        unsafe { (info as *mut usize).write_unaligned(lower.as_ptr().add(1) as usize) };
        assert_eq!(
            find_directory(&tree, info, 1),
            Err(STATUS_RESOURCE_TYPE_NOT_FOUND)
        );
    }

    #[test]
    fn resource_data_entries_use_image_rvas_and_bounded_payloads() {
        let mut storage = [0u8; 1025];
        let base = storage.as_mut_ptr() as usize + 1;
        let view = ResourceImage {
            image: GuestImage { base, size: 1024 },
            tree: GuestImage {
                base: base + 0x100,
                size: 256,
            },
            _guard: None,
        };
        let tree = &mut storage[257..513];
        directory(
            tree,
            0,
            1,
            &[
                (NAME_STRING | 0xe1, DIRECTORY | 0x21),
                (10, DIRECTORY | 0x21),
            ],
        );
        tree[0xe1..0xe9].copy_from_slice(&[3, 0, b'A', 0, b'b', 0, b'c', 0]);
        directory(tree, 0x21, 0, &[(11, DIRECTORY | 0x41)]);
        directory(tree, 0x41, 0, &[(0x409, 0x81), (0x411, 0x91)]);
        put(tree, 0x81, 0x300);
        put(tree, 0x85, 4);
        put(tree, 0x91, 0x3ff);
        put(tree, 0x95, 1);
        let ty = ResourceKey::Id(10);
        let named = ResourceKey::Name("Abc".encode_utf16().collect());
        let item = ResourceKey::Id(11);
        assert_eq!(view.bounds(), (base, 1024, base + 0x100, 256));
        let entry = view.find_resource(&ty, &item, 0x409).unwrap();
        assert_eq!(entry, base + 0x181);
        assert_eq!(view.payload(entry), Ok((base + 0x300, 4)));
        let other = view.find_resource(&named, &item, 0x411).unwrap();
        assert_eq!(view.payload(other), Ok((base + 0x3ff, 1)));
        assert_eq!(
            view.find_resource(&ty, &item, 0x407),
            Err(STATUS_RESOURCE_LANG_NOT_FOUND)
        );
        assert_eq!(
            view.find_resource(&item, &ty, 0),
            Err(STATUS_RESOURCE_TYPE_NOT_FOUND)
        );
        assert_eq!(
            view.find_resource(&ty, &ty, 0),
            Err(STATUS_RESOURCE_NAME_NOT_FOUND)
        );
        for offset in [0xff, 0x1f1, 0x300] {
            assert_eq!(
                view.payload(base + offset),
                Err(STATUS_RESOURCE_DATA_NOT_FOUND)
            );
        }
        put(tree, 0x81, 0x3ff);
        put(tree, 0x85, 0);
        assert_eq!(view.payload(entry), Ok((base + 0x3ff, 0)));
        for (rva, length) in [
            (0, 1),
            (0x3ff, 2),
            (0x400, 0),
            (0x400, 1),
            (0x100, u32::MAX),
        ] {
            put(tree, 0x81, rva);
            put(tree, 0x85, length);
            assert_eq!(view.payload(entry), Err(STATUS_RESOURCE_DATA_NOT_FOUND));
        }
    }

    #[test]
    fn enumeration_returns_counted_names_image_data_and_complete_records_only() {
        let mut raw = [0u8; 514];
        let data = &mut raw[1..513];
        let base = data.as_mut_ptr() as usize;
        let image = ResourceImage {
            image: GuestImage { base, size: 512 },
            tree: GuestImage { base, size: 256 },
            _guard: None,
        };
        directory(
            data,
            0,
            0,
            &[(10, DIRECTORY | 0x20), (12, DIRECTORY | 0x20)],
        );
        directory(
            data,
            0x20,
            1,
            &[
                (NAME_STRING | 0xc1, DIRECTORY | 0x40),
                (11, DIRECTORY | 0x60),
            ],
        );
        data[0xc1..0xc7].copy_from_slice(&[2, 0, b'A', 0, b'B', 0]);
        directory(data, 0x40, 0, &[(0x409, 0x80)]);
        // Enumeration preserves physical order even for unsorted languages.
        directory(data, 0x60, 0, &[(0x411, 0x90), (0x409, 0xa0)]);
        for (i, entry) in [0x80, 0x90, 0xa0].into_iter().enumerate() {
            put(data, entry, 0x100 + i as u32 * 5);
            put(data, entry + 4, i as u32 + 2);
        }

        let mut output = [0x55u8; 242];
        let mut size = [0x55u8; 6];
        let mut input = [0u8; 25];
        unsafe {
            let out = output.as_mut_ptr().add(1);
            let count = size.as_mut_ptr().add(1).cast::<u32>();
            let info = input.as_mut_ptr().add(1).cast::<usize>();
            let record = |index: usize| out.cast::<ResourceRecord>().add(index).read_unaligned();
            let list = |depth, cap| {
                enumerate_resources(&image, info as usize, depth, count, cap, out.cast())
            };
            assert_eq!(
                enumerate_resources(&image, 0, 0, count, 6, std::ptr::null_mut()),
                Err(STATUS_INFO_LENGTH_MISMATCH)
            );
            assert_eq!(count.read_unaligned(), 6);
            assert_eq!(list(0, 1), Err(STATUS_INFO_LENGTH_MISMATCH));
            assert_eq!(count.read_unaligned(), 6);
            assert_eq!(record(0).path, [10, base + 0xc1, 0x409]);
            assert_eq!(record(0).data, base + 0x100);
            assert_eq!(record(0).size, 2);
            assert_eq!(record(0).reserved, 0);
            assert!(output[41..].iter().all(|&b| b == 0x55));
            assert_eq!(list(0, u32::MAX), Ok(()));
            assert_eq!(record(4).path, [12, 11, 0x411]);
            assert_eq!(record(5).path, [12, 11, 0x409]);
            assert_eq!(record(5).data, base + 0x10a);
            info.write_unaligned(12);
            info.add(1).write_unaligned(11);
            info.add(2).write_unaligned(0x409);
            for (depth, expected) in [(1, 3), (2, 2), (3, 1), (99, 1)] {
                assert_eq!(list(depth, expected), Ok(()));
                assert_eq!(count.read_unaligned(), expected);
            }
            assert_eq!(record(0).path, [12, 11, 0x409]);
            info.add(2).write_unaligned(0x407);
            assert_eq!(list(3, 0), Ok(()));
            assert_eq!(count.read_unaligned(), 0);
            let wanted = [0u8, b'A', 0, b'B', 0, 0, 0];
            info.add(1).write_unaligned(wanted.as_ptr().add(1) as usize);
            assert_eq!(list(2, 1), Ok(()));
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(record(0).path, [12, base + 0xc1, 0x409]);
            assert_eq!([output[0], output[241], size[0], size[5]], [0x55; 4]);

            let saved = output;
            for (at, bad) in [
                (20, 0x20),
                (0x30, NAME_STRING | 0xff),
                (0x54, DIRECTORY | 0x80),
                (0x80, 0x1ff),
            ] {
                let old = u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
                put(data, at, bad);
                assert_eq!(list(0, 6), Err(STATUS_INVALID_IMAGE_FORMAT));
                assert_eq!(output, saved);
                put(data, at, old);
            }
            let null = std::ptr::null_mut();
            assert_eq!(
                LdrEnumResources(null, info, 1, count, out.cast()),
                STATUS_RESOURCE_DATA_NOT_FOUND
            );
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(
                LdrEnumResources(null, info, 1, null.cast(), out.cast()),
                STATUS_ACCESS_VIOLATION
            );
        }
    }

    #[test]
    fn repeated_subtrees_cannot_overflow_the_logical_resource_count() {
        // Three short tables describe 2^32 paths. Detection must not
        // allocate or iterate once for each logical leaf.
        let mut data = vec![0u8; 16 * 4 + (2048 + 2048 + 1024) * 8];
        let mut header = 0;
        for count in [2048, 2048, 1024] {
            let next = header + 16 + count * 8;
            let target = if count == 1024 {
                next as u32
            } else {
                DIRECTORY | next as u32
            };
            put(&mut data, header + 12, (count as u32) << 16);
            for i in 0..count {
                put(&mut data, header + 16 + i * 8, i as u32);
                put(&mut data, header + 20 + i * 8, target);
            }
            header = next;
        }
        put(&mut data, header, 42);
        put(&mut data, header + 4, 1);
        let base = data.as_ptr() as usize;
        let size = data.len();
        let image = ResourceImage {
            image: GuestImage { base, size },
            tree: GuestImage { base, size },
            _guard: None,
        };
        let mut query = ResourceQuery::new(&image, 0, 0).unwrap();
        assert!(matches!(query.scan(0, 0), Err(STATUS_INTEGER_OVERFLOW)));
        assert_eq!(query.directories.len(), 2);
    }

    #[test]
    fn only_a_missing_resource_slot_is_an_ordinary_image() {
        for (magic, table) in [(0x10b, 96), (0x20b, 112)] {
            let mut raw = [0u8; 1025];
            let bytes = &mut raw[1..];
            let base = bytes.as_mut_ptr() as usize;
            let view = || ResourceImage::from_mapping(GuestImage { base, size: 1024 }, None);
            const NT: usize = 0x80;
            const OPT: usize = NT + 24;
            put(bytes, 0, 0x5a4d);
            put(bytes, 60, NT as u32);
            put(bytes, NT, 0x4550);
            put(bytes, NT + 20, 240);
            put(bytes, OPT, magic);
            put(bytes, OPT + 56, 1024);
            put(bytes, OPT + table - 4, 2);
            assert!(matches!(view(), Ok(None)));
            put(bytes, OPT + table - 4, 16);
            assert!(matches!(view(), Ok(None)));
            put(bytes, OPT + table + 16, 0x300);
            assert!(view().is_err());
            put(bytes, OPT + table + 20, 15);
            assert!(view().is_err());
            put(bytes, OPT + table + 20, 256);
            assert_eq!(
                view().unwrap().unwrap().bounds(),
                (base, 1024, base + 0x300, 256)
            );
            put(bytes, OPT + table + 20, 257);
            assert!(view().is_err());
            put(bytes, OPT + table + 16, 0);
            put(bytes, NT + 20, (table + 23) as u32);
            assert!(view().is_err());
            put(bytes, NT + 20, 240);
            put(bytes, NT, 0);
            assert!(view().is_err());
        }
    }

    #[test]
    fn malformed_directory_never_yields_out_of_image_pointers() {
        let mut raw = [0u8; 48];
        let tree = GuestImage {
            base: raw.as_mut_ptr() as usize,
            size: raw.len(),
        };
        let id = 7usize;
        let info = &id as *const _ as usize;
        for target in [DIRECTORY | 33, u32::MAX] {
            directory(&mut raw, 0, 0, &[(7, target)]);
            assert_eq!(
                find_directory(&tree, info, 1),
                Err(STATUS_RESOURCE_DATA_NOT_FOUND)
            );
        }
        directory(&mut raw, 0, 0, &[(7, 24)]);
        assert_eq!(
            find_directory(&tree, info, 1),
            Err(STATUS_RESOURCE_TYPE_NOT_FOUND)
        );
        put(&mut raw, 12, u32::MAX);
        assert_eq!(
            find_directory(&tree, info, 1),
            Err(STATUS_RESOURCE_DATA_NOT_FOUND)
        );
        let short = GuestImage {
            base: tree.base,
            size: 15,
        };
        assert_eq!(
            find_directory(&short, 0, 0),
            Err(STATUS_RESOURCE_DATA_NOT_FOUND)
        );
    }
    #[test]
    fn message_table_checks_the_whole_selected_entry_and_its_predecessors() {
        let mut table = [0u8; 36];
        put(&mut table, 0, 1);
        put(&mut table, 4, 100);
        put(&mut table, 8, 101);
        put(&mut table, 12, 17);
        put(&mut table, 17, 0x10008);
        put(&mut table, 25, 11);
        let base = table.as_ptr() as usize;
        let probe = |id| message_entry(GuestImage { base, size: 36 }, id);
        assert_eq!(probe(100), Ok(base + 17));
        assert_eq!(probe(101), Ok(base + 25));
        assert_eq!(probe(102), Err(STATUS_MESSAGE_NOT_FOUND));
        table[25] = 12;
        assert_eq!(probe(101), Err(STATUS_RESOURCE_DATA_NOT_FOUND));
        table[17] = 0;
        assert_eq!(probe(100), Err(STATUS_RESOURCE_DATA_NOT_FOUND));
        put(&mut table, 0, u32::MAX);
        assert_eq!(probe(100), Err(STATUS_RESOURCE_DATA_NOT_FOUND));
    }
}
