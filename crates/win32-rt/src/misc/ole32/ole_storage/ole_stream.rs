//! OLE 1.0 stream to structured storage conversion. Adapted from Wine
//! 12.0-rc2 dlls/ole32/storage32.c, Copyright 1999 Francis Beaudet, Sylvain
//! St-Germain and Thuy Nguyen, 2005 Mike McCormack, LGPL-2.1-or-later.
//!
//! Convert embedded native or compound objects and optional METAFILEPICT
//! or DIB presentations. Bitmap16 input becomes a packed DIB through GDI.
//! All interchange is in memory. The two OLESTREAM callbacks
//! are not IUnknown methods, and their DWORD results are exact byte counts.

use super::{
    append_string, read_comp_obj_details, read_exact, read_word, set_ole_bit, storage_stream,
    write_exact, COMP_FOOTER, COMP_HEADER, COMP_OBJ, OLE, STGM_CREATE, STGM_READWRITE,
    STGM_SHARE_EXCLUSIVE, STGM_WRITE, STG_E_FILENOTFOUND,
};
use crate::com::{com_call_slot, com_call_slot_raw, ComPtr, Guid};
use crate::kernel32::memory::{inaccessible, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::ole32::{
    advisory::writable,
    clipboard::{copy_target, decode_target, encode_target, Medium, TARGET_LIMIT},
};
use crate::misc::{combase, coml2, ole32};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const CONVERT10_E_OLESTREAM_GET: HRESULT = 0x8004_01c0u32 as i32;
const CONVERT10_E_OLESTREAM_PUT: HRESULT = 0x8004_01c1u32 as i32;
const CONVERT10_E_OLESTREAM_FMT: HRESULT = 0x8004_01c2u32 as i32;
const CONVERT10_E_OLESTREAM_BITMAP_TO_DIB: HRESULT = 0x8004_01c3u32 as i32;
const CONVERT10_E_STG_FMT: HRESULT = 0x8004_01c4u32 as i32;
const CONVERT10_E_STG_DIB_TO_BITMAP: HRESULT = 0x8004_01c6u32 as i32;
const VERSION: u32 = 0x501;
const EMBEDDED: u32 = 2;
const STATIC: u32 = 5;
const NATIVE: &str = "\u{1}Ole10Native";
const PRESENTATION: &str = "\u{2}OlePres000";
const METAFILEPICT: &[u8] = b"METAFILEPICT\0";
const DIB: &[u8] = b"DIB\0";
const BITMAP: &[u8] = b"BITMAP\0";
const CF_DIB: u16 = 8;
const CFB_MAGIC: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
const CFB_SECTOR: usize = 512;
const CFB_V4_SECTOR: usize = 4096;
// coml2's v3 serializer emits only the 109 FAT sector numbers in the header.
pub(in crate::misc::ole32) const MAX_CFB: usize = (109 * 128 + 1) * CFB_SECTOR;
// Allow room for the v3 FAT when the shared writer commits a v4 import.
const MAX_CFB_V4: usize = 109 * (128 - 1) * CFB_SECTOR;
const MAX_NAME: usize = 255;
const CHUNK: usize = 64 * 1024;
// Limit staging of an untrusted 32-bit length. An oversized record must fail
// before allocating the buffer, asking for its payload or changing storage.
const MAX_BLOB: usize = 64 * 1024 * 1024;

struct OleIo {
    stream: *mut c_void,
    callback: usize,
    error: HRESULT,
}

impl OleIo {
    unsafe fn new(stream: *mut c_void, storage: *mut c_void, put: bool) -> Result<Self, HRESULT> {
        if stream.is_null() || inaccessible(stream as usize, 8, false).is_some() {
            return Err(E_INVALIDARG);
        }
        // Every conversion examines storage metadata. Validate the base
        // storage callbacks before Get or a borrowed IStream can consume data.
        combase::interface::method(storage, 4)?;
        if !put {
            combase::interface::method(storage, 3)?;
        }
        let table = stream.cast::<*const usize>().read_unaligned();
        let error = if put {
            CONVERT10_E_OLESTREAM_PUT
        } else {
            CONVERT10_E_OLESTREAM_GET
        };
        if table.is_null() || inaccessible(table as usize, 16, false).is_some() {
            return Err(error);
        }
        let callback = table.add(put as usize).read_unaligned();
        combase::interface::validate_function(callback).map_err(|_| error)?;
        Ok(Self {
            stream,
            callback,
            error,
        })
    }

    unsafe fn transfer(&self, bytes: &mut [u8]) -> Result<(), HRESULT> {
        for chunk in bytes.chunks_mut(CHUNK) {
            let actual = crate::call_guest8(
                self.callback,
                self.stream as u64,
                chunk.as_mut_ptr() as u64,
                chunk.len() as u64,
                0,
                0,
                0,
                0,
                0,
            ) as u32;
            if actual as usize != chunk.len() {
                return Err(self.error);
            }
        }
        Ok(())
    }

    unsafe fn get_word(&self) -> Result<u32, HRESULT> {
        let mut bytes = [0u8; 4];
        self.transfer(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    unsafe fn put_word(&self, word: u32) -> Result<(), HRESULT> {
        self.transfer(&mut word.to_le_bytes())
    }

    unsafe fn get_bytes(&self, length: usize) -> Result<Vec<u8>, HRESULT> {
        read_payload(length, CONVERT10_E_OLESTREAM_FMT, |chunk| {
            self.transfer(chunk)
        })
    }

    unsafe fn get_name(&self) -> Result<Vec<u8>, HRESULT> {
        let size = self.get_word()? as usize;
        if size > MAX_NAME {
            return Err(CONVERT10_E_OLESTREAM_FMT);
        }
        let bytes = self.get_bytes(size)?;
        if size > 0 && (bytes.last() != Some(&0) || bytes[..size - 1].contains(&0)) {
            return Err(CONVERT10_E_OLESTREAM_FMT);
        }
        Ok(bytes)
    }

    unsafe fn put_name(&self, bytes: &mut [u8]) -> Result<(), HRESULT> {
        self.put_word(bytes.len() as u32)?;
        self.transfer(bytes)
    }
}

// MS-OLEDS 2.2.2.1 and 2.2.2.3 carry serialized WMF and packed DIB data.
// The same bytes are stored after the OLE 2 presentation header. Reject a
// truncated or inconsistent length before any output stream is changed.
fn valid_picture(format: u16, bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > MAX_BLOB {
        return false;
    }
    match format {
        CF_METAFILEPICT => crate::misc::gdiplus::validated_wmf_len(bytes) == Some(bytes.len()),
        CF_DIB => {
            let size = unsafe {
                crate::misc::gdi32::packed_dib_size(bytes.as_ptr(), 0, bytes.len() as u32)
            };
            if size != Some(bytes.len()) {
                return false;
            }
            let header = dword(bytes, 0);
            if header == 12 {
                return true;
            }
            let width = dword(bytes, 4) as usize;
            let height = (dword(bytes, 8) as i32).unsigned_abs() as usize;
            let bpp = u16::from_le_bytes([bytes[14], bytes[15]]) as usize;
            let pixels = (width * bpp).div_ceil(32) * 4 * height;
            let declared = dword(bytes, 20) as usize;
            (declared == 0 || declared == pixels)
                && (bpp > 8 || dword(bytes, 32) <= 1u32 << bpp)
                && (header != 124 || (dword(bytes, 112) == 0 && dword(bytes, 116) == 0))
        }
        _ => false,
    }
}

// MS-OLEDS 2.2.2.2 permits a Bitmap16 on the OLE 1 wire. The OLE 2
// presentation stream in 2.3.4 forbids CF_BITMAP. Validate the 10-byte
// MS-WMF 2.2.2.1 header and its WORD-aligned scan lines before passing the
// payload to GDI. A serialized Bitmap16 has no bitmap handle or palette.
fn bitmap16_to_dib(bytes: &[u8]) -> Result<Vec<u8>, HRESULT> {
    use crate::misc::gdi32;
    if bytes.len() < 10 {
        return Err(CONVERT10_E_OLESTREAM_FMT);
    }
    let word = |i: usize| i16::from_le_bytes([bytes[i], bytes[i + 1]]) as i32;
    let (width, height, pitch) = (word(2), word(4), word(6));
    let bpp = bytes[9] as u32;
    if word(0) != 0 || width <= 0 || height <= 0 || pitch <= 0 || bytes[8] != 1 {
        return Err(CONVERT10_E_OLESTREAM_FMT);
    }
    let stride = (width as usize * bpp as usize).div_ceil(16) * 2;
    if pitch as usize != stride || bytes.len() != 10 + stride * height as usize {
        return Err(CONVERT10_E_OLESTREAM_FMT);
    }
    if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        log::warn!("ole32: unsupported OLESTREAM Bitmap16 depth {bpp}");
        return Err(CONVERT10_E_OLESTREAM_BITMAP_TO_DIB);
    }
    // Signed WORD dimensions bound this product even before the byte cap.
    let size = 40 + width as usize * height as usize * 4;
    if size > MAX_BLOB {
        return Err(CONVERT10_E_OLESTREAM_BITMAP_TO_DIB);
    }
    let dib = unsafe {
        let bitmap = gdi32::CreateBitmap(width, height, 1, bpp, bytes[10..].as_ptr());
        if bitmap == 0 {
            return Err(CONVERT10_E_OLESTREAM_BITMAP_TO_DIB);
        }
        let result = ole32::data_cache::bitmap_to_dib(bitmap);
        gdi32::DeleteObject(bitmap);
        result.map_err(|hr| {
            if hr == E_OUTOFMEMORY {
                hr
            } else {
                CONVERT10_E_OLESTREAM_BITMAP_TO_DIB
            }
        })?
    };
    if dib.len() != size {
        return Err(CONVERT10_E_OLESTREAM_BITMAP_TO_DIB);
    }
    let mut bits = Vec::new();
    bits.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
    bits.extend_from_slice(&dib);
    Ok(bits)
}

struct Presentation {
    format: u16,
    width: u32,
    height: u32,
    bits: Vec<u8>,
}

impl Presentation {
    unsafe fn get(io: &OleIo) -> Result<Option<Self>, HRESULT> {
        let _version = io.get_word()?; // reserved in PresentationObjectHeader
        match io.get_word()? {
            0 => return Ok(None),
            STATIC => {}
            _ => return Err(CONVERT10_E_OLESTREAM_FMT),
        }
        let class = io.get_name()?;
        let format = match class.as_slice() {
            METAFILEPICT => CF_METAFILEPICT,
            DIB | BITMAP => CF_DIB,
            _ => {
                log::warn!("ole32: unsupported OLESTREAM presentation type");
                return Err(CONVERT10_E_OLESTREAM_FMT);
            }
        };
        let width = io.get_word()?;
        let height = io.get_word()?.wrapping_neg();
        let size = io.get_word()? as usize;
        // An OLE 1.0 WMF has eight reserved bytes, often filled with a
        // METAFILEPICT16 by Wine. A DIB has no such prefix.
        let prefix = if format == CF_METAFILEPICT { 8 } else { 0 };
        let payload = size.checked_sub(prefix).ok_or(CONVERT10_E_OLESTREAM_FMT)?;
        if payload > MAX_BLOB {
            return Err(CONVERT10_E_OLESTREAM_FMT);
        }
        if prefix != 0 {
            io.transfer(&mut [0u8; 8])?;
        }
        if payload == 0 {
            return Ok(None);
        }
        let bits = io.get_bytes(payload)?;
        let bits = if class == BITMAP {
            bitmap16_to_dib(&bits)?
        } else {
            bits
        };
        if !valid_picture(format, &bits) {
            return Err(CONVERT10_E_OLESTREAM_FMT);
        }
        Ok(Some(Self {
            format,
            width,
            height,
            bits,
        }))
    }

    unsafe fn put(mut self, io: &OleIo) -> Result<(), HRESULT> {
        io.put_word(STATIC)?;
        let metafile = self.format == CF_METAFILEPICT;
        let class = if metafile { METAFILEPICT } else { DIB };
        io.put_name(&mut class.to_vec())?;
        io.put_word(self.width)?;
        io.put_word(self.height.wrapping_neg())?;
        io.put_word(self.bits.len() as u32 + if metafile { 8 } else { 0 })?;
        if metafile {
            let mut pict = [0u8; 8];
            pict[..2].copy_from_slice(&8u16.to_le_bytes()); // MM_ANISOTROPIC
            pict[2..4].copy_from_slice(&(self.width as u16).to_le_bytes());
            pict[4..6].copy_from_slice(&(self.height as u16).to_le_bytes());
            io.transfer(&mut pict)?;
        }
        io.transfer(&mut self.bits)
    }

    unsafe fn read(storage: *mut c_void) -> Result<Option<Self>, HRESULT> {
        let stream = match storage_stream(storage, PRESENTATION, 0, false) {
            Ok(stream) => stream,
            Err(STG_E_FILENOTFOUND) => return Ok(None),
            Err(hr) => return Err(hr),
        };
        let marker = read_word(&stream)?;
        let format = match marker {
            0 => 0,
            0xffff_ffff | 0xffff_fffe => {
                let cf = u16::try_from(read_word(&stream)?).map_err(|_| CONVERT10_E_STG_FMT)?;
                if !matches!(cf, CF_DIB | CF_METAFILEPICT) {
                    log::warn!("ole32: unsupported presentation format {cf} for OLESTREAM export");
                    return Err(CONVERT10_E_STG_FMT);
                }
                cf
            }
            _ => return Err(CONVERT10_E_STG_FMT),
        };
        let device = read_word(&stream)?;
        if device != 4 {
            if !(8..=TARGET_LIMIT).contains(&(device as usize)) {
                return Err(CONVERT10_E_STG_FMT);
            }
            let mut packet = device.to_le_bytes().to_vec();
            packet.extend_from_slice(&stream_payload(&stream, device as usize)?);
            decode_target(&packet).map_err(|_| CONVERT10_E_STG_FMT)?;
        }
        if read_word(&stream)? != 1 || read_word(&stream)? != u32::MAX {
            return Err(CONVERT10_E_STG_FMT); // content aspect, lindex -1
        }
        let _advf = read_word(&stream)?;
        if format == 0 {
            // An unfilled OLE cache entry ends after the advisory flags.
            return Ok(None);
        }
        let _reserved = read_word(&stream)?;
        let width = read_word(&stream)?;
        let height = read_word(&stream)?;
        let size = read_word(&stream)? as usize;
        if size == 0 {
            return Ok(None);
        }
        let bits = stream_payload(&stream, size)?;
        if !valid_picture(format, &bits) {
            return Err(if format == CF_DIB {
                CONVERT10_E_STG_DIB_TO_BITMAP
            } else {
                CONVERT10_E_STG_FMT
            });
        }
        Ok(Some(Self {
            format,
            width,
            height,
            bits,
        }))
    }

    unsafe fn save(&self, storage: *mut c_void, device: &[u8]) -> Result<(), HRESULT> {
        // Numeric clipboard ID followed by a counted target device,
        // DVASPECT_CONTENT, default lindex, no advisory flags or compression.
        let mut header = Vec::with_capacity(36 + device.len());
        header.extend_from_slice(&u32::MAX.to_le_bytes());
        header.extend_from_slice(&(self.format as u32).to_le_bytes());
        header.extend_from_slice(device);
        for value in [
            1,
            u32::MAX,
            0,
            0,
            self.width,
            self.height,
            self.bits.len() as u32,
        ] {
            header.extend_from_slice(&value.to_le_bytes());
        }
        let stream = storage_stream(storage, PRESENTATION, STGM_WRITE | STGM_CREATE, true)?;
        write_exact(&stream, &header)?;
        write_exact(&stream, &self.bits)
    }
}

fn read_payload(
    length: usize,
    invalid_size: HRESULT,
    mut read: impl FnMut(&mut [u8]) -> Result<(), HRESULT>,
) -> Result<Vec<u8>, HRESULT> {
    if length > MAX_BLOB {
        return Err(invalid_size);
    }
    let mut data = Vec::new();
    while data.len() < length {
        let offset = data.len();
        let count = CHUNK.min(length - offset);
        data.try_reserve(count).map_err(|_| E_OUTOFMEMORY)?;
        data.resize(offset + count, 0);
        read(&mut data[offset..])?;
    }
    Ok(data)
}

unsafe fn stream_payload(stream: &ComPtr, length: usize) -> Result<Vec<u8>, HRESULT> {
    read_payload(length, CONVERT10_E_STG_FMT, |bytes| {
        read_exact(stream, bytes)
    })
}

// The shared structured-storage parser tolerates short chains for damaged
// files. Interchange cannot silently lose bytes. Preflight every reachable
// chain before handing the embedded CFB to it, including mini-stream bounds,
// shared sectors, directory cycles and the depth of directory traversal.
const END: u32 = 0xffff_fffe;
const FREE: u32 = 0xffff_ffff;
const FAT_SECTOR: u32 = 0xffff_fffd;
const MAX_DEPTH: usize = 128;

fn dword(record: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(record[offset..offset + 4].try_into().unwrap())
}

fn stream_size(entry: &[u8], sector_size: usize) -> Option<usize> {
    // MS-CFB 2.6.1 recommends ignoring the uninitialized high DWORD in
    // legacy v3 stream and root entries. Keep this in sync with parse_cfb.
    let size = if sector_size == CFB_SECTOR {
        dword(entry, 0x78) as usize
    } else {
        usize::try_from(u64::from_le_bytes(entry[0x78..0x80].try_into().ok()?)).ok()?
    };
    (size <= MAX_CFB).then_some(size)
}

struct Allocation {
    next: Vec<u32>,
    used: Vec<bool>,
}

impl Allocation {
    fn chain(&mut self, mut sector: u32) -> Option<Vec<usize>> {
        let mut ids = Vec::new();
        while sector != END {
            let id = sector as usize;
            let used = self.used.get_mut(id)?;
            if *used {
                return None;
            }
            *used = true;
            ids.push(id);
            sector = *self.next.get(id)?;
        }
        Some(ids)
    }

    fn check(&mut self, start: u32, size: usize, stride: usize) -> Option<()> {
        if size == 0 && matches!(start, END | FREE) {
            return Some(());
        }
        (self.chain(start)?.len() == size.div_ceil(stride)).then_some(())
    }
}

pub(in crate::misc::ole32) fn validate_compound(bytes: &[u8]) -> Option<()> {
    let header = bytes.get(..CFB_SECTOR)?;
    // MS-CFB 2.2. Both versions have the same 512-byte header. Version
    // 4 starts sector zero after 3584 additional reserved zero bytes.
    let directory_count = dword(header, 0x28) as usize;
    let sector_size = match &header[0x1a..0x22] {
        [3, 0, 0xfe, 0xff, 9, 0, 6, 0] if directory_count == 0 && bytes.len() <= MAX_CFB => {
            CFB_SECTOR
        }
        [4, 0, 0xfe, 0xff, 12, 0, 6, 0] if directory_count > 0 && bytes.len() <= MAX_CFB_V4 => {
            CFB_V4_SECTOR
        }
        _ => return None,
    };
    if header[..8] != CFB_MAGIC
        || header[8..0x18] != [0; 16]
        || header[0x22..0x28] != [0; 6]
        || dword(header, 0x38) != 4096
        || !matches!(dword(header, 0x44), END | FREE)
        || dword(header, 0x48) != 0
        || bytes.len() % sector_size != 0
        || bytes
            .get(CFB_SECTOR..sector_size)?
            .iter()
            .any(|&byte| byte != 0)
    {
        return None;
    }
    let count = bytes.len() / sector_size - 1;
    let sector = |id: usize| &bytes[(id + 1) * sector_size..(id + 2) * sector_size];
    let entries = sector_size / 4;
    let fat_count = dword(header, 0x2c) as usize;
    if !(1..=109).contains(&fat_count) || fat_count * entries < count {
        return None;
    }
    let mut fat = Allocation {
        next: Vec::new(),
        used: vec![false; count],
    };
    for i in 0..fat_count {
        let id = dword(header, 0x4c + i * 4) as usize;
        if *fat.used.get(id)? {
            return None;
        }
        fat.used[id] = true;
        fat.next
            .extend(sector(id).chunks_exact(4).map(|word| dword(word, 0)));
    }
    if fat
        .used
        .iter()
        .enumerate()
        .any(|(i, &used)| used && fat.next[i] != FAT_SECTOR)
    {
        return None;
    }
    let dirs = fat.chain(dword(header, 0x30))?;
    if directory_count != 0 && directory_count != dirs.len() {
        return None;
    }
    let directory: Vec<_> = dirs
        .iter()
        .flat_map(|&id| sector(id).chunks_exact(128))
        .collect();
    let root = *directory.first()?;
    const ROOT: &[u8] = b"R\0o\0o\0t\0 \0E\0n\0t\0r\0y\0\0\0";
    if root[0x42] != 5
        || root[0x43] > 1
        || root[0x40..0x42] != (ROOT.len() as u16).to_le_bytes()
        || !root.starts_with(ROOT)
        || dword(root, 0x44) != FREE
        || dword(root, 0x48) != FREE
    {
        return None;
    }
    let mini_size = stream_size(root, sector_size)?;
    if mini_size % 64 != 0 {
        return None;
    }
    fat.check(dword(root, 0x74), mini_size, sector_size)?;
    let mini_ids = fat.chain(dword(header, 0x3c))?;
    if mini_ids.len() != dword(header, 0x40) as usize || mini_size > mini_ids.len() * entries * 64 {
        return None;
    }
    let mut mini = Allocation {
        next: mini_ids
            .iter()
            .flat_map(|&id| sector(id).chunks_exact(4).map(|v| dword(v, 0)))
            .collect(),
        used: vec![false; mini_size / 64],
    };

    let mut seen = vec![false; directory.len()];
    let mut names = std::collections::HashSet::new();
    seen[0] = true;
    let mut pending = vec![(dword(root, 0x4c), 0usize, 1usize)];
    while let Some((index, parent, depth)) = pending.pop() {
        if index == FREE {
            continue;
        }
        let index = index as usize;
        if depth > MAX_DEPTH || *seen.get(index)? {
            return None;
        }
        seen[index] = true;
        let entry = directory[index];
        if entry[0x43] > 1 {
            return None;
        }
        let length = u16::from_le_bytes([entry[0x40], entry[0x41]]) as usize;
        if !(4..=64).contains(&length) || length % 2 != 0 || entry[length - 2..length] != [0, 0] {
            return None;
        }
        let units: Vec<_> = entry[..length - 2]
            .chunks_exact(2)
            .map(|u| u16::from_le_bytes([u[0], u[1]]))
            .collect();
        let name = String::from_utf16(&units).ok()?;
        if name.contains(['\0', '/', '\\', ':', '!'])
            || !names.insert((parent, name.to_uppercase()))
        {
            return None;
        }
        for field in [0x44, 0x48] {
            pending.push((dword(entry, field), parent, depth + 1));
        }
        match entry[0x42] {
            1 if entry[0x74..0x80] == [0; 12] => {
                pending.push((dword(entry, 0x4c), index, depth + 1));
            }
            2 if dword(entry, 0x4c) == FREE && entry[0x50..0x60] == [0; 16] => {
                let start = dword(entry, 0x74);
                let size = stream_size(entry, sector_size)?;
                if size < 4096 {
                    mini.check(start, size, 64)?;
                } else {
                    fat.check(start, size, sector_size)?;
                }
            }
            _ => return None,
        }
    }
    Some(())
}

unsafe fn lock_bytes() -> Result<ComPtr, HRESULT> {
    let mut backing = null_mut();
    let hr = coml2::CreateILockBytesOnHGlobal(null_mut(), TRUE, &mut backing);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(backing).ok_or(E_FAIL)
}

unsafe fn copy_storage(source: *mut c_void, destination: *mut c_void) -> Result<(), HRESULT> {
    combase::interface::method(source, 7)?;
    let hr =
        com_call_slot_raw(source, 7, &[0, 0, 0, destination as u64]).ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

pub(in crate::misc::ole32) unsafe fn new_compound() -> Result<(ComPtr, ComPtr), HRESULT> {
    let backing = lock_bytes()?;
    let mut temp = null_mut();
    let hr = coml2::StgCreateDocfileOnILockBytes(
        backing.as_ptr(),
        STGM_SHARE_EXCLUSIVE | STGM_READWRITE | STGM_CREATE,
        0,
        &mut temp,
    );
    if hr < 0 {
        return Err(hr);
    }
    Ok((backing, ComPtr::from_raw(temp).ok_or(E_FAIL)?))
}

pub(in crate::misc::ole32) unsafe fn serialize(storage: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    let (backing, temp) = new_compound()?;
    copy_storage(storage, temp.as_ptr())?;
    finish_compound(backing, temp)
}

pub(in crate::misc::ole32) unsafe fn finish_compound(
    backing: ComPtr,
    temp: ComPtr,
) -> Result<Vec<u8>, HRESULT> {
    let hr = com_call_slot(temp.as_ptr(), 9, 0, 0, 0); // IStorage::Commit
    if hr < 0 {
        return Err(hr);
    }
    drop(temp);
    let mut stat = coml2::STATSTG::default();
    let hr = com_call_slot(backing.as_ptr(), 9, &mut stat as *mut _ as u64, 1, 0);
    if hr < 0 {
        return Err(hr);
    }
    if stat.cb_size == 0 || stat.cb_size > MAX_CFB as u64 {
        return Err(CONVERT10_E_STG_FMT);
    }
    let mut bytes = vec![0u8; stat.cb_size as usize];
    let mut read = 0u32;
    let hr = com_call_slot_raw(
        backing.as_ptr(),
        3,
        &[
            0,
            bytes.as_mut_ptr() as u64,
            stat.cb_size,
            &mut read as *mut _ as u64,
        ],
    )
    .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if read != stat.cb_size as u32 || validate_compound(&bytes).is_none() {
        return Err(CONVERT10_E_STG_FMT);
    }
    Ok(bytes)
}

pub(in crate::misc::ole32) unsafe fn deserialize(bytes: &[u8]) -> Result<ComPtr, HRESULT> {
    if validate_compound(bytes).is_none() {
        log::warn!("ole32: invalid or unsupported compound payload in OLESTREAM");
        return Err(CONVERT10_E_STG_FMT);
    }
    let backing = lock_bytes()?;
    let mut written = 0u32;
    let hr = com_call_slot_raw(
        backing.as_ptr(),
        4,
        &[
            0,
            bytes.as_ptr() as u64,
            bytes.len() as u64,
            &mut written as *mut _ as u64,
        ],
    )
    .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if written as usize != bytes.len() {
        return Err(CONVERT10_E_STG_FMT);
    }
    let mut result = null_mut();
    let hr = coml2::StgOpenStorageOnILockBytes(
        backing.as_ptr(),
        null_mut(),
        STGM_SHARE_EXCLUSIVE | STGM_READWRITE,
        null(),
        0,
        &mut result,
    );
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(result).ok_or(E_FAIL)
}

// A temporary native storage has a stable enumeration. Copy names before
// mutating the tree, and release each STATSTG name as soon as it is read.
struct Entry {
    name: String,
    ty: u32,
    size: usize,
}

unsafe fn native_entries(source: &ComPtr) -> Result<Vec<Entry>, HRESULT> {
    let mut items = null_mut::<c_void>();
    let hr = com_call_slot_raw(source.as_ptr(), 11, &[0, 0, 0, &mut items as *mut _ as u64])
        .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let items = ComPtr::from_raw(items).ok_or(E_FAIL)?;
    let mut result = Vec::new();
    loop {
        let mut entry = coml2::STATSTG::default();
        let hr = com_call_slot(items.as_ptr(), 3, 1, &mut entry as *mut _ as u64, 0);
        if hr == S_FALSE {
            return Ok(result);
        }
        if hr < 0 {
            return Err(hr);
        }
        if entry.pwcs_name.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let name = crate::strings::read_wide_z(entry.pwcs_name, 32);
        ole32::CoTaskMemFree(entry.pwcs_name.cast());
        result.push(Entry {
            name,
            ty: entry.ty,
            size: entry.cb_size as usize,
        });
    }
}

// The Ex APIs transfer presentations separately. Operate exclusively on a
// private scratch copy, never on either of the caller's storage objects.
unsafe fn remove_presentations(temp: &ComPtr) -> Result<(), HRESULT> {
    for entry in native_entries(temp)? {
        if entry.ty != 2
            || !entry
                .name
                .to_ascii_lowercase()
                .strip_prefix("\u{2}olepres")
                .is_some_and(|suffix| {
                    suffix.len() == 3 && suffix.bytes().all(|b| b.is_ascii_digit())
                })
        {
            continue;
        }
        let name = crate::strings::to_wide_z(&entry.name);
        let hr = com_call_slot(temp.as_ptr(), 12, name.as_ptr() as u64, 0, 0);
        if hr < 0 {
            return Err(hr);
        }
    }
    Ok(())
}

// Native IStorage::CopyTo handles the entire tree for a native destination.
// For a foreign destination check each callback result ourselves, including
// child storages. The generic fallback in coml2 is intentionally best effort.
pub(in crate::misc::ole32) unsafe fn transfer_compound(
    source: &ComPtr,
    destination: *mut c_void,
) -> Result<(), HRESULT> {
    combase::interface::method(destination, 15)?;
    if source.as_ptr().cast::<usize>().read_unaligned()
        == destination.cast::<usize>().read_unaligned()
    {
        return copy_storage(source.as_ptr(), destination);
    }
    let mut stat = coml2::STATSTG::default();
    let hr = com_call_slot(source.as_ptr(), 17, &mut stat as *mut _ as u64, 1, 0);
    if hr < 0 {
        return Err(hr);
    }
    let hr = coml2::WriteClassStg(destination, &stat.clsid);
    if hr < 0 {
        return Err(hr);
    }
    if stat.grf_state_bits != 0 {
        combase::interface::method(destination, 16)?;
        let hr = com_call_slot(
            destination,
            16,
            stat.grf_state_bits as u64,
            u32::MAX as u64,
            0,
        );
        if hr < 0 {
            return Err(hr);
        }
    }
    for entry in native_entries(source)? {
        let name = entry.name;
        if entry.ty == 2 {
            let input = storage_stream(source.as_ptr(), &name, 0, false)?;
            let bytes = stream_payload(&input, entry.size)?;
            let output = storage_stream(destination, &name, STGM_CREATE | STGM_WRITE, true)?;
            write_exact(&output, &bytes)?;
        } else if entry.ty == 1 {
            let name = crate::strings::to_wide_z(&name);
            let mut child = null_mut::<c_void>();
            let hr = com_call_slot_raw(
                source.as_ptr(),
                6,
                &[
                    name.as_ptr() as u64,
                    0,
                    STGM_SHARE_EXCLUSIVE as u64,
                    0,
                    0,
                    &mut child as *mut _ as u64,
                ],
            )
            .ok_or(E_NOTIMPL)? as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            let child = ComPtr::from_raw(child).ok_or(E_FAIL)?;
            let mut target = null_mut::<c_void>();
            combase::interface::method(destination, 5)?;
            let hr = com_call_slot_raw(
                destination,
                5,
                &[
                    name.as_ptr() as u64,
                    (STGM_CREATE | STGM_SHARE_EXCLUSIVE | STGM_READWRITE) as u64,
                    0,
                    0,
                    &mut target as *mut _ as u64,
                ],
            )
            .ok_or(E_NOTIMPL)? as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            combase::interface::method(target, 2)?;
            let target = ComPtr::from_raw(target).ok_or(E_FAIL)?;
            // Only trusted native entries from the depth-checked CFB are traversed.
            transfer_compound(&child, target.as_ptr())?;
        } else {
            return Err(CONVERT10_E_STG_FMT);
        }
    }
    Ok(())
}

unsafe fn program_id(storage: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    let wide = match read_comp_obj_details(storage, Some(MAX_NAME)) {
        Ok(record) => return Ok(record.prog_id),
        Err(STG_E_FILENOTFOUND) => {
            let mut class = Guid::ZERO;
            let hr = coml2::ReadClassStg(storage, &mut class);
            if hr < 0 {
                return Err(hr);
            }
            let mut name = null_mut();
            let hr = combase::ProgIDFromCLSID(&class, &mut name);
            if hr < 0 {
                return Err(hr);
            }
            let mut units = crate::strings::read_wide_units_z(name, MAX_NAME);
            ole32::CoTaskMemFree(name.cast());
            units.push(0);
            units
        }
        Err(hr) => return Err(hr),
    };
    if wide == [0] {
        return Ok(Vec::new());
    }
    let (name, substituted) = wide_to_mb(0, 0, &wide, None).map_err(|_| CONVERT10_E_STG_FMT)?;
    if substituted
        || name.len() > MAX_NAME
        || name.last() != Some(&0)
        || name[..name.len() - 1].contains(&0)
    {
        return Err(CONVERT10_E_STG_FMT);
    }
    Ok(name)
}

unsafe fn missing(storage: *mut c_void, name: &str) -> Result<bool, HRESULT> {
    match storage_stream(storage, name, 0, false) {
        Ok(_) => Ok(false),
        Err(STG_E_FILENOTFOUND) => Ok(true),
        Err(hr) => Err(hr),
    }
}

unsafe fn create_comp_obj(storage: *mut c_void, name: &[u8]) -> Result<(), HRESULT> {
    // Both the clipboard name and ProgID in the OLE1 compatibility stream
    // retain the original ANSI bytes, even for an unregistered class.
    let mut class = Guid::ZERO;
    let mut label = null_mut();
    if !name.is_empty() {
        let wide = mb_to_wide(0, 0, name).map_err(|_| CONVERT10_E_OLESTREAM_FMT)?;
        if ole32::CLSIDFromProgID(wide.as_ptr(), std::ptr::addr_of_mut!(class).cast()) == S_OK {
            ole32::OleRegGetUserType(&class, 1, &mut label);
        }
    }
    let mut bytes = COMP_HEADER.to_vec();
    bytes.extend_from_slice(&class.to_bytes());
    let result = append_string(&mut bytes, label);
    ole32::CoTaskMemFree(label.cast());
    result?;
    for _ in 0..2 {
        bytes.extend_from_slice(&(name.len() as u32).to_le_bytes());
        bytes.extend_from_slice(name);
    }
    bytes.extend_from_slice(&COMP_FOOTER);
    let stream = storage_stream(storage, COMP_OBJ, STGM_WRITE, true)?;
    write_exact(&stream, &bytes)
}

struct Embedded {
    name: Vec<u8>,
    content: Content,
    presentation: Option<Presentation>,
}

enum Content {
    Native(Vec<u8>),
    Compound(ComPtr),
}

impl Embedded {
    unsafe fn read(io: &OleIo) -> Result<Self, HRESULT> {
        if io.get_word()? != VERSION || io.get_word()? != EMBEDDED {
            return Err(CONVERT10_E_OLESTREAM_FMT);
        }
        let name = io.get_name()?;
        // MS-OLEDS 2.2.4. Embedded objects may carry old topic and item
        // strings. Consume them as metadata and never resolve them as links.
        let _topic = io.get_name()?;
        let _item = io.get_name()?;
        let bytes = io.get_bytes(io.get_word()? as usize)?;
        let presentation = Presentation::get(io)?;
        // Both records and any embedded CFB must validate before publishing
        // the first presentation byte or opening a destination stream.
        let content = if bytes.starts_with(&CFB_MAGIC) {
            Content::Compound(deserialize(&bytes)?)
        } else {
            Content::Native(bytes)
        };
        Ok(Self {
            name,
            content,
            presentation,
        })
    }

    unsafe fn save(&self, storage: *mut c_void, device: Option<&[u8]>) -> Result<(), HRESULT> {
        match &self.content {
            Content::Compound(source) => {
                if device.is_none() {
                    remove_presentations(source)?;
                }
                transfer_compound(source, storage)?;
            }
            Content::Native(bytes) => {
                let native = storage_stream(storage, NATIVE, STGM_CREATE | STGM_WRITE, true)?;
                write_exact(&native, &(bytes.len() as u32).to_le_bytes())?;
                if !bytes.is_empty() {
                    write_exact(&native, bytes)?;
                }
            }
        }
        if let (Some(device), Some(presentation)) = (device, &self.presentation) {
            presentation.save(storage, device)?;
        }
        if missing(storage, COMP_OBJ)? {
            create_comp_obj(storage, &self.name)?;
        }
        if missing(storage, OLE)? {
            set_ole_bit(storage, super::OLE_CONVERT, false)?;
        }
        Ok(())
    }
}

enum Render {
    Cached,
    Separate(Option<Presentation>),
}

unsafe fn export(storage: *mut c_void, io: &OleIo, render: Render) -> Result<(), HRESULT> {
    let mut name = program_id(storage)?;
    let mut bytes = match storage_stream(storage, NATIVE, 0, false) {
        Ok(native) => stream_payload(&native, read_word(&native)? as usize)?,
        Err(STG_E_FILENOTFOUND) if matches!(render, Render::Separate(_)) => {
            let (backing, temp) = new_compound()?;
            copy_storage(storage, temp.as_ptr())?;
            remove_presentations(&temp)?;
            finish_compound(backing, temp)?
        }
        Err(STG_E_FILENOTFOUND) => serialize(storage)?,
        Err(hr) => return Err(hr),
    };
    let presentation = match render {
        Render::Cached => Presentation::read(storage)?,
        Render::Separate(value) => value,
    };
    io.put_word(VERSION)?;
    io.put_word(EMBEDDED)?;
    io.put_name(&mut name)?;
    io.put_word(0)?; // empty topic name
    io.put_word(0)?; // empty item name
    io.put_word(bytes.len() as u32)?;
    io.transfer(&mut bytes)?;
    io.put_word(VERSION)?;
    match presentation {
        Some(presentation) => presentation.put(io),
        None => io.put_word(0),
    }
}

pub unsafe extern "win64" fn OleConvertOLESTREAMToIStorage(
    stream: *mut c_void,
    storage: *mut c_void,
    target: *const u8,
) -> HRESULT {
    if stream.is_null() || storage.is_null() {
        return E_INVALIDARG;
    }
    // Snapshot and convert the target before a Get callback can reenter.
    let device = match copy_target(target).and_then(|d| encode_target(&d)) {
        Ok(data) => data,
        Err(_) => return E_INVALIDARG,
    };
    OleIo::new(stream, storage, false)
        .and_then(|io| Embedded::read(&io))
        .and_then(|object| object.save(storage, Some(&device)))
        .map_or_else(|hr| hr, |()| S_OK)
}

pub unsafe extern "win64" fn OleConvertIStorageToOLESTREAM(
    storage: *mut c_void,
    stream: *mut c_void,
) -> HRESULT {
    if storage.is_null() || stream.is_null() {
        return E_INVALIDARG;
    }
    OleIo::new(stream, storage, true)
        .and_then(|io| export(storage, &io, Render::Cached))
        .map_or_else(|hr| hr, |()| S_OK)
}

// Microsoft Learn's OleConvertIStorageToOLESTREAMEx and
// OleConvertOLESTREAMToIStorageEx contracts pass serialized data. A
// CF_METAFILEPICT here is the bits alone, with extents in HIMETRIC supplied
// separately. No live GDI handles appear on the wire.
const CF_METAFILEPICT: u16 = 3;

unsafe fn input_picture(
    format: u16,
    width: i32,
    height: i32,
    size: u32,
    medium: *const Medium,
) -> Result<Option<Presentation>, HRESULT> {
    if format == 0 {
        return Ok(None);
    }
    if !matches!(format, CF_METAFILEPICT | CF_DIB) {
        log::warn!(
            "ole32!OleConvertIStorageToOLESTREAMEx: unsupported presentation format {format}"
        );
        return Err(CONVERT10_E_STG_FMT);
    }
    let length = size as usize;
    if medium.is_null()
        || inaccessible(medium as usize, std::mem::size_of::<Medium>(), false).is_some()
        || length == 0
        || length > MAX_BLOB
    {
        return Err(E_INVALIDARG);
    }
    let tymed = medium.cast::<u32>().read_unaligned();
    let data = std::ptr::addr_of!((*medium).data).read_unaligned();
    if data.is_null() {
        return Err(E_INVALIDARG);
    }
    let bits = match tymed {
        ole32::TYMED_HGLOBAL => {
            if GlobalSize(data) < length {
                return Err(E_INVALIDARG);
            }
            let mut bytes = Vec::<u8>::new();
            bytes.try_reserve_exact(length).map_err(|_| E_OUTOFMEMORY)?;
            let source = GlobalLock(data).cast::<u8>();
            if source.is_null() {
                return Err(E_INVALIDARG);
            }
            std::ptr::copy_nonoverlapping(source, bytes.as_mut_ptr(), length);
            bytes.set_len(length);
            GlobalUnlock(data);
            bytes
        }
        ole32::TYMED_ISTREAM => {
            if ole32::advisory::method(data, 3).is_none() {
                return Err(E_INVALIDARG);
            }
            read_payload(length, E_INVALIDARG, |chunk| {
                let mut read = 0;
                let hr = ole32::com_stream_read(
                    data,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut read,
                );
                if hr < 0 {
                    return Err(hr);
                }
                if read as usize != chunk.len() {
                    return Err(super::STG_E_READFAULT);
                }
                Ok(())
            })?
        }
        _ => return Err(E_INVALIDARG),
    };
    if !valid_picture(format, &bits) {
        return Err(if format == CF_DIB {
            CONVERT10_E_STG_DIB_TO_BITMAP
        } else {
            CONVERT10_E_STG_FMT
        });
    }
    Ok(Some(Presentation {
        format,
        width: width as u32,
        height: height as u32,
        bits,
    }))
}

pub unsafe extern "win64" fn OleConvertIStorageToOLESTREAMEx(
    storage: *mut c_void,
    format: u16,
    width: i32,
    height: i32,
    size: u32,
    medium: *const c_void,
    stream: *mut c_void,
) -> HRESULT {
    if storage.is_null() || stream.is_null() {
        return E_INVALIDARG;
    }
    let io = match OleIo::new(stream, storage, true) {
        Ok(io) => io,
        Err(hr) => return hr,
    };
    input_picture(format, width, height, size, medium.cast())
        .and_then(|presentation| export(storage, &io, Render::Separate(presentation)))
        .map_or_else(|hr| hr, |()| S_OK)
}

unsafe fn write_picture_stream(stream: *mut c_void, bits: &[u8]) -> Result<(), HRESULT> {
    for chunk in bits.chunks(CHUNK) {
        let mut written = 0;
        let hr = ole32::com_stream_write(
            stream,
            chunk.as_ptr().cast(),
            chunk.len() as u32,
            &mut written,
        );
        if hr < 0 {
            return Err(hr);
        }
        if written as usize != chunk.len() {
            return Err(super::STG_E_WRITEFAULT);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn OleConvertOLESTREAMToIStorageEx(
    stream: *mut c_void,
    storage: *mut c_void,
    format: *mut u16,
    width: *mut i32,
    height: *mut i32,
    size: *mut u32,
    medium: *mut c_void,
) -> HRESULT {
    if storage.is_null() || stream.is_null() {
        return E_INVALIDARG;
    }
    let medium = medium.cast::<Medium>();
    // All unused arguments are ignored if no presentation is requested.
    // Otherwise tymed selects a newly allocated handle or a borrowed stream.
    let destination = if format.is_null() {
        null_mut()
    } else {
        if !writable(format)
            || !writable(width)
            || !writable(height)
            || !writable(size)
            || !writable(medium)
        {
            return E_INVALIDARG;
        }
        match medium.cast::<u32>().read_unaligned() {
            0 => null_mut(),
            ole32::TYMED_ISTREAM => {
                let ptr = std::ptr::addr_of!((*medium).data).read_unaligned();
                if ole32::advisory::method(ptr, 4).is_none() {
                    return E_INVALIDARG;
                }
                ptr
            }
            _ => return E_INVALIDARG,
        }
    };
    let object = match OleIo::new(stream, storage, false).and_then(|io| Embedded::read(&io)) {
        Ok(object) => object,
        Err(hr) => return hr,
    };
    let mut handle = null_mut();
    let metadata = if let Some(picture) = object.presentation.as_ref().filter(|_| !format.is_null())
    {
        let bytes = &picture.bits;
        if bytes.is_empty() {
            return CONVERT10_E_OLESTREAM_FMT;
        }
        if destination.is_null() {
            handle = match ole32::clipboard::alloc_global(bytes) {
                Ok(value) => value,
                Err(hr) => return hr,
            };
        } else if let Err(hr) = write_picture_stream(destination, bytes) {
            return hr;
        }
        (
            picture.format,
            picture.width as i32,
            picture.height as i32,
            bytes.len() as u32,
        )
    } else {
        (0, 0, 0, 0)
    };
    if let Err(hr) = object.save(storage, None) {
        if !handle.is_null() {
            GlobalFree(handle);
        }
        return hr;
    }
    if !format.is_null() {
        if destination.is_null() {
            medium.write_unaligned(Medium {
                tymed: if handle.is_null() {
                    0
                } else {
                    ole32::TYMED_HGLOBAL
                },
                data: handle,
                release: null_mut(),
            });
        }
        format.write_unaligned(metadata.0);
        width.write_unaligned(metadata.1);
        height.write_unaligned(metadata.2);
        size.write_unaligned(metadata.3);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::tests::storage;
    use super::*;
    use crate::com::{guid, register_vtable_once};
    use std::sync::OnceLock;

    #[repr(C)]
    struct Wire {
        vtable: *const usize,
        bytes: Vec<u8>,
        cursor: usize,
        limit: usize,
        calls: usize,
    }

    unsafe extern "win64" fn get(this: *mut Wire, dst: *mut u8, count: u32) -> u32 {
        let wire = &mut *this;
        wire.calls += 1;
        let n = (count as usize)
            .min(wire.limit)
            .min(wire.bytes.len() - wire.cursor);
        std::ptr::copy_nonoverlapping(wire.bytes.as_ptr().add(wire.cursor), dst, n);
        wire.cursor += n;
        n as u32
    }

    unsafe extern "win64" fn put(this: *mut Wire, src: *const u8, count: u32) -> u32 {
        let wire = &mut *this;
        wire.calls += 1;
        let n = (count as usize).min(wire.limit);
        wire.bytes
            .extend_from_slice(std::slice::from_raw_parts(src, n));
        n as u32
    }

    impl Wire {
        fn new(bytes: Vec<u8>) -> Self {
            static TABLE: OnceLock<[usize; 2]> = OnceLock::new();
            let vtable = register_vtable_once(&TABLE, || {
                [get as *const () as usize, put as *const () as usize]
            });
            Self {
                vtable,
                bytes,
                cursor: 0,
                limit: usize::MAX,
                calls: 0,
            }
        }

        fn ptr(&mut self) -> *mut c_void {
            (self as *mut Self).cast()
        }
    }

    fn embedded(native: &[u8]) -> Vec<u8> {
        let class = b"Fixture.Ole1\0";
        let mut input = Vec::new();
        for value in [VERSION, EMBEDDED, class.len() as u32] {
            input.extend_from_slice(&value.to_le_bytes());
        }
        input.extend_from_slice(class);
        for value in [0, 0, native.len() as u32] {
            input.extend_from_slice(&value.to_le_bytes());
        }
        input.extend_from_slice(native);
        input.extend_from_slice(&VERSION.to_le_bytes());
        input.extend_from_slice(&0u32.to_le_bytes());
        input
    }

    #[test]
    fn ole_stream_native_roundtrip_and_typed_registration() {
        type Import = unsafe extern "win64" fn(*mut c_void, *mut c_void, *const u8) -> HRESULT;
        type Export = unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT;
        unsafe {
            let read: Import = OleConvertOLESTREAMToIStorage;
            let write: Export = OleConvertIStorageToOLESTREAM;
            let entry = crate::lookup("ole32.dll", "OleConvertOLESTREAMToIStorage").unwrap();
            assert_eq!(entry, read as *const ());
            let read = std::mem::transmute::<*const (), Import>(entry);
            let entry = crate::lookup("ole32.dll", "OleConvertIStorageToOLESTREAM").unwrap();
            assert_eq!(entry, write as *const ());
            let write = std::mem::transmute::<*const (), Export>(entry);
            let (_backing, dst) = storage();
            let payload: Vec<_> = (0..CHUNK + 13).map(|index| (index & 255) as u8).collect();
            let mut input = Wire::new(embedded(&payload));
            assert_eq!(read(input.ptr(), dst.as_ptr(), null()), S_OK);
            assert_eq!(input.cursor, input.bytes.len());
            let stream = storage_stream(dst.as_ptr(), NATIVE, 0, false).unwrap();
            assert_eq!(read_word(&stream).unwrap() as usize, payload.len());
            assert_eq!(stream_payload(&stream, payload.len()).unwrap(), payload);
            drop(stream);
            assert_eq!(coml2::GetConvertStg(dst.as_ptr()), S_FALSE);
            let mut output = Wire::new(Vec::new());
            assert_eq!(write(dst.as_ptr(), output.ptr()), S_OK);
            assert_eq!(input.bytes, output.bytes);
            assert!(input.calls > 8 && output.calls > 8);
            let mut short = Wire::new(Vec::new());
            short.limit = 3;
            assert_eq!(write(dst.as_ptr(), short.ptr()), CONVERT10_E_OLESTREAM_PUT);
            assert_eq!(short.calls, 1);
            assert_eq!(write(dst.as_ptr(), null_mut()), E_INVALIDARG);
            assert_eq!(read(null_mut(), dst.as_ptr(), null()), E_INVALIDARG);
        }
    }

    #[test]
    fn ole_stream_preserves_legacy_ansi_class_names_beyond_compobj_extension_limit() {
        unsafe {
            for length in [40, 41, MAX_NAME] {
                let (_backing, dst) = storage();
                let mut bytes = embedded(b"payload");
                let old_end = 12 + dword(&bytes, 8) as usize;
                bytes[8..12].copy_from_slice(&(length as u32).to_le_bytes());
                let mut name = vec![b'X'; length];
                name[length - 1] = 0;
                bytes.splice(12..old_end, name.iter().copied());
                let mut input = Wire::new(bytes.clone());
                assert_eq!(
                    OleConvertOLESTREAMToIStorage(input.ptr(), dst.as_ptr(), null()),
                    S_OK
                );
                let record = super::super::read_comp_obj(dst.as_ptr()).unwrap();
                assert_eq!(record.prog_id.is_empty(), length > 40);
                assert_eq!(program_id(dst.as_ptr()).unwrap(), name);
                let mut output = Wire::new(Vec::new());
                assert_eq!(
                    OleConvertIStorageToOLESTREAM(dst.as_ptr(), output.ptr()),
                    S_OK
                );
                assert_eq!(output.bytes, bytes);
            }
        }
    }

    #[test]
    fn ole_stream_rejects_overlong_or_unterminated_legacy_progids_before_any_put() {
        unsafe {
            let (_backing, dst) = storage();
            for (length, data) in [
                (256u32, b"".as_slice()),
                (4, b"Name".as_slice()),
                (4, b"N\0e\0".as_slice()),
                (41, b"Short\0".as_slice()),
            ] {
                let mut bytes = vec![0u8; 36]; // header and empty user type and format
                bytes.extend_from_slice(&length.to_le_bytes());
                bytes.extend_from_slice(data);
                let stream =
                    storage_stream(dst.as_ptr(), COMP_OBJ, STGM_WRITE | STGM_CREATE, true).unwrap();
                write_exact(&stream, &bytes).unwrap();
                drop(stream);
                let mut output = Wire::new(Vec::new());
                assert_eq!(
                    OleConvertIStorageToOLESTREAM(dst.as_ptr(), output.ptr()),
                    if length == 41 {
                        super::super::STG_E_READFAULT
                    } else {
                        super::super::STG_E_INVALIDHEADER
                    }
                );
                assert_eq!(output.calls, 0);
            }
        }
    }

    #[test]
    fn ole_stream_metafile_preserves_bits_extent_sign_and_size() {
        unsafe {
            let (_backing, dst) = storage();
            let mut bytes = embedded(&[1, 2, 3, 4]);
            bytes.truncate(bytes.len() - 4);
            bytes.extend_from_slice(&STATIC.to_le_bytes());
            bytes.extend_from_slice(&(METAFILEPICT.len() as u32).to_le_bytes());
            bytes.extend_from_slice(METAFILEPICT);
            for value in [400u32, (-100i32) as u32, 8 + 24] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            for value in [8u16, 400, 100, 0, 1, 9, 0x300, 12, 0, 0, 3, 0, 0, 3, 0, 0] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            let mut input = Wire::new(bytes);
            assert_eq!(
                OleConvertOLESTREAMToIStorage(input.ptr(), dst.as_ptr(), null()),
                S_OK
            );
            let pres = Presentation::read(dst.as_ptr()).unwrap().unwrap();
            assert_eq!((pres.width, pres.height, pres.bits.len()), (400, 100, 24));
            let mut output = Wire::new(Vec::new());
            assert_eq!(
                OleConvertIStorageToOLESTREAM(dst.as_ptr(), output.ptr()),
                S_OK
            );
            assert_eq!(output.bytes, input.bytes);
            let pos = input.bytes.len() - 36;
            input.bytes[pos..pos + 4].copy_from_slice(&7u32.to_le_bytes());
            input.cursor = 0;
            assert_eq!(
                OleConvertOLESTREAMToIStorage(input.ptr(), dst.as_ptr(), null()),
                CONVERT10_E_OLESTREAM_FMT
            );
        }
    }

    #[test]
    fn ole_stream_ignores_embedded_topic_and_stores_converted_target_for_presentation() {
        unsafe {
            let (_backing, dst) = storage();
            let mut input = embedded(b"x");
            let topic = 12 + b"Fixture.Ole1\0".len();
            input.splice(topic..topic + 8, *b"\x02\0\0\0X\0\x02\0\0\0Y\0");
            input.truncate(input.len() - 8);
            for value in [0u32, STATIC, METAFILEPICT.len() as u32] {
                input.extend_from_slice(&value.to_le_bytes());
            }
            input.extend_from_slice(METAFILEPICT);
            for value in [40u32, (-20i32) as u32, 8 + WMF.len() as u32] {
                input.extend_from_slice(&value.to_le_bytes());
            }
            input.extend_from_slice(&[0x7a; 8]); // ignored reserved fields
            input.extend_from_slice(&WMF);
            let mut wire = Wire::new(input);
            let target = [16u8, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, b'A', 0, 0, 0];
            assert_eq!(
                OleConvertOLESTREAMToIStorage(wire.ptr(), dst.as_ptr(), target.as_ptr()),
                S_OK
            );
            let stream = storage_stream(dst.as_ptr(), PRESENTATION, 0, false).unwrap();
            assert_eq!(read_word(&stream).unwrap(), u32::MAX);
            assert_eq!(read_word(&stream).unwrap(), 3);
            assert_eq!(read_word(&stream).unwrap(), 10);
            assert_eq!(
                stream_payload(&stream, 10).unwrap(),
                [8, 0, 0, 0, 0, 0, 0, 0, b'A', 0]
            );
            drop(stream);
            let pic = Presentation::read(dst.as_ptr()).unwrap().unwrap();
            assert_eq!(pic.bits, WMF);
            assert_eq!((pic.width, pic.height), (40, 20));
        }
    }

    #[test]
    fn ole_stream_dib_wire_size_and_separate_data_preserve_pixels() {
        unsafe {
            let (_backing, src) = storage();
            let mut dib = [0u8; 48];
            dib[..4].copy_from_slice(&40u32.to_le_bytes());
            dib[4..8].copy_from_slice(&2u32.to_le_bytes());
            dib[8..12].copy_from_slice(&1u32.to_le_bytes());
            dib[12..16].copy_from_slice(&[1, 0, 24, 0]);
            dib[20..24].copy_from_slice(&8u32.to_le_bytes());
            dib[40..].copy_from_slice(&[1, 2, 3, 4, 5, 6, 0, 0]);
            let mut object = embedded(b"native");
            object.truncate(object.len() - 4);
            object.extend_from_slice(&STATIC.to_le_bytes());
            object.extend_from_slice(&4u32.to_le_bytes());
            object.extend_from_slice(b"DIB\0");
            for value in [91i32, -42, 48] {
                object.extend_from_slice(&value.to_le_bytes());
            }
            object.extend_from_slice(&dib);
            let mut input = Wire::new(object.clone());
            assert_eq!(
                OleConvertOLESTREAMToIStorage(input.ptr(), src.as_ptr(), null()),
                S_OK
            );
            let picture = Presentation::read(src.as_ptr()).unwrap().unwrap();
            assert_eq!(
                (picture.format, picture.width, picture.height),
                (CF_DIB, 91, 42)
            );
            assert_eq!(picture.bits, dib);
            let mut output = Wire::new(Vec::new());
            assert_eq!(
                OleConvertIStorageToOLESTREAM(src.as_ptr(), output.ptr()),
                S_OK
            );
            assert_eq!(output.bytes, object);

            let (_backing, separate) = storage();
            let (mut cf, mut w, mut h, mut size) = (0u16, 0i32, 0i32, 0u32);
            let mut medium = Medium::default();
            let ptr = std::ptr::addr_of_mut!(medium).cast();
            assert_eq!(
                OleConvertOLESTREAMToIStorageEx(
                    output.ptr(),
                    separate.as_ptr(),
                    &mut cf,
                    &mut w,
                    &mut h,
                    &mut size,
                    ptr
                ),
                S_OK
            );
            assert!(missing(separate.as_ptr(), PRESENTATION).unwrap());
            assert_eq!((cf, w, h, size), (CF_DIB, 91, 42, 48));
            assert_eq!(medium.tymed, ole32::TYMED_HGLOBAL);
            assert_eq!(ole32::clipboard::read_global(medium.data).unwrap(), dib);
            let mut converted = Wire::new(Vec::new());
            assert_eq!(
                OleConvertIStorageToOLESTREAMEx(
                    separate.as_ptr(),
                    cf,
                    w,
                    h,
                    size,
                    ptr,
                    converted.ptr()
                ),
                S_OK
            );
            assert_eq!(converted.bytes, object);
            ole32::ReleaseStgMedium(ptr);
        }
    }

    #[test]
    fn ole_stream_bitmap16_converts_word_rows_to_a_bottom_up_packed_dib() {
        // Two 24-bpp pixels per scan line use six bytes. Padding the
        // source to DWORD alignment would misread the second pair.
        let bitmap = [
            0u8, 0, 2, 0, 2, 0, 6, 0, 1, 24, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
        ];
        let mut bytes = embedded(b"bitmap");
        bytes.truncate(bytes.len() - 4);
        bytes.extend_from_slice(&STATIC.to_le_bytes());
        bytes.extend_from_slice(&(BITMAP.len() as u32).to_le_bytes());
        bytes.extend_from_slice(BITMAP);
        for value in [71i32, -44, bitmap.len() as i32] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&bitmap);
        unsafe {
            let (_backing, dst) = storage();
            let mut input = Wire::new(bytes.clone());
            assert_eq!(
                OleConvertOLESTREAMToIStorage(input.ptr(), dst.as_ptr(), null()),
                S_OK
            );
            let picture = Presentation::read(dst.as_ptr()).unwrap().unwrap();
            assert_eq!(
                (picture.format, picture.width, picture.height),
                (CF_DIB, 71, 44)
            );
            let dib = &picture.bits;
            assert_eq!(dib.len(), 56);
            assert_eq!((dword(dib, 0), dword(dib, 4), dword(dib, 8)), (40, 2, 2));
            assert_eq!(&dib[12..16], &[1, 0, 32, 0]);
            assert_eq!(dword(dib, 20), 16);
            for (actual, expected) in
                dib[40..]
                    .chunks_exact(4)
                    .zip([[7, 8, 9], [10, 11, 12], [1, 2, 3], [4, 5, 6]])
            {
                assert_eq!(actual[..3], expected);
            }
            let mut input = Wire::new(bytes);
            let (_backing, separate) = storage();
            let (mut cf, mut w, mut h, mut size) = (0, 0, 0, 0);
            let mut medium = Medium::default();
            let ptr = std::ptr::addr_of_mut!(medium).cast();
            assert_eq!(
                OleConvertOLESTREAMToIStorageEx(
                    input.ptr(),
                    separate.as_ptr(),
                    &mut cf,
                    &mut w,
                    &mut h,
                    &mut size,
                    ptr
                ),
                S_OK
            );
            assert_eq!((cf, w, h, size), (CF_DIB, 71, 44, 56));
            assert!(missing(separate.as_ptr(), PRESENTATION).unwrap());
            assert_eq!(ole32::clipboard::read_global(medium.data).unwrap(), *dib);
            ole32::ReleaseStgMedium(ptr);
        }
    }

    #[test]
    fn ole_stream_bitmap16_validates_dimensions_pitch_depth_and_length() {
        let bitmap = [0u8, 0, 2, 0, 1, 0, 2, 0, 1, 1, 0x80, 0];
        let mono = bitmap16_to_dib(&bitmap).unwrap();
        assert_eq!(mono.len(), 48);
        assert_eq!(&mono[40..43], &[255, 255, 255]);
        assert_eq!(&mono[44..47], &[0, 0, 0]);
        for depth in [4, 8, 16, 24, 32] {
            let mut data = bitmap.to_vec();
            data[9] = depth;
            data[6] = (2 * depth).div_ceil(16) * 2;
            data.resize(10 + data[6] as usize, 0);
            assert_eq!(bitmap16_to_dib(&data).unwrap().len(), 48);
        }
        for n in 0..bitmap.len() {
            assert_eq!(
                bitmap16_to_dib(&bitmap[..n]),
                Err(CONVERT10_E_OLESTREAM_FMT)
            );
        }
        for (index, value) in [(0, 1), (2, 0), (3, 0x80), (4, 0), (5, 0x80), (6, 1), (8, 2)] {
            let mut bad = bitmap;
            bad[index] = value;
            assert_eq!(bitmap16_to_dib(&bad), Err(CONVERT10_E_OLESTREAM_FMT));
        }
        let mut bad = bitmap;
        bad[9] = 2;
        assert_eq!(
            bitmap16_to_dib(&bad),
            Err(CONVERT10_E_OLESTREAM_BITMAP_TO_DIB)
        );
        // Within the input cap but oversized after the 32-bit GDI conversion.
        let mut large = vec![0u8, 0, 0, 16, 0, 16, 0, 2, 1, 1];
        large.resize(10 + 512 * 4096, 0);
        assert_eq!(
            bitmap16_to_dib(&large),
            Err(CONVERT10_E_OLESTREAM_BITMAP_TO_DIB)
        );
    }

    #[test]
    fn ole_stream_malformed_presentations_fail_before_native_data_is_created() {
        unsafe {
            let (_backing, src) = storage();
            let mut dib = [0u8; 44];
            dib[..4].copy_from_slice(&40u32.to_le_bytes());
            dib[4..8].copy_from_slice(&1u32.to_le_bytes());
            dib[8..12].copy_from_slice(&1u32.to_le_bytes());
            dib[12..16].copy_from_slice(&[1, 0, 32, 0]);
            assert!(valid_picture(CF_DIB, &dib));
            for n in 0..dib.len() {
                assert!(!valid_picture(CF_DIB, &dib[..n]));
            }
            dib[20..24].copy_from_slice(&8u32.to_le_bytes());
            assert!(!valid_picture(CF_DIB, &dib));
            for (class, payload) in [
                (DIB, dib.as_slice()),
                (METAFILEPICT, &WMF[..22]),
                (METAFILEPICT, &dib[..]),
            ] {
                let mut bytes = embedded(b"bad");
                bytes.truncate(bytes.len() - 4);
                bytes.extend_from_slice(&STATIC.to_le_bytes());
                bytes.extend_from_slice(&(class.len() as u32).to_le_bytes());
                bytes.extend_from_slice(class);
                let prefix = if class == METAFILEPICT { 8 } else { 0 };
                for word in [20i32, -20, prefix + payload.len() as i32] {
                    bytes.extend_from_slice(&word.to_le_bytes());
                }
                bytes.extend_from_slice(&[0u8; 8][..prefix as usize]);
                bytes.extend_from_slice(payload);
                let mut input = Wire::new(bytes);
                assert_eq!(
                    OleConvertOLESTREAMToIStorage(input.ptr(), src.as_ptr(), null()),
                    CONVERT10_E_OLESTREAM_FMT
                );
                assert!(missing(src.as_ptr(), NATIVE).unwrap());
            }
            let mut output = Wire::new(Vec::new());
            let mut medium = Medium {
                tymed: ole32::TYMED_HGLOBAL,
                data: ole32::clipboard::alloc_global(&dib).unwrap(),
                release: null_mut(),
            };
            let ptr = std::ptr::addr_of_mut!(medium).cast();
            assert_eq!(
                OleConvertIStorageToOLESTREAMEx(
                    src.as_ptr(),
                    CF_DIB,
                    1,
                    1,
                    dib.len() as u32,
                    ptr,
                    output.ptr()
                ),
                CONVERT10_E_STG_DIB_TO_BITMAP
            );
            assert_eq!(output.calls, 0);
            ole32::ReleaseStgMedium(ptr);
        }
    }

    // Build v4 bytes directly because the shared runtime writer emits v3.
    // Both the FAT sector number and mini-sector index cross the old
    // 128-entry boundary of a 512-byte sector.
    fn compound_v4() -> Vec<u8> {
        const S: usize = CFB_V4_SECTOR;
        let mut file = vec![0u8; S * 132];
        let put = |bytes: &mut [u8], off: usize, value: u32| {
            bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
        };
        file[..8].copy_from_slice(&CFB_MAGIC);
        file[0x18..0x22].copy_from_slice(&[0x3e, 0, 4, 0, 0xfe, 0xff, 12, 0, 6, 0]);
        put(&mut file, 0x28, 1); // one directory sector at sector 0
        put(&mut file, 0x2c, 1);
        put(&mut file, 0x38, 4096);
        put(&mut file, 0x3c, 2);
        put(&mut file, 0x40, 1);
        put(&mut file, 0x44, END);
        file[0x4c..512].fill(0xff);
        put(&mut file, 0x4c, 1);
        let mut entry = |id: usize, name: &str, kind: u8, start, size| {
            let off = S + id * 128;
            let record = &mut file[off..off + 128];
            let data: Vec<_> = name
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            record[..data.len()].copy_from_slice(&data);
            record[0x40] = data.len() as u8;
            record[0x42] = kind;
            record[0x43] = u8::from(id != 2);
            record[0x44..0x50].fill(0xff);
            put(record, 0x74, start);
            put(record, 0x78, size);
        };
        entry(0, "Root Entry", 5, 3, 129 * 64);
        entry(1, "Big", 2, 6, (125 * S) as u32);
        entry(2, "Small", 2, 128, 3);
        put(&mut file, S + 0x4c, 1);
        put(&mut file, S + 128 + 0x48, 2);
        let fat = &mut file[2 * S..3 * S];
        fat.fill(0xff);
        for (i, value) in [END, FAT_SECTOR, END, 4, 5, END].into_iter().enumerate() {
            put(fat, 4 * i, value);
        }
        for i in 6..130 {
            put(fat, 4 * i, i as u32 + 1);
        }
        put(fat, 4 * 130, END);
        file[3 * S..4 * S].fill(0xff);
        put(&mut file, 3 * S + 4 * 128, END);
        file[6 * S..6 * S + 3].copy_from_slice(b"abc");
        for (i, byte) in file[7 * S..].iter_mut().enumerate() {
            *byte = (i % 251) as u8;
        }
        file
    }

    #[test]
    fn ole_stream_imports_v4_fat_and_minifat_then_reopens_v3_output() {
        unsafe {
            let bytes = compound_v4();
            assert_eq!(validate_compound(&bytes), Some(()));
            let (_backing, dst) = storage();
            let mut input = Wire::new(embedded(&bytes));
            assert_eq!(
                OleConvertOLESTREAMToIStorage(input.ptr(), dst.as_ptr(), null()),
                S_OK
            );
            let mut output = Wire::new(Vec::new());
            assert_eq!(
                OleConvertIStorageToOLESTREAM(dst.as_ptr(), output.ptr()),
                S_OK
            );
            let offset = output
                .bytes
                .windows(8)
                .position(|s| s == CFB_MAGIC)
                .unwrap();
            let size = dword(&output.bytes, offset - 4) as usize;
            let v3 = &output.bytes[offset..offset + size];
            assert_eq!(&v3[0x1a..0x20], &[3, 0, 0xfe, 0xff, 9, 0]);
            let reopened = deserialize(v3).unwrap();
            let big = storage_stream(reopened.as_ptr(), "Big", 0, false).unwrap();
            let small = storage_stream(reopened.as_ptr(), "Small", 0, false).unwrap();
            let pixels = &bytes[7 * CFB_V4_SECTOR..];
            assert_eq!(stream_payload(&big, pixels.len()).unwrap(), pixels);
            assert_eq!(stream_payload(&small, 3).unwrap(), b"abc");
        }
    }

    #[test]
    fn ole_stream_v4_rejects_bad_geometry_padding_and_chains_before_publication() {
        const S: usize = CFB_V4_SECTOR;
        let mut bytes = compound_v4();
        for (offset, value) in [
            (0x1e, 9u8),
            (0x28, 2),
            (512, 1),
            (S - 1, 1),
            (S, b'x'),
            (S + 0x7c, 1),
            (S + 128 + 0x4c, 1),
            (S + 128 + 0x7c, 1),
            (S + 256 + 0x7c, 1),
            (S + 256 + 0x43, 2),
            (2 * S + 4 * 129, 6),
            (3 * S + 4 * 128, 128),
        ] {
            let original = std::mem::replace(&mut bytes[offset], value);
            assert_eq!(validate_compound(&bytes), None, "offset {offset:#x}");
            bytes[offset] = original;
        }
        bytes.pop();
        unsafe {
            let (_backing, dst) = storage();
            let mut wire = Wire::new(embedded(&bytes));
            assert_eq!(
                OleConvertOLESTREAMToIStorage(wire.ptr(), dst.as_ptr(), null()),
                CONVERT10_E_STG_FMT
            );
            assert!(missing(dst.as_ptr(), "Big").unwrap());
            assert!(missing(dst.as_ptr(), "Small").unwrap());
            assert!(missing(dst.as_ptr(), COMP_OBJ).unwrap());
        }
    }

    #[test]
    fn ole_stream_compound_preserves_class_mini_and_regular_streams() {
        unsafe {
            let (_backing, source) = storage();
            let class = guid("991f9fb1-0fc4-463d-90ac-8eb7dadf2411");
            assert_eq!(coml2::WriteClassStg(source.as_ptr(), &class), S_OK);
            let label = crate::strings::to_wide_z("sample");
            assert_eq!(
                ole32::WriteFmtUserTypeStg(source.as_ptr(), 1, label.as_ptr()),
                S_OK
            );
            assert_eq!(ole32::SetConvertStg(source.as_ptr(), TRUE), S_OK);
            let stream = storage_stream(source.as_ptr(), "Contents", STGM_WRITE, true).unwrap();
            let contents = vec![0x5a; 4903];
            write_exact(&stream, &contents).unwrap();
            drop(stream);
            let mut wire = Wire::new(Vec::new());
            assert_eq!(
                OleConvertIStorageToOLESTREAM(source.as_ptr(), wire.ptr()),
                S_OK
            );
            let offset = wire.bytes.windows(8).position(|s| s == CFB_MAGIC).unwrap();
            let size = dword(&wire.bytes, offset - 4) as usize;
            let cfb = &wire.bytes[offset..offset + size];
            assert_eq!(validate_compound(cfb), Some(()));
            let mut corrupt = cfb.to_vec();
            let dir = dword(cfb, 0x30) as usize;
            let fat = dword(cfb, 0x4c) as usize;
            let link = (fat + 1) * CFB_SECTOR + 4 * dir;
            corrupt[link..link + 4].copy_from_slice(&(dir as u32).to_le_bytes());
            assert_eq!(validate_compound(&corrupt), None);
            assert_eq!(validate_compound(&cfb[..cfb.len() - CFB_SECTOR]), None);

            // Old v3 writers left the high DWORD untouched for the mini
            // stream and the individual streams. Reopen the actual wire
            // image with all four high DWORDs dirty.
            let root = offset + (dir + 1) * CFB_SECTOR;
            for i in 0..4 {
                let entry = root + 128 * i;
                assert_eq!(wire.bytes[entry + 0x42], if i == 0 { 5 } else { 2 });
                wire.bytes[entry + 0x7c..entry + 0x80].fill(0xa5);
            }
            let (_copy_backing, copy) = storage();
            assert_eq!(
                OleConvertOLESTREAMToIStorage(wire.ptr(), copy.as_ptr(), null()),
                S_OK
            );
            let mut found = Guid::ZERO;
            assert_eq!(coml2::ReadClassStg(copy.as_ptr(), &mut found), S_OK);
            assert_eq!(found, class);
            assert_eq!(coml2::GetConvertStg(copy.as_ptr()), S_OK);
            let record = super::super::read_comp_obj(copy.as_ptr()).unwrap();
            assert_eq!(record.name, label);
            assert_eq!(record.id, 1);
            let stream = storage_stream(copy.as_ptr(), "Contents", 0, false).unwrap();
            assert_eq!(stream_payload(&stream, contents.len()).unwrap(), contents);
        }
    }

    // METAFILEHEADER plus META_EOF.
    const WMF: [u8; 24] = [
        1, 0, 9, 0, 0, 3, 12, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0,
    ];

    #[test]
    fn ole_stream_ex_borrowed_handle_to_owned_handle_without_cached_streams() {
        type Export = unsafe extern "win64" fn(
            *mut c_void,
            u16,
            i32,
            i32,
            u32,
            *const c_void,
            *mut c_void,
        ) -> HRESULT;
        type Import = unsafe extern "win64" fn(
            *mut c_void,
            *mut c_void,
            *mut u16,
            *mut i32,
            *mut i32,
            *mut u32,
            *mut c_void,
        ) -> HRESULT;
        unsafe {
            let declared: Export = OleConvertIStorageToOLESTREAMEx;
            let addr = crate::lookup("ole32.dll", "OleConvertIStorageToOLESTREAMEx").unwrap();
            assert_eq!(addr, declared as *const ());
            let write = std::mem::transmute::<*const (), Export>(addr);
            let declared: Import = OleConvertOLESTREAMToIStorageEx;
            let addr = crate::lookup("ole32.dll", "OleConvertOLESTREAMToIStorageEx").unwrap();
            assert_eq!(addr, declared as *const ());
            let read = std::mem::transmute::<*const (), Import>(addr);

            let (_backing, src) = storage();
            assert_eq!(ole32::WriteFmtUserTypeStg(src.as_ptr(), 1, null()), S_OK);
            let cached = Presentation {
                format: CF_METAFILEPICT,
                width: 100,
                height: 200,
                bits: WMF.to_vec(),
            };
            cached.save(src.as_ptr(), &4u32.to_le_bytes()).unwrap();
            let spare = "\u{2}OlePres123";
            let other = "\u{2}OlePresabc";
            for name in [spare, other] {
                let stream = storage_stream(src.as_ptr(), name, STGM_WRITE, true).unwrap();
                write_exact(&stream, b"opaque").unwrap();
            }
            let mut buf = [0x5au8; 26];
            let medium = buf.as_mut_ptr().add(1).cast::<Medium>();
            let handle = ole32::clipboard::alloc_global(&WMF).unwrap();
            medium.write_unaligned(Medium {
                tymed: ole32::TYMED_HGLOBAL,
                data: handle,
                release: null_mut(),
            });
            let mut wire = Wire::new(Vec::new());
            assert_eq!(
                write(
                    src.as_ptr(),
                    CF_METAFILEPICT,
                    250,
                    456,
                    24,
                    medium.cast(),
                    wire.ptr()
                ),
                S_OK
            );
            assert_eq!(ole32::clipboard::read_global(handle).unwrap(), WMF);
            assert_eq!(medium.read_unaligned().data, handle);
            assert_eq!(
                Presentation::read(src.as_ptr()).unwrap().unwrap().width,
                100
            );
            assert!(!missing(src.as_ptr(), spare).unwrap());
            ole32::ReleaseStgMedium(medium.cast());

            let (_backing, dst) = storage();
            let mut outputs = [0x5au8; 16];
            let ptr = outputs.as_mut_ptr();
            let cf = ptr.add(1).cast::<u16>();
            let width = ptr.add(3).cast::<i32>();
            let height = ptr.add(7).cast::<i32>();
            let size = ptr.add(11).cast::<u32>();
            assert_eq!(
                read(
                    wire.ptr(),
                    dst.as_ptr(),
                    cf,
                    width,
                    height,
                    size,
                    medium.cast()
                ),
                S_OK
            );
            assert_eq!(wire.cursor, wire.bytes.len());
            assert_eq!(
                (
                    cf.read_unaligned(),
                    width.read_unaligned(),
                    height.read_unaligned(),
                    size.read_unaligned()
                ),
                (3, 250, 456, 24)
            );
            assert_eq!(
                (outputs[0], outputs[15], buf[0], buf[25]),
                (0x5a, 0x5a, 0x5a, 0x5a)
            );
            let out = medium.read_unaligned();
            assert_eq!(out.tymed, ole32::TYMED_HGLOBAL);
            assert!(out.release.is_null());
            assert_eq!(ole32::clipboard::read_global(out.data).unwrap(), WMF);
            assert!(missing(dst.as_ptr(), PRESENTATION).unwrap());
            assert!(missing(dst.as_ptr(), spare).unwrap());
            assert!(!missing(dst.as_ptr(), other).unwrap());
            ole32::ReleaseStgMedium(medium.cast());
        }
    }

    #[test]
    fn ole_stream_ex_uses_current_stream_offsets_and_never_consumes_ownership() {
        unsafe {
            let (_backing, src) = storage();
            let mut wire = Wire::new(embedded(b"native record"));
            assert_eq!(
                OleConvertOLESTREAMToIStorage(wire.ptr(), src.as_ptr(), null()),
                S_OK
            );
            let bytes = [&b"--"[..], &WMF, &b"rest"[..]].concat();
            let source = ComPtr::from_raw(ole32::memory_stream(&bytes)).unwrap();
            let target = ComPtr::from_raw(ole32::memory_stream(b"start")).unwrap();
            assert_eq!(com_call_slot(source.as_ptr(), 5, 2, 0, 0), S_OK);
            assert_eq!(com_call_slot(target.as_ptr(), 5, 5, 0, 0), S_OK);
            let mut medium = Medium {
                tymed: ole32::TYMED_ISTREAM,
                data: source.as_ptr(),
                release: null_mut(),
            };
            let ptr = std::ptr::addr_of_mut!(medium).cast::<c_void>();
            let mut wire = Wire::new(Vec::new());
            assert_eq!(
                OleConvertIStorageToOLESTREAMEx(src.as_ptr(), 3, -140, 321, 24, ptr, wire.ptr()),
                S_OK
            );
            assert!(wire.bytes.ends_with(&WMF));
            let mut tail = [0; 4];
            read_exact(&source, &mut tail).unwrap();
            assert_eq!(tail, *b"rest");
            medium.data = target.as_ptr();
            let (_backing, dst) = storage();
            let (mut cf, mut width, mut height, mut size) = (0, 0, 0, 0);
            assert_eq!(
                OleConvertOLESTREAMToIStorageEx(
                    wire.ptr(),
                    dst.as_ptr(),
                    &mut cf,
                    &mut width,
                    &mut height,
                    &mut size,
                    ptr
                ),
                S_OK
            );
            assert_eq!((cf, width, height, size), (3, -140, 321, 24));
            assert_eq!(medium.data, target.as_ptr());
            assert_eq!(medium.tymed, ole32::TYMED_ISTREAM);
            assert_eq!(com_call_slot(target.as_ptr(), 5, 0, 0, 0), S_OK);
            let mut result = [0; 29];
            read_exact(&target, &mut result).unwrap();
            assert_eq!(&result[..5], b"start");
            assert_eq!(result[5..], WMF);
            assert!(missing(dst.as_ptr(), PRESENTATION).unwrap());
        }
    }

    #[test]
    fn ole_stream_ex_rejects_bad_medium_and_ignores_unused_inputs() {
        unsafe {
            let (_backing, stg) = storage();
            let object = embedded(b"native");
            let mut input = Wire::new(object.clone());
            assert_eq!(
                OleConvertOLESTREAMToIStorage(input.ptr(), stg.as_ptr(), null()),
                S_OK
            );
            let mut wire = Wire::new(Vec::new());
            let mut medium = Medium::default();
            let ptr = std::ptr::addr_of_mut!(medium).cast::<c_void>();
            assert_eq!(
                OleConvertIStorageToOLESTREAMEx(stg.as_ptr(), 8, 1, 1, 24, ptr, wire.ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                OleConvertIStorageToOLESTREAMEx(stg.as_ptr(), 3, 1, 1, 24, null(), wire.ptr()),
                E_INVALIDARG
            );
            let tiny = ole32::clipboard::alloc_global(&[0, 1]).unwrap();
            medium = Medium {
                tymed: ole32::TYMED_HGLOBAL,
                data: tiny,
                release: null_mut(),
            };
            assert_eq!(
                OleConvertIStorageToOLESTREAMEx(stg.as_ptr(), 3, 1, 1, 24, ptr, wire.ptr()),
                E_INVALIDARG
            );
            assert_eq!(medium.data, tiny);
            ole32::ReleaseStgMedium(ptr);
            let short = ComPtr::from_raw(ole32::memory_stream(&[1, 2])).unwrap();
            medium = Medium {
                tymed: ole32::TYMED_ISTREAM,
                data: short.as_ptr(),
                release: null_mut(),
            };
            assert_eq!(
                OleConvertIStorageToOLESTREAMEx(stg.as_ptr(), 3, 1, 1, 24, ptr, wire.ptr()),
                super::super::STG_E_READFAULT
            );
            assert_eq!(medium.data, short.as_ptr());
            assert_eq!(wire.calls, 0);
            assert_eq!(
                OleConvertIStorageToOLESTREAMEx(
                    stg.as_ptr(),
                    0,
                    1,
                    1,
                    u32::MAX,
                    null(),
                    wire.ptr()
                ),
                S_OK
            );
            assert_eq!(wire.bytes, object);
            let (_backing, dst) = storage();
            let (mut cf, mut width, mut height, mut size) = (9, 9, 9, 9);
            medium.tymed = ole32::TYMED_HGLOBAL;
            let calls = wire.calls;
            assert_eq!(
                OleConvertOLESTREAMToIStorageEx(
                    wire.ptr(),
                    dst.as_ptr(),
                    &mut cf,
                    &mut width,
                    &mut height,
                    &mut size,
                    ptr
                ),
                E_INVALIDARG
            );
            assert_eq!(medium.tymed, ole32::TYMED_HGLOBAL);
            assert_eq!(medium.data, short.as_ptr());
            assert_eq!(wire.calls, calls);
            assert!(missing(dst.as_ptr(), NATIVE).unwrap());
            medium = Medium::default();
            assert_eq!(
                OleConvertOLESTREAMToIStorageEx(
                    wire.ptr(),
                    dst.as_ptr(),
                    &mut cf,
                    &mut width,
                    &mut height,
                    &mut size,
                    ptr
                ),
                S_OK
            );
            assert_eq!((cf, width, height, size), (0, 0, 0, 0));
            assert_eq!(medium.tymed, 0);
            assert!(medium.data.is_null());
            let (_backing, dst) = storage();
            wire.cursor = 0;
            assert_eq!(
                OleConvertOLESTREAMToIStorageEx(
                    wire.ptr(),
                    dst.as_ptr(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert!(!missing(dst.as_ptr(), NATIVE).unwrap());
        }
    }

    #[test]
    fn ole_stream_unreadable_storage_is_rejected_before_callbacks() {
        unsafe {
            let mut wire = Wire::new(embedded(&[1]));
            let storage = std::ptr::dangling_mut::<c_void>();
            assert_eq!(
                OleConvertOLESTREAMToIStorage(wire.ptr(), storage, null()),
                E_POINTER
            );
            assert_eq!(
                OleConvertIStorageToOLESTREAM(storage, wire.ptr()),
                E_POINTER
            );
            assert_eq!(
                OleConvertOLESTREAMToIStorageEx(
                    wire.ptr(),
                    storage,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                E_POINTER
            );
            assert_eq!(
                OleConvertIStorageToOLESTREAMEx(storage, 0, 0, 0, 0, null(), wire.ptr()),
                E_POINTER
            );
            assert_eq!(wire.calls, 0);
            assert_eq!(wire.cursor, 0);
            let (_backing, src) = super::super::tests::storage();
            assert_eq!(transfer_compound(&src, storage), Err(E_POINTER));
        }
    }

    #[test]
    fn ole_stream_malformed_input_never_publishes_partial_native_data() {
        unsafe {
            let (_backing, dst) = storage();
            let bytes = embedded(&[4, 5, 6]);
            for n in 0..bytes.len() {
                let mut input = Wire::new(bytes[..n].to_vec());
                assert_eq!(
                    OleConvertOLESTREAMToIStorage(input.ptr(), dst.as_ptr(), null()),
                    CONVERT10_E_OLESTREAM_GET
                );
            }
            for (offset, word) in [
                (0, 0x1234u32),
                (4, 1),
                (8, 0xffff_ffff),
                (bytes.len() - 15, 0xffff_ffff),
            ] {
                let mut input = Wire::new(bytes.clone());
                input.bytes[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
                assert_eq!(
                    OleConvertOLESTREAMToIStorage(input.ptr(), dst.as_ptr(), null()),
                    CONVERT10_E_OLESTREAM_FMT
                );
            }
            let mut input = Wire::new(embedded(&CFB_MAGIC));
            assert_eq!(
                OleConvertOLESTREAMToIStorage(input.ptr(), dst.as_ptr(), null()),
                CONVERT10_E_STG_FMT
            );
            assert!(missing(dst.as_ptr(), NATIVE).unwrap());
            assert!(missing(dst.as_ptr(), COMP_OBJ).unwrap());
            let mut input = Wire::new(bytes);
            assert_eq!(
                OleConvertOLESTREAMToIStorage(input.ptr(), dst.as_ptr(), [0u8; 12].as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(input.calls, 0);
        }
    }
}
