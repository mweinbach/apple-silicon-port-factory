//! Type-library files, PE resources and NE resources (plain or SZDD).
//! Adapted to Rust from Wine 12.0-rc2, dlls/oleaut32/{hash.c,typelib.c,typelib.h}
//! dlls/ntdll/resource.c and include/{oaidl.idl,oleauto.h,winnt.h,wine/winbase16.h}.
//! Copyright 1995 Thomas Sandford, 1996 Martin von Loewis, 2003 Alexandre Julliard,
//! 1999 Corel Corporation,
//! 2001-2003 Jon Griffiths, 1997 Marcus Meissner, 1999 Rein Klazes,
//! 2000 Francois Jacques, 2001 Huw D M Davies for CodeWeavers,
//! 2004 Alastair Bridgewater, 2005 Robert Shearman for CodeWeavers,
//! 2013 Andrew Eikum for CodeWeavers, and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::{file, lz};
use std::sync::LazyLock;

// A path ending in "\number" selects that TYPELIB resource in a PE or NE image.
// Keep the selector in the registered path so subsequent loads choose the
// same resource and omit it when deriving the help directory.
pub(super) fn split_resource(path: &str) -> (&str, Option<u16>) {
    if let Some((file, tail)) = path.rsplit_once('\\') {
        if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(index) = tail.parse() {
                return (file, Some(index));
            }
        }
    }
    (path, None)
}

// A type library embedded in a DLL is data. Do not load or run that DLL.
// Resolve the named TYPELIB, integer resource ID, and language under the PE
// resource directory. Limit every RVA to its file-backed section.
pub(super) fn pe_typelib(bytes: &[u8], resource: u16) -> Option<&[u8]> {
    // Same neutral-language request as FindResourceW. Resource selection
    // follows the runtime's current thread and process UI preferences.
    pe_typelib_by_language(bytes, resource, &crate::ntdll::resource_language_order(0))
}

pub(super) fn pe_typelib_by_language<'a>(
    bytes: &'a [u8],
    resource: u16,
    order: &[u16],
) -> Option<&'a [u8]> {
    let pe = dword(bytes, 0x3c)? as usize;
    if dword(bytes, pe)? != 0x4550 {
        return None;
    }
    let count = word(bytes, pe + 6)? as usize;
    let optional_size = word(bytes, pe + 20)? as usize;
    let optional = slice(bytes, pe + 24, optional_size)?;
    let dirs = match word(optional, 0)? {
        0x10b => 96,
        0x20b => 112,
        _ => return None,
    };
    if dword(optional, dirs - 4)? < 3 {
        return None;
    }
    let sections = slice(bytes, pe + 24 + optional_size, count * 40)?;
    let rva_slice = |rva: u32, size: u32| {
        for section in sections.chunks_exact(40) {
            let Some(delta) = rva.checked_sub(dword(section, 12)?) else {
                continue;
            };
            if delta.checked_add(size)? <= dword(section, 16)? {
                let offset = dword(section, 20)?.checked_add(delta)?;
                return slice(bytes, offset as usize, size as usize);
            }
        }
        None
    };
    let root = rva_slice(dword(optional, dirs + 16)?, dword(optional, dirs + 20)?)?;
    let entries = |offset: u32| {
        let base = offset as usize;
        let n = word(root, base + 12)? as usize + word(root, base + 14)? as usize;
        slice(root, base + 16, n * 8)
    };
    let subdir = |entry: &[u8]| dword(entry, 4)?.checked_sub(0x8000_0000);
    let type_dir = entries(0)?.chunks_exact(8).find_map(|entry| {
        let name = dword(entry, 0)?.checked_sub(0x8000_0000)? as usize;
        if word(root, name)? != 7 {
            return None;
        }
        for (idx, byte) in b"TYPELIB".iter().enumerate() {
            let c = word(root, name + 2 + idx * 2)?;
            if c > 127 || !(c as u8).eq_ignore_ascii_case(byte) {
                return None;
            }
        }
        subdir(entry)
    })?;
    let lang_dir = entries(type_dir)?.chunks_exact(8).find_map(|entry| {
        if dword(entry, 0)? == resource as u32 {
            subdir(entry)
        } else {
            None
        }
    })?;
    let languages = entries(lang_dir)?;
    // With a neutral request, the first leaf is the final fallback.
    let lang = order
        .iter()
        .find_map(|&id| {
            languages
                .chunks_exact(8)
                .find(|entry| dword(entry, 0) == Some(u32::from(id)))
        })
        .or_else(|| languages.get(..8))?;
    let leaf = dword(lang, 4)? as usize;
    let entry = slice(root, leaf, 16)?;
    rva_slice(dword(entry, 0)?, dword(entry, 4)?)
}

// NE resource identifiers with bit 15 set are ordinals. Named types use a
// Pascal string at an offset relative to the start of the resource table.
// IMAGE_OS2_HEADER offsets are relative to the NE header, while the resource
// locations themselves are in units of 2^shift from the start of the file.
pub(super) fn ne_typelib(bytes: &[u8], resource: u16) -> Option<&[u8]> {
    if !bytes.starts_with(b"MZ") || resource > 0x7fff {
        return None;
    }
    let ne = dword(bytes, 0x3c)? as usize;
    let header = slice(bytes, ne, 64)?;
    if ne < 64 || !header.starts_with(b"NE") {
        return None;
    }
    let first = word(header, 0x24)? as usize;
    let end = word(header, 0x26)? as usize;
    if first < header.len() {
        return None;
    }
    let table = slice(bytes, ne + first, end.checked_sub(first)?)?;
    let scale = 1u32.checked_shl(word(table, 0)? as u32)?;
    let mut cursor = 2;
    let mut found = None;
    loop {
        let type_id = word(table, cursor)?;
        if type_id == 0 {
            return found;
        }
        let count = word(table, cursor + 2)? as usize;
        let entries = slice(table, cursor + 8, count * 12)?;
        cursor += 8 + entries.len();
        if type_id & 0x8000 != 0 || found.is_some() {
            continue;
        }
        let name = type_id as usize;
        let len = *table.get(name)? as usize;
        if !slice(table, name + 1, len)?.eq_ignore_ascii_case(b"TYPELIB") {
            continue;
        }
        for entry in entries.chunks_exact(12) {
            if word(entry, 6)? == resource | 0x8000 {
                let offset = scale.checked_mul(word(entry, 0)? as u32)? as usize;
                let size = scale.checked_mul(word(entry, 2)? as u32)? as usize;
                if offset < ne + end || size < 4 {
                    return None;
                }
                found = Some(slice(bytes, offset, size)?);
                break;
            }
        }
    }
}

// The cache has no owning reference. Equal requests share the same COM
// identity only while clients still retain the ITypeLib or one of its views.
// Imported libraries keep their own acyclic ancestry and are not shared.
pub(super) type CacheKey = (Arc<str>, u16);
static CACHE: LazyLock<Mutex<HashMap<CacheKey, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) unsafe fn acquire(path: &str) -> Result<(String, *mut Lib), HRESULT> {
    let (filename, resource) = resolve(path)?;
    let key = (Arc::from(filename.to_lowercase()), resource.unwrap_or(1));
    let full = selected_path(&filename, resource);
    {
        let entries = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&address) = entries.get(&key) {
            let object = address as *mut Lib;
            ComObj::add_ref(object);
            return Ok((full, object));
        }
    }
    // Never hold this lock while reading the VFS or decoding the image.
    let mut image = decode(&filename, resource)?;
    image.origin = Some(Arc::from(full.as_str()));
    image.cache_key = Some(key.clone());
    let pending = ComObj::new(library_vtable(), image);
    let mut entries = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&address) = entries.get(&key) {
        let object = address as *mut Lib;
        ComObj::add_ref(object);
        drop(entries);
        // The losing candidate was never published.
        ComObj::release(pending);
        Ok((full, object))
    } else {
        entries.insert(key, pending as usize);
        Ok((full, pending))
    }
}

pub(super) unsafe extern "win64" fn release(this: *mut Lib) -> u32 {
    if this.is_null() {
        return 0;
    }
    let Some(key) = ComObj::inner(this).cache_key.as_ref() else {
        return ComObj::release(this);
    };
    let mut entries = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    // Every release of a cached library passes here, including releases
    // through ITypeInfo and ITypeComp. A cache hit cannot resurrect an
    // object while its final reference is being dropped.
    if ComObj::ref_count(this) == 1 {
        entries.remove(key);
        drop(entries);
        // Drop can release imports or unload DLLs and re-enter the loader.
        return ComObj::release(this);
    }
    ComObj::release(this)
}

fn selected_path(filename: &str, resource: Option<u16>) -> String {
    match resource {
        Some(index) => format!(r"{filename}\{index}"),
        None => filename.to_owned(),
    }
}

pub(super) fn read_library(path: &str) -> Result<(String, Library), HRESULT> {
    let (filename, resource) = resolve(path)?;
    let full = selected_path(&filename, resource);
    let mut image = decode(&filename, resource)?;
    image.origin = Some(Arc::from(full.as_str()));
    Ok((full, image))
}

fn resolve(path: &str) -> Result<(String, Option<u16>), HRESULT> {
    let (filename, resource) = split_resource(path);
    if filename.is_empty() || crate::path::device_name(filename).is_some() {
        return Err(TYPE_E_CANTLOADLIBRARY);
    }
    let mut found = vec![0u16; 32768];
    let len = unsafe {
        file::SearchPathW(
            null(),
            to_wide_z(filename).as_ptr(),
            null(),
            found.len() as u32,
            found.as_mut_ptr(),
            null_mut(),
        )
    } as usize;
    if len == 0 || len >= found.len() {
        return Err(TYPE_E_CANTLOADLIBRARY);
    }
    Ok((String::from_utf16_lossy(&found[..len]), resource))
}

fn decode(filename: &str, resource: Option<u16>) -> Result<Library, HRESULT> {
    let found = to_wide_z(filename);
    // Use the Win32 VFS even for files inside the application's mount.
    let handle = unsafe {
        file::CreateFileW(
            found.as_ptr(),
            0x8000_0000,
            1,
            null_mut(),
            3,
            file::FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(TYPE_E_CANTLOADLIBRARY);
    }
    let (raw, compressed) = read_image(handle)?;
    let index = resource.unwrap_or(1);
    let bytes = if compressed {
        // Wine only consults LZ32 when loading a legacy NE resource.
        ne_typelib(&raw, index).ok_or(TYPE_E_CANTLOADLIBRARY)?
    } else if raw.starts_with(b"MZ") {
        pe_typelib(&raw, index)
            .or_else(|| ne_typelib(&raw, index))
            .ok_or(TYPE_E_CANTLOADLIBRARY)?
    } else {
        &raw
    };
    if bytes.starts_with(b"SLTG") {
        sltg::parse(bytes)
    } else {
        msft::parse_msft(bytes)
    }
    .ok_or(TYPE_E_CANTLOADLIBRARY)
}

// LZInit transfers ownership of the raw file on success. Only one handle
// may be closed, including on a short read or allocation failure.
struct Input {
    raw: HANDLE,
    decoder: Option<i32>,
}

impl Drop for Input {
    fn drop(&mut self) {
        unsafe {
            if let Some(decoder) = self.decoder {
                lz::LZClose(decoder);
            } else {
                crate::kernel32::threads::CloseHandle(self.raw);
            }
        }
    }
}

impl Input {
    fn read_exact(&self, mut dst: &mut [u8]) -> Result<(), HRESULT> {
        while !dst.is_empty() {
            let n = if let Some(decoder) = self.decoder {
                unsafe { lz::LZRead(decoder, dst.as_mut_ptr(), dst.len() as i32) as usize }
            } else {
                let mut n = 0;
                if unsafe {
                    file::ReadFile(
                        self.raw,
                        dst.as_mut_ptr().cast(),
                        dst.len() as u32,
                        &mut n,
                        null_mut(),
                    )
                } == 0
                {
                    return Err(TYPE_E_CANTLOADLIBRARY);
                }
                n as usize
            };
            if n == 0 || n > dst.len() {
                return Err(TYPE_E_CANTLOADLIBRARY);
            }
            dst = &mut dst[n..];
        }
        Ok(())
    }
}

const MAX_IMAGE: usize = 256 * 1024 * 1024;

fn read_image(handle: HANDLE) -> Result<(Vec<u8>, bool), HRESULT> {
    let mut input = Input {
        raw: handle,
        decoder: None,
    };
    let mut size = 0;
    if unsafe { file::GetFileSizeEx(handle, &mut size) } == 0
        || !(4..=MAX_IMAGE as i64).contains(&size)
    {
        return Err(TYPE_E_CANTLOADLIBRARY);
    }
    let mut length = size as usize;
    let mut header = [0u8; 14];
    let mut prefix = header.len().min(length);
    input.read_exact(&mut header[..prefix])?;
    if &header[..8] == b"SZDD\x88\xf0\x27\x33" {
        length = u32::from_le_bytes(header[10..14].try_into().unwrap()) as usize;
        if header[8] != b'A' || !(64..=MAX_IMAGE).contains(&length) {
            return Err(TYPE_E_CANTLOADLIBRARY);
        }
        let raw = i32::try_from(handle as usize).map_err(|_| TYPE_E_CANTLOADLIBRARY)?;
        let decoder = unsafe { lz::LZInit(raw) };
        if decoder <= 0 || decoder == raw {
            return Err(TYPE_E_CANTLOADLIBRARY);
        }
        input.decoder = Some(decoder);
        prefix = 0;
    }
    let mut data = Vec::new();
    data.try_reserve_exact(length).map_err(|_| E_OUTOFMEMORY)?;
    data.extend_from_slice(&header[..prefix]);
    data.resize(length, 0);
    input.read_exact(&mut data[prefix..])?;
    Ok((data, input.decoder.is_some()))
}
