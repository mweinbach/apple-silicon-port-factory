//! Local OLE clipboard. Adapted from Wine 12.0-rc2 dlls/ole32/clipboard.c
//! (Copyright 1999 Noel Borthwick, 2000 Abey George) and tests/clipboard.c
//! (Copyright 2006 Kevin Koltzau), LGPL-2.1-or-later.
//!
//! USER32 owns the clipboard and the transferred media. Only the originating
//! apartment calls the source IDataObject. Other readers can obtain rendered
//! bytes through WM_RENDERFORMAT. No interface pointer is put on the clipboard.

use super::ole_storage::ole_stream;
use super::{
    com_stream_read, com_stream_write, memory_stream, ole_initialized, CoTaskMemAlloc,
    CoTaskMemFree, OleDuplicateData, ReleaseStgMedium, TYMED_GDI, TYMED_HGLOBAL, TYMED_ISTORAGE,
    TYMED_ISTREAM, TYMED_MFPICT,
};
use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, register_vtable_once, ComObj, ComPtr,
    Guid,
};
use crate::kernel32::memory::{
    inaccessible, GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock,
};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::winspool_drv::devmode;
use crate::types::*;
use crate::user32::{
    class, defproc,
    misc::{
        CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner,
        GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW, SetClipboardData,
    },
    register_typed_host_wndproc, window, LPARAM, LRESULT, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;
const CLIPBRD_E_CANT_OPEN: HRESULT = 0x8004_01d0u32 as i32;
const CLIPBRD_E_CANT_EMPTY: HRESULT = 0x8004_01d1u32 as i32;
const CLIPBRD_E_CANT_SET: HRESULT = 0x8004_01d2u32 as i32;
const CLIPBRD_E_BAD_DATA: HRESULT = 0x8004_01d3u32 as i32;
const CLIPBRD_E_CANT_CLOSE: HRESULT = 0x8004_01d4u32 as i32;
const DV_E_FORMATETC: HRESULT = 0x8004_0064u32 as i32;
const DV_E_DVTARGETDEVICE: HRESULT = 0x8004_0065u32 as i32;
const DV_E_TYMED: HRESULT = 0x8004_0069u32 as i32;
const DV_E_CLIPFORMAT: HRESULT = 0x8004_006au32 as i32;
const DATA_S_SAMEFORMATETC: HRESULT = 0x0004_0130;
const DATADIR_GET: u32 = 1;
const DVASPECT_CONTENT: u32 = 1;
const WM_RENDERFORMAT: u32 = 0x0305;
const WM_RENDERALLFORMATS: u32 = 0x0306;
const WM_DESTROYCLIPBOARD: u32 = 0x0307;
const WM_NCDESTROY: u32 = 0x0082;
const FLAT_MEDIA: u32 = TYMED_HGLOBAL | TYMED_ISTREAM;
const BYTE_MEDIA: u32 = FLAT_MEDIA | TYMED_ISTORAGE;
const IID_DATA_OBJECT: Guid = guid("0000010e-0000-0000-c000-000000000046");
const IID_ENUM_FORMAT_ETC: Guid = guid("00000103-0000-0000-c000-000000000046");

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(in crate::misc) struct FormatEtc {
    pub(in crate::misc) cf: u16,
    pub(in crate::misc) ptd: *mut u8,
    pub(in crate::misc) aspect: u32,
    pub(in crate::misc) index: i32,
    pub(in crate::misc) tymed: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(in crate::misc) struct Medium {
    pub(in crate::misc) tymed: u32,
    pub(in crate::misc) data: *mut c_void,
    pub(in crate::misc) release: *mut c_void,
}

const _: () =
    assert!(std::mem::size_of::<FormatEtc>() == 32 && std::mem::size_of::<Medium>() == 24);

#[derive(Clone)]
pub(super) struct Format {
    pub(super) cf: u16,
    pub(super) target: Vec<u8>,
    pub(super) aspect: u32,
    pub(super) index: i32,
    pub(super) tymed: u32,
}

impl Format {
    pub(super) fn raw(&self, ptd: *mut u8) -> FormatEtc {
        FormatEtc {
            cf: self.cf,
            ptd,
            aspect: self.aspect,
            index: self.index,
            tymed: self.tymed,
        }
    }
}

// All three target name offsets and the optional DEVMODE offset are WORDs.
// Bound input from a guest enumerator and from clipboard metadata independently.
pub(super) const TARGET_LIMIT: usize = 1 << 20;
const METADATA_LIMIT: usize = 16 << 20;
const ENTRY_SIZE: usize = 48;
const HEADER_SIZE: usize = 24;

fn target_name(target: &[u8], field: usize) -> Option<&[u8]> {
    let offset = u16::from_le_bytes(target.get(field..field + 2)?.try_into().ok()?) as usize;
    if offset == 0 {
        return Some(&[]);
    }
    if offset < 12 {
        return None;
    }
    let data = target.get(offset..)?;
    let end = data.chunks_exact(2).position(|word| word == [0, 0])?;
    Some(&data[..end * 2 + 2])
}

fn valid_target(target: &[u8]) -> bool {
    if !(12..=TARGET_LIMIT).contains(&target.len()) {
        return false;
    }
    let mode = u16::from_le_bytes([target[10], target[11]]) as usize;
    (mode == 0
        || (mode >= 12
            && target.get(mode..).is_some_and(|data| unsafe {
                devmode::is_valid_devmode_w(data.as_ptr().cast(), data.len())
            })))
        && [4, 6, 8]
            .into_iter()
            .all(|field| target_name(target, field).is_some())
}

pub(in crate::misc) unsafe fn copy_target(ptr: *const u8) -> Result<Vec<u8>, HRESULT> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    if inaccessible(ptr as usize, 4, false).is_some() {
        return Err(DV_E_DVTARGETDEVICE);
    }
    let size = ptr.cast::<u32>().read_unaligned() as usize;
    if !(12..=TARGET_LIMIT).contains(&size) || inaccessible(ptr as usize, size, false).is_some() {
        return Err(DV_E_DVTARGETDEVICE);
    }
    let target = std::slice::from_raw_parts(ptr, size);
    if !valid_target(target) {
        return Err(DV_E_DVTARGETDEVICE);
    }
    Ok(target.to_vec())
}

// MS-OLEDS 2.1.6, 2.1.7 and 2.3.4. In memory, the size and the
// four WORD offsets are relative to the start of the UTF-16 DVTARGETDEVICE.
// On disk a size precedes a separate ANSI structure starting at the offsets.
fn convert_name(data: &[u8], to_ansi: bool, fixed: bool) -> Result<Vec<u8>, HRESULT> {
    let unit = if to_ansi { 2 } else { 1 };
    let mut n = data
        .chunks_exact(unit)
        .position(|s| s.iter().all(|b| *b == 0));
    if n.is_none() && fixed {
        n = Some(data.len() / unit);
    }
    let data = &data[..n.ok_or(DV_E_DVTARGETDEVICE)? * unit];
    let mut output = if data.is_empty() {
        Vec::new()
    } else if to_ansi {
        let wide: Vec<_> = data
            .chunks_exact(2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .collect();
        let (encoded, substituted) =
            unsafe { wide_to_mb(0, 0, &wide, None) }.map_err(|_| DV_E_DVTARGETDEVICE)?;
        if substituted {
            return Err(DV_E_DVTARGETDEVICE);
        }
        encoded
    } else {
        let units = unsafe { mb_to_wide(0, 0, data) }.map_err(|_| DV_E_DVTARGETDEVICE)?;
        units.iter().flat_map(|n| n.to_le_bytes()).collect()
    };
    let out_unit = if to_ansi { 1 } else { 2 };
    if fixed && output.len() > 32 * out_unit {
        return Err(DV_E_DVTARGETDEVICE);
    }
    output.resize(
        if fixed {
            32 * out_unit
        } else {
            output.len() + out_unit
        },
        0,
    );
    Ok(output)
}

fn convert_mode(data: &[u8], to_ansi: bool) -> Result<Vec<u8>, HRESULT> {
    let valid = unsafe {
        if to_ansi {
            devmode::is_valid_devmode_w(data.as_ptr().cast(), data.len())
        } else {
            devmode::is_valid_devmode_a(data.as_ptr().cast(), data.len())
        }
    };
    if !valid {
        return Err(DV_E_DVTARGETDEVICE);
    }
    // Preserve the public integer fields and the private driver tail.
    // Only dmDeviceName, dmFormName and dmSize change between A and W.
    let (name, encoded) = if to_ansi { (64, 32) } else { (32, 64) };
    let size = u16::from_le_bytes([data[name + 4], data[name + 5]]) as usize;
    let extra = u16::from_le_bytes([data[name + 6], data[name + 7]]) as usize;
    let mut result = convert_name(&data[..name], to_ansi, true)?;
    let form = name + 38;
    if size <= form {
        result.extend_from_slice(&data[name..size]);
    } else {
        if size < form + name {
            return Err(DV_E_DVTARGETDEVICE);
        }
        result.extend_from_slice(&data[name..form]);
        result.extend_from_slice(&convert_name(&data[form..form + name], to_ansi, true)?);
        result.extend_from_slice(&data[form + name..size]);
    }
    let size_out = u16::try_from(result.len()).map_err(|_| DV_E_DVTARGETDEVICE)?;
    result[encoded + 4..encoded + 6].copy_from_slice(&size_out.to_le_bytes());
    result.extend_from_slice(&data[size..size + extra]);
    Ok(result)
}

fn convert_target(data: &[u8], to_ansi: bool) -> Result<Vec<u8>, HRESULT> {
    let base = if to_ansi { 4 } else { 0 };
    if !(base + 8..=TARGET_LIMIT).contains(&data.len()) {
        return Err(DV_E_DVTARGETDEVICE);
    }
    let offsets: [usize; 4] = std::array::from_fn(|i| {
        let p = base + 2 * i;
        u16::from_le_bytes([data[p], data[p + 1]]) as usize
    });
    let mut result = vec![0; 12];
    for (i, &offset) in offsets.iter().enumerate() {
        if offset == 0 {
            continue;
        }
        if !(base + 8..data.len()).contains(&offset) {
            return Err(DV_E_DVTARGETDEVICE);
        }
        let end = offsets
            .iter()
            .copied()
            .filter(|&n| n > offset)
            .min()
            .unwrap_or(data.len());
        let field = data.get(offset..end).ok_or(DV_E_DVTARGETDEVICE)?;
        let relative = if to_ansi {
            result.len() - 4
        } else {
            result.len()
        };
        let new_offset = u16::try_from(relative).map_err(|_| DV_E_DVTARGETDEVICE)?;
        result[4 + i * 2..6 + i * 2].copy_from_slice(&new_offset.to_le_bytes());
        let converted = if i == 3 {
            convert_mode(field, to_ansi)?
        } else {
            convert_name(field, to_ansi, false)?
        };
        result.extend_from_slice(&converted);
    }
    if result.len() > TARGET_LIMIT {
        return Err(DV_E_DVTARGETDEVICE);
    }
    let size = if to_ansi {
        result.len() - 4
    } else {
        result.len()
    };
    result[..4].copy_from_slice(&(size as u32).to_le_bytes());
    Ok(result)
}

pub(super) fn encode_target(target: &[u8]) -> Result<Vec<u8>, HRESULT> {
    if target.is_empty() {
        return Ok(4u32.to_le_bytes().to_vec());
    }
    if target.len() < 12 || target[..4] != (target.len() as u32).to_le_bytes() {
        return Err(DV_E_DVTARGETDEVICE);
    }
    convert_target(target, true)
}

pub(super) fn decode_target(bytes: &[u8]) -> Result<(Vec<u8>, usize), HRESULT> {
    let length = bytes.get(..4).ok_or(DV_E_DVTARGETDEVICE)?;
    let size = u32::from_le_bytes(length.try_into().unwrap()) as usize;
    if size == 4 {
        return Ok((Vec::new(), 4));
    }
    let data = bytes.get(4..4 + size).ok_or(DV_E_DVTARGETDEVICE)?;
    Ok((convert_target(data, false)?, 4 + size))
}

// The formats whose handles USER32 can own and release as plain HGLOBALs.
// Never reinterpret a bitmap, metafile, palette or private handle as bytes.
fn global_format(cf: u16) -> bool {
    matches!(cf, 1 | 4..=8 | 10..=13 | 15..=17 | 0x81 | 0xc000..=0xffff)
}

fn supported_media(cf: u16) -> u32 {
    if global_format(cf) {
        BYTE_MEDIA
    } else if matches!(cf, 2 | 9 | 0x82) {
        // CF_BITMAP, CF_PALETTE, CF_DSPBITMAP
        TYMED_GDI
    } else if matches!(cf, 3 | 0x83) {
        // CF_METAFILEPICT and CF_DSPMETAFILEPICT own a nested HMETAFILE.
        TYMED_MFPICT
    } else {
        0
    }
}

fn registered_formats() -> (u32, u32) {
    static IDS: OnceLock<(u32, u32)> = OnceLock::new();
    *IDS.get_or_init(|| unsafe {
        let register = |name: &str| {
            let name: Vec<_> = name.encode_utf16().chain([0]).collect();
            RegisterClipboardFormatW(name.as_ptr())
        };
        (register("DataObject"), register("Ole Private Data"))
    })
}

/// Capture FORMATETC values once. The enumerator owns neither its returned
/// target devices nor the cached copies we later pass to the source.
unsafe fn source_formats(data: &ComPtr) -> Result<Vec<Format>, HRESULT> {
    let mut enumerator = null_mut::<c_void>();
    let hr = com_call_slot(
        data.as_ptr(),
        8,
        DATADIR_GET as u64,
        &mut enumerator as *mut _ as u64,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    if super::advisory::method(enumerator, 2).is_none() {
        return Err(CLIPBRD_E_BAD_DATA);
    }
    let enumerator = ComPtr::from_raw(enumerator).ok_or(CLIPBRD_E_BAD_DATA)?;
    if super::advisory::method(enumerator.as_ptr(), 3).is_none() {
        return Err(CLIPBRD_E_BAD_DATA);
    }
    let (object, private) = registered_formats();
    let mut formats = Vec::new();
    let mut needed = HEADER_SIZE + 2 * ENTRY_SIZE;
    let mut skipped = false;
    for _ in 0..=u16::MAX {
        let mut fmt = FormatEtc::default();
        let hr = com_call_slot(enumerator.as_ptr(), 3, 1, &mut fmt as *mut _ as u64, 0);
        if hr == S_FALSE {
            return if skipped && formats.is_empty() {
                Err(DV_E_TYMED)
            } else {
                Ok(formats)
            };
        }
        if hr != S_OK {
            return Err(if hr < 0 { hr } else { CLIPBRD_E_BAD_DATA });
        }
        let target = copy_target(fmt.ptd);
        CoTaskMemFree(fmt.ptd.cast());
        let target = target?;
        let supported = fmt.tymed & supported_media(fmt.cf);
        if supported == 0 || [object, private].contains(&(fmt.cf as u32)) {
            log::warn!(
                "ole32: skipping unsupported clipboard format {:#x}, TYMED {:#x}",
                fmt.cf,
                fmt.tymed
            );
            skipped = true;
            continue;
        }
        needed += ENTRY_SIZE + target.len();
        if needed > METADATA_LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        formats.push(Format {
            cf: fmt.cf,
            target,
            aspect: fmt.aspect,
            index: fmt.index,
            tymed: supported,
        });
    }
    Err(CLIPBRD_E_BAD_DATA) // A non-terminating enumerator cannot own the clipboard.
}

// Wine's Win64 Ole Private Data layout includes one empty entry before the
// target data and one after it. ptd is a base-relative offset on the wire.
fn encode_formats(formats: &[Format]) -> Vec<u8> {
    let mut out = vec![0u8; HEADER_SIZE + ENTRY_SIZE * (formats.len() + 1)];
    out[8..12].copy_from_slice(&1u32.to_le_bytes());
    out[12..16].copy_from_slice(&(formats.len() as u32).to_le_bytes());
    let mut seen = HashSet::new();
    for (i, fmt) in formats.iter().enumerate() {
        let p = HEADER_SIZE + i * ENTRY_SIZE;
        out[p..p + 2].copy_from_slice(&fmt.cf.to_le_bytes());
        if !fmt.target.is_empty() {
            let offset = out.len();
            out[p + 8..p + 16].copy_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(&fmt.target);
        }
        out[p + 16..p + 20].copy_from_slice(&fmt.aspect.to_le_bytes());
        out[p + 20..p + 24].copy_from_slice(&fmt.index.to_le_bytes());
        out[p + 24..p + 28].copy_from_slice(&fmt.tymed.to_le_bytes());
        out[p + 32] = seen.insert(fmt.cf) as u8;
    }
    let size = out.len() + ENTRY_SIZE;
    out.resize(size, 0);
    out[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    out
}

fn decode_formats(data: &[u8]) -> Option<Vec<Format>> {
    let size = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as usize;
    let bytes = data.get(..size)?;
    let count = u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) as usize;
    if count > u16::MAX as usize || size > METADATA_LIMIT {
        return None;
    }
    let end = HEADER_SIZE + count * ENTRY_SIZE;
    let entries = bytes.get(HEADER_SIZE..end)?;
    let mut formats = Vec::with_capacity(count);
    let mut target_bytes = 0;
    for entry in entries.chunks_exact(ENTRY_SIZE) {
        let offset = usize::from_le_bytes(entry[8..16].try_into().ok()?);
        let target = if offset == 0 {
            Vec::new()
        } else {
            if offset < end {
                return None;
            }
            let tail = bytes.get(offset..)?;
            let len = u32::from_le_bytes(tail.get(..4)?.try_into().ok()?) as usize;
            let target = tail.get(..len)?;
            target_bytes += len;
            if target_bytes > METADATA_LIMIT || !valid_target(target) {
                return None;
            }
            target.to_vec()
        };
        formats.push(Format {
            cf: u16::from_le_bytes(entry[..2].try_into().ok()?),
            target,
            aspect: u32::from_le_bytes(entry[16..20].try_into().ok()?),
            index: i32::from_le_bytes(entry[20..24].try_into().ok()?),
            tymed: u32::from_le_bytes(entry[24..28].try_into().ok()?),
        });
    }
    Some(formats)
}

pub(super) unsafe fn read_global(handle: HANDLE) -> Result<Vec<u8>, HRESULT> {
    let size = GlobalSize(handle);
    if size == 0 {
        return Err(CLIPBRD_E_BAD_DATA);
    }
    let mut bytes = Vec::<u8>::new();
    bytes.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
    let src = GlobalLock(handle).cast::<u8>();
    if src.is_null() {
        return Err(CLIPBRD_E_BAD_DATA);
    }
    copy_nonoverlapping(src, bytes.as_mut_ptr(), size);
    bytes.set_len(size);
    GlobalUnlock(handle);
    Ok(bytes)
}

unsafe fn write_global(handle: HANDLE, bytes: &[u8]) -> Result<(), HRESULT> {
    if GlobalSize(handle) < bytes.len() {
        return Err(E_FAIL);
    }
    let dest = GlobalLock(handle).cast::<u8>();
    if dest.is_null() {
        return Err(E_FAIL);
    }
    copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
    GlobalUnlock(handle);
    Ok(())
}

pub(super) unsafe fn alloc_global(bytes: &[u8]) -> Result<HANDLE, HRESULT> {
    if bytes.is_empty() {
        return Err(CLIPBRD_E_BAD_DATA);
    }
    let handle = GlobalAlloc(0x2042, bytes.len()); // GMEM_DDESHARE | GMEM_MOVEABLE | GMEM_ZEROINIT
    if handle.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if let Err(hr) = write_global(handle, bytes) {
        GlobalFree(handle);
        return Err(hr);
    }
    Ok(handle)
}

unsafe fn publish(cf: u32, bytes: &[u8]) -> Result<(), HRESULT> {
    let handle = alloc_global(bytes)?;
    if SetClipboardData(cf, handle as usize) == 0 {
        GlobalFree(handle);
        return Err(CLIPBRD_E_CANT_SET);
    }
    Ok(())
}

unsafe fn clipboard_formats() -> Result<Vec<Format>, HRESULT> {
    let (object, private) = registered_formats();
    if IsClipboardFormatAvailable(private) != 0 {
        let handle = GetClipboardData(private) as HANDLE;
        if handle.is_null() || GlobalSize(handle) > METADATA_LIMIT {
            return Err(CLIPBRD_E_BAD_DATA);
        }
        return decode_formats(&read_global(handle)?).ok_or(CLIPBRD_E_BAD_DATA);
    }
    // A non-OLE clipboard has no marshalled FORMATETC list.
    let mut formats = Vec::new();
    let mut id = 0;
    loop {
        id = EnumClipboardFormats(id);
        if id == 0 {
            return Ok(formats);
        }
        let tymed = supported_media(id as u16) & !TYMED_ISTORAGE;
        if id <= u16::MAX as u32 && tymed != 0 && id != object {
            formats.push(Format {
                cf: id as u16,
                target: Vec::new(),
                aspect: DVASPECT_CONTENT,
                index: -1,
                tymed,
            });
        }
    }
}

unsafe fn read_stream(stream: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if [3, 5]
        .into_iter()
        .any(|slot| super::advisory::method(stream, slot).is_none())
    {
        return Err(CLIPBRD_E_BAD_DATA);
    }
    let mut size = 0u64;
    let hr = com_call_slot(stream, 5, 0, 2, &mut size as *mut _ as u64); // Seek(0, END)
    if hr < 0 {
        return Err(hr);
    }
    if size == 0 || size > u32::MAX as u64 {
        return Err(CLIPBRD_E_BAD_DATA);
    }
    let hr = com_call_slot(stream, 5, 0, 0, 0); // Seek(0, SET)
    if hr < 0 {
        return Err(hr);
    }
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    while bytes.len() < size as usize {
        let count = chunk.len().min(size as usize - bytes.len()) as u32;
        let mut read = 0;
        let hr = com_stream_read(stream, chunk.as_mut_ptr().cast(), count, &mut read);
        if hr < 0 {
            return Err(hr);
        }
        if read == 0 || read > count {
            return Err(CLIPBRD_E_BAD_DATA);
        }
        bytes
            .try_reserve(read as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        bytes.extend_from_slice(&chunk[..read as usize]);
    }
    Ok(bytes)
}

// A delayed renderer owns its copy until USER32 accepts the handle. The
// IDataObject may have released its own original or changed clipboard
// ownership from inside a callback by the time we reach SetClipboardData.
struct Pending(Medium);

impl Pending {
    unsafe fn bytes(bytes: &[u8]) -> Result<Self, HRESULT> {
        Ok(Self(Medium {
            tymed: TYMED_HGLOBAL,
            data: alloc_global(bytes)?,
            release: null_mut(),
        }))
    }

    unsafe fn publish(mut self, cf: u32) -> Result<(), HRESULT> {
        if SetClipboardData(cf, self.0.data as usize) == 0 {
            return Err(CLIPBRD_E_CANT_SET);
        }
        self.0 = Medium::default();
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.0.data.is_null() {
            unsafe { ReleaseStgMedium((&mut self.0 as *mut Medium).cast()) };
        }
    }
}

/// Read the nested handle before USER32 releases a METAFILEPICT container.
/// The caller must own the container throughout both operations.
pub(crate) unsafe fn clipboard_metafile(value: usize) -> Option<usize> {
    super::marshal::read_metafile_pict(value)
        .ok()
        .map(|(_, file)| file)
}

unsafe fn duplicate_picture(source: HANDLE) -> Result<Medium, HRESULT> {
    let (metrics, file) =
        super::marshal::read_metafile_pict(source as usize).map_err(|_| CLIPBRD_E_BAD_DATA)?;
    let bits = crate::misc::gdi32::metafile_bits(file).ok_or(CLIPBRD_E_BAD_DATA)?;
    let copy = super::marshal::create_metafile_pict(metrics, &bits).map_err(|_| E_OUTOFMEMORY)?;
    Ok(Medium {
        tymed: TYMED_MFPICT,
        data: copy as HANDLE,
        release: null_mut(),
    })
}

unsafe fn duplicate_gdi(cf: u16, source: HANDLE) -> Result<Medium, HRESULT> {
    let kind = if cf == 0x82 { 2 } else { cf };
    if !matches!(kind, 2 | 9) || source.is_null() {
        return Err(DV_E_TYMED);
    }
    let copy = OleDuplicateData(source, kind, 0);
    if copy.is_null() {
        return Err(CLIPBRD_E_BAD_DATA);
    }
    Ok(Medium {
        tymed: TYMED_GDI,
        data: copy,
        release: null_mut(),
    })
}

unsafe fn request_data(
    data: &ComPtr,
    slot: usize,
    format: &mut FormatEtc,
    medium: &mut Medium,
) -> HRESULT {
    if let Err(hr) = crate::misc::combase::interface::method(data.as_ptr(), slot) {
        return hr;
    }
    com_call_slot(
        data.as_ptr(),
        slot,
        format as *mut _ as u64,
        medium as *mut _ as u64,
        0,
    )
}

unsafe fn source_handle(data: &ComPtr, fmt: &Format) -> Result<Pending, HRESULT> {
    let mut target = fmt.target.clone();
    let mut request = fmt.raw(if target.is_empty() {
        null_mut()
    } else {
        target.as_mut_ptr()
    });
    let requested = if fmt.tymed & TYMED_ISTORAGE != 0 {
        let (backing, storage) = ole_stream::new_compound()?;
        let mut medium = Medium {
            tymed: TYMED_ISTORAGE,
            data: storage.as_ptr(),
            release: null_mut(),
        };
        let mut here = request;
        here.tymed = TYMED_ISTORAGE;
        let hr = request_data(data, 4, &mut here, &mut medium);
        if hr == S_OK {
            return Pending::bytes(&ole_stream::finish_compound(backing, storage)?);
        }
        TYMED_ISTORAGE
    } else if fmt.tymed & TYMED_ISTREAM != 0 {
        let stream = ComPtr::from_raw(memory_stream(&[])).ok_or(E_OUTOFMEMORY)?;
        let mut medium = Medium {
            tymed: TYMED_ISTREAM,
            data: stream.as_ptr(),
            release: null_mut(),
        };
        let mut here = request;
        here.tymed = TYMED_ISTREAM;
        let hr = request_data(data, 4, &mut here, &mut medium);
        if hr == S_OK {
            return Pending::bytes(&read_stream(stream.as_ptr())?);
        }
        TYMED_ISTREAM
    } else if fmt.tymed & TYMED_MFPICT != 0 {
        TYMED_MFPICT
    } else if fmt.tymed & TYMED_GDI != 0 {
        TYMED_GDI
    } else {
        TYMED_HGLOBAL
    };
    request.tymed = requested;
    target.copy_from_slice(&fmt.target);
    let mut medium = Medium::default();
    let hr = request_data(data, 3, &mut request, &mut medium);
    if hr != S_OK {
        return Err(if hr < 0 { hr } else { DV_E_FORMATETC });
    }
    let result = if medium.data.is_null() || medium.tymed != requested {
        log::warn!(
            "ole32: clipboard source returned incompatible TYMED {:#x}",
            medium.tymed
        );
        Err(DV_E_TYMED)
    } else {
        match requested {
            TYMED_MFPICT => duplicate_picture(medium.data).map(Pending),
            TYMED_GDI => duplicate_gdi(fmt.cf, medium.data).map(Pending),
            TYMED_ISTORAGE => {
                ole_stream::serialize(medium.data).and_then(|bytes| Pending::bytes(&bytes))
            }
            TYMED_ISTREAM => read_stream(medium.data).and_then(|bytes| Pending::bytes(&bytes)),
            _ => read_global(medium.data).and_then(|bytes| Pending::bytes(&bytes)),
        }
    };
    // A faulty source must never cause an unsolicited TYMED_FILE deletion.
    if !medium.release.is_null()
        || matches!(
            medium.tymed,
            TYMED_HGLOBAL | TYMED_ISTREAM | TYMED_ISTORAGE | TYMED_GDI | TYMED_MFPICT
        )
    {
        ReleaseStgMedium((&mut medium as *mut Medium).cast());
    }
    result
}

struct Source {
    window: usize,
    object: ComPtr,
    formats: Vec<Format>,
}

thread_local! {
    static OWNER: Cell<usize> = const { Cell::new(0) };
    static SOURCE: RefCell<Option<Rc<Source>>> = const { RefCell::new(None) };
    static MUTATING: Cell<bool> = const { Cell::new(false) };
    static GETTING_DATA: Cell<bool> = const { Cell::new(false) };
}

// Only identity is shared across apartments. Never call an interface while
// holding this lock or borrowing SOURCE (including Release from Drop).
static CURRENT: Mutex<(usize, usize)> = Mutex::new((0, 0));

fn replace_source(next: Option<Rc<Source>>) {
    let identity = next.as_ref().map(|s| (s.window, s.object.as_usize()));
    let previous = SOURCE.with(|slot| slot.replace(next));
    {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(identity) = identity {
            *current = identity;
        } else if previous.as_ref().is_some_and(|old| current.0 == old.window) {
            *current = (0, 0);
        }
    }
    drop(previous);
}

unsafe fn active_source() -> Option<Rc<Source>> {
    let source = SOURCE.with(|slot| slot.borrow().clone())?;
    if GetClipboardOwner() as usize != source.window {
        replace_source(None);
        return None;
    }
    Some(source)
}

unsafe fn render_format(hwnd: HWND, id: u32) -> Result<(), HRESULT> {
    let source = active_source()
        .filter(|s| s.window == hwnd as usize)
        .ok_or(DV_E_FORMATETC)?;
    let format = source
        .formats
        .iter()
        .find(|fmt| fmt.cf as u32 == id)
        .ok_or(DV_E_FORMATETC)?;
    if GETTING_DATA.replace(true) {
        return Err(E_FAIL);
    }
    let result = source_handle(&source.object, format);
    GETTING_DATA.set(false);
    let handle = result?;
    // The guest may have destroyed its own window or replaced the data in GetData.
    if !active_source().is_some_and(|owner| Rc::ptr_eq(&owner, &source)) {
        return Err(CLIPBRD_E_CANT_SET);
    }
    handle.publish(id)
}

unsafe fn render_all(source: &Source) -> Result<(), HRESULT> {
    let mut seen = HashSet::new();
    for fmt in &source.formats {
        if seen.insert(fmt.cf) && GetClipboardData(fmt.cf as u32) == 0 {
            return Err(CLIPBRD_E_CANT_SET);
        }
    }
    Ok(())
}

unsafe extern "win64" fn owner_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_RENDERFORMAT => {
            if let Err(hr) = render_format(hwnd, wp as u32) {
                log::warn!("ole32: WM_RENDERFORMAT {wp:#x} failed, HRESULT {hr:#x}");
            }
            0
        }
        WM_RENDERALLFORMATS => {
            if let Some(source) = active_source().filter(|s| s.window == hwnd as usize) {
                if let Err(hr) = render_all(&source) {
                    log::warn!("ole32: WM_RENDERALLFORMATS failed, HRESULT {hr:#x}");
                }
            }
            0
        }
        WM_DESTROYCLIPBOARD | WM_NCDESTROY => {
            if OWNER.get() == hwnd as usize {
                if msg == WM_NCDESTROY {
                    OWNER.set(0);
                }
                replace_source(None);
            }
            0
        }
        _ => defproc::DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn owner_window() -> Result<HWND, HRESULT> {
    let window = OWNER.get();
    if window != 0 && window::exists(window) {
        return Ok(window as HWND);
    }
    let name = "CLIPBRDWNDCLASS";
    let proc = register_typed_host_wndproc(owner_proc);
    let class_name = class::ClassName::Name(name.into());
    if class::find(&class_name).is_none() {
        class::register(class::ClassDesc {
            name: name.into(),
            style: 0,
            wndproc: proc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            icon_sm: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            unicode: true,
        });
    }
    if !class::find(&class_name).is_some_and(|class| class.wndproc.load(Ordering::Acquire) == proc)
    {
        return Err(E_FAIL);
    }
    let hwnd = window::create_window_w(
        0,
        crate::strings::to_wide_z(name).as_ptr(),
        crate::strings::to_wide_z("ClipboardWindow").as_ptr(),
        0x8400_0000,
        0,
        0,
        0,
        0,
        window::HWND_MESSAGE as HWND,
        0,
        null_mut(),
        null_mut(),
    );
    if hwnd.is_null() {
        return Err(E_FAIL);
    }
    OWNER.set(hwnd as usize);
    Ok(hwnd)
}

pub(super) unsafe fn uninitialize() {
    let hwnd = OWNER.replace(0);
    replace_source(None);
    if hwnd != 0 && window::exists(hwnd) {
        window::DestroyWindow(hwnd as HWND);
    }
}

unsafe fn with_clipboard<T>(
    hwnd: HWND,
    action: impl FnOnce() -> Result<T, HRESULT>,
) -> Result<T, HRESULT> {
    if OpenClipboard(hwnd) == 0 {
        return Err(CLIPBRD_E_CANT_OPEN);
    }
    let result = action();
    if CloseClipboard() == 0 {
        return Err(CLIPBRD_E_CANT_CLOSE);
    }
    result
}

fn mutate(action: impl FnOnce() -> Result<(), HRESULT>) -> HRESULT {
    if GETTING_DATA.get() || MUTATING.replace(true) {
        return CLIPBRD_E_CANT_OPEN;
    }
    let result = action();
    MUTATING.set(false);
    result.map_or_else(|hr| hr, |()| S_OK)
}

unsafe fn put_source(hwnd: HWND, source: Rc<Source>) -> Result<(), HRESULT> {
    let (object, private) = registered_formats();
    let mut seen = HashSet::new();
    for fmt in &source.formats {
        if seen.insert(fmt.cf) {
            // A NULL handle announces deferred rendering and returns NULL even on success.
            SetClipboardData(fmt.cf as u32, 0);
            if IsClipboardFormatAvailable(fmt.cf as u32) == 0 {
                return Err(CLIPBRD_E_CANT_SET);
            }
        }
    }
    publish(private, &encode_formats(&source.formats))?;
    publish(object, &(hwnd as usize).to_le_bytes())?;
    replace_source(Some(source));
    Ok(())
}

pub unsafe extern "win64" fn OleSetClipboard(data: *mut c_void) -> HRESULT {
    if !ole_initialized() {
        return CO_E_NOTINITIALIZED;
    }
    mutate(|| {
        // Preflight before EmptyClipboard. Unsupported sources leave the user's
        // existing data intact. Publishing our own live proxy would recurse.
        let source = if !data.is_null() {
            if [1, 2, 8]
                .into_iter()
                .any(|slot| super::advisory::method(data, slot).is_none())
            {
                return Err(E_INVALIDARG);
            }
            if data.cast::<*const usize>().read_unaligned() == snapshot_vtable() {
                log::warn!("ole32: republishing a clipboard snapshot is unsupported");
                return Err(E_INVALIDARG);
            }
            let object = ComPtr::retain(data).ok_or(E_INVALIDARG)?;
            let formats = source_formats(&object)?;
            Some((object, formats))
        } else {
            None
        };
        if !ole_initialized() {
            return Err(CO_E_NOTINITIALIZED);
        }
        let hwnd = owner_window()?;
        with_clipboard(hwnd, || {
            if EmptyClipboard() == 0 {
                return Err(CLIPBRD_E_CANT_EMPTY);
            }
            replace_source(None);
            if let Some((object, formats)) = source {
                let next = Rc::new(Source {
                    window: hwnd as usize,
                    object,
                    formats,
                });
                if let Err(hr) = put_source(hwnd, next) {
                    EmptyClipboard();
                    return Err(hr);
                }
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn OleIsCurrentClipboard(data: *mut c_void) -> HRESULT {
    if data.is_null() {
        return S_FALSE;
    }
    GetClipboardSequenceNumber(); // Refresh externally changed pasteboard ownership.
    let _ = active_source();
    let owner = GetClipboardOwner() as usize;
    let current = *CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if owner != 0 && current == (owner, data as usize) {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn OleFlushClipboard() -> HRESULT {
    if !ole_initialized() {
        return E_FAIL;
    }
    mutate(|| {
        GetClipboardSequenceNumber();
        let Some(source) = active_source() else {
            let owner = GetClipboardOwner() as usize;
            let current = *CURRENT.lock().unwrap_or_else(|e| e.into_inner());
            if owner != 0 && owner == current.0 {
                log::warn!("ole32: OleFlushClipboard requires the publishing apartment");
                return Err(E_FAIL);
            }
            return Ok(());
        };
        with_clipboard(source.window as HWND, || {
            if GetClipboardOwner() as usize != source.window {
                replace_source(None);
                return Ok(());
            }
            // Fetching the pending handles asks USER32 to send WM_RENDERFORMAT.
            // Keep the source on failure so the caller can retry a delayed medium.
            render_all(&source)?;
            if !active_source().is_some_and(|s| Rc::ptr_eq(&source, &s)) {
                return Err(CLIPBRD_E_CANT_SET);
            }
            publish(registered_formats().0, &0usize.to_le_bytes())?;
            replace_source(None);
            Ok(())
        })
    })
}

// The clipboard owns no reference to a returned IDataObject. Reuse it only
// while callers still hold it and the clipboard sequence has not advanced.
struct Snapshot {
    data: OnceLock<ComPtr>,
    apartment: std::thread::ThreadId,
}

type SnapshotObj = ComObj<Snapshot>;
static LATEST: Mutex<Option<(u32, usize)>> = Mutex::new(None);

unsafe extern "win64" fn snapshot_qi(
    this: *mut SnapshotObj,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_DATA_OBJECT])
}

unsafe extern "win64" fn snapshot_release(this: *mut SnapshotObj) -> u32 {
    let last = {
        let mut latest = LATEST.lock().unwrap_or_else(|e| e.into_inner());
        let left = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 && latest.is_some_and(|(_, ptr)| ptr == this as usize) {
            *latest = None;
        }
        left
    };
    if last == 0 {
        // The cached COM pointer's Release can itself call OleGetClipboard.
        drop(Box::from_raw(this));
    }
    last
}

unsafe fn delegate(
    snapshot: &Snapshot,
    slot: usize,
    format: &mut FormatEtc,
    medium: &mut Medium,
) -> HRESULT {
    if snapshot.apartment != std::thread::current().id() {
        return DV_E_FORMATETC;
    }
    if snapshot.data.get().is_none() {
        if let Some(source) = active_source() {
            // AddRef may reenter. Never perform it inside get_or_init.
            if let Some(object) = ComPtr::retain(source.object.as_ptr()) {
                let _ = snapshot.data.set(object);
            }
        }
    }
    let Some(object) = snapshot.data.get() else {
        return DV_E_FORMATETC;
    };
    request_data(object, slot, format, medium)
}

unsafe fn rendered_medium(fmt: &Format, medium: &mut Medium, here: bool) -> Result<(), HRESULT> {
    if (!here && fmt.index != -1) || IsClipboardFormatAvailable(fmt.cf as u32) == 0 {
        return Err(DV_E_FORMATETC);
    }
    let allowed = supported_media(fmt.cf);
    if allowed == 0 {
        log::warn!(
            "ole32: unsupported clipboard handle for format {:#x}",
            fmt.cf
        );
        return Err(DV_E_TYMED);
    }
    let formats = clipboard_formats()?;
    let supported = if let Some(item) = formats.iter().find(|item| item.cf == fmt.cf) {
        if item.target.is_empty() != fmt.target.is_empty()
            || [4, 6, 8]
                .into_iter()
                .any(|field| target_name(&item.target, field) != target_name(&fmt.target, field))
        {
            return Err(DV_E_FORMATETC);
        }
        item.tymed & allowed
    } else {
        allowed & !TYMED_ISTORAGE
    };
    let requested = if here { medium.tymed } else { fmt.tymed };
    let mut mask = requested & supported;
    if mask == 0 && supported & BYTE_MEDIA != 0 {
        // Any flat medium can supply the other flat medium. IStorage also
        // exposes flat bytes. Its inverse requires a checked compound file.
        mask = requested & BYTE_MEDIA;
    }
    if mask == 0
        || (here && !matches!(medium.tymed, TYMED_HGLOBAL | TYMED_ISTREAM | TYMED_ISTORAGE))
    {
        log::warn!("ole32: unsupported requested clipboard TYMED {requested:#x}");
        return Err(DV_E_TYMED);
    }
    if here && mask == TYMED_ISTORAGE && supported & TYMED_ISTORAGE == 0 {
        return Err(E_FAIL);
    }
    let handle = GetClipboardData(fmt.cf as u32) as HANDLE;
    if handle.is_null() {
        return Err(DV_E_FORMATETC);
    }
    if mask == TYMED_MFPICT {
        *medium = duplicate_picture(handle)?;
        return Ok(());
    }
    if mask == TYMED_GDI {
        *medium = duplicate_gdi(fmt.cf, handle)?;
        return Ok(());
    }
    let bytes = read_global(handle)?;
    if here {
        if medium.data.is_null() {
            return Err(E_INVALIDARG);
        }
        if mask == TYMED_HGLOBAL {
            return write_global(medium.data, &bytes);
        }
        if mask == TYMED_ISTORAGE {
            let copy = ole_stream::deserialize(&bytes).map_err(|_| E_FAIL)?;
            return ole_stream::transfer_compound(&copy, medium.data);
        }
        if super::advisory::method(medium.data, 4).is_none() {
            return Err(E_INVALIDARG);
        }
        let size = u32::try_from(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
        let mut written = 0;
        let hr = com_stream_write(medium.data, bytes.as_ptr().cast(), size, &mut written);
        if hr < 0 {
            return Err(hr);
        }
        if written != size {
            return Err(E_FAIL);
        }
    } else if mask & TYMED_HGLOBAL != 0 {
        *medium = Medium {
            tymed: TYMED_HGLOBAL,
            data: alloc_global(&bytes)?,
            release: null_mut(),
        };
    } else if mask & TYMED_ISTREAM != 0 {
        let stream = memory_stream(&bytes);
        if stream.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        *medium = Medium {
            tymed: TYMED_ISTREAM,
            data: stream,
            release: null_mut(),
        };
    } else {
        let storage = ole_stream::deserialize(&bytes).map_err(|_| E_FAIL)?;
        *medium = Medium {
            tymed: TYMED_ISTORAGE,
            data: storage.into_raw(),
            release: null_mut(),
        };
    }
    Ok(())
}

unsafe fn get_data(
    this: *mut SnapshotObj,
    fmt: *const FormatEtc,
    output: *mut Medium,
    here: bool,
) -> HRESULT {
    if !super::advisory::writable(output) {
        return E_INVALIDARG;
    }
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_INVALIDARG;
    };
    let request = match super::data_cache::owned_format(fmt) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let mut medium = if here {
        output.read_unaligned()
    } else {
        output.write_unaligned(Medium::default());
        Medium::default()
    };
    if GETTING_DATA.get() {
        return CLIPBRD_E_CANT_OPEN;
    }
    let result = with_clipboard(null_mut(), || {
        let mut forwarded = medium;
        // FORMATETC includes a mutable target pointer. A failed GetData
        // must not be able to rewrite the size or offsets used by fallback.
        let mut delegated = request.clone();
        let mut format = super::data_cache::caller_format(&mut delegated);
        GETTING_DATA.set(true);
        let hr = delegate(
            &(*this).inner,
            if here { 4 } else { 3 },
            &mut format,
            &mut forwarded,
        );
        GETTING_DATA.set(false);
        if hr >= 0 {
            medium = forwarded;
            return Ok(hr);
        }
        rendered_medium(&request, &mut medium, here)?;
        Ok(S_OK)
    });
    match result {
        Ok(hr) => {
            output.write_unaligned(medium);
            hr
        }
        Err(hr) => {
            if !here
                && (matches!(
                    medium.tymed,
                    TYMED_HGLOBAL | TYMED_ISTREAM | TYMED_ISTORAGE | TYMED_GDI | TYMED_MFPICT
                ) || !medium.release.is_null())
            {
                ReleaseStgMedium((&mut medium as *mut Medium).cast());
            }
            hr
        }
    }
}

unsafe extern "win64" fn snapshot_data(
    this: *mut SnapshotObj,
    fmt: *const FormatEtc,
    out: *mut Medium,
) -> HRESULT {
    get_data(this, fmt, out, false)
}

unsafe extern "win64" fn snapshot_data_here(
    this: *mut SnapshotObj,
    fmt: *const FormatEtc,
    out: *mut Medium,
) -> HRESULT {
    get_data(this, fmt, out, true)
}

unsafe extern "win64" fn snapshot_query(_this: *mut SnapshotObj, fmt: *const FormatEtc) -> HRESULT {
    if fmt.is_null()
        || inaccessible(fmt as usize, std::mem::size_of::<FormatEtc>(), false).is_some()
    {
        return E_INVALIDARG;
    }
    let fmt = fmt.read_unaligned();
    if fmt.aspect != DVASPECT_CONTENT || fmt.index != -1 {
        return DV_E_FORMATETC;
    }
    if IsClipboardFormatAvailable(fmt.cf as u32) == 0 {
        return DV_E_CLIPFORMAT;
    }
    S_OK
}

unsafe extern "win64" fn snapshot_canonical(
    _this: *mut SnapshotObj,
    input: *const FormatEtc,
    out: *mut FormatEtc,
) -> HRESULT {
    if input.is_null()
        || inaccessible(input as usize, std::mem::size_of::<FormatEtc>(), false).is_some()
        || !super::advisory::writable(out)
    {
        return E_INVALIDARG;
    }
    // There is no new target device for DATA_S_SAMEFORMATETC. In
    // particular, a caller freeing the output must not free its input.
    if !std::ptr::eq(input, out) {
        let mut format = input.read_unaligned();
        format.ptd = null_mut();
        out.write_unaligned(format);
    }
    DATA_S_SAMEFORMATETC
}

// The Wine 12 clipboard object's SetData and advisory slots explicitly
// reject writes and subscriptions. In particular fRelease never authorizes
// ownership transfer on this error. Forwarding these methods would let a
// reader mutate the original publisher or keep its sink alive past flush.
unsafe extern "win64" fn snapshot_set(
    _this: *mut SnapshotObj,
    _fmt: *const FormatEtc,
    _med: *mut Medium,
    transfer: BOOL,
) -> HRESULT {
    log::warn!(
        "ole32!OleGetClipboard: read-only IDataObject rejected SetData (fRelease={transfer})"
    );
    E_NOTIMPL
}

unsafe extern "win64" fn snapshot_enum(
    _this: *mut SnapshotObj,
    dir: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !super::advisory::writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if dir != DATADIR_GET {
        log::warn!("ole32!OleGetClipboard: EnumFormatEtc supports DATADIR_GET only ({dir})");
        return E_NOTIMPL;
    }
    if GETTING_DATA.get() {
        return CLIPBRD_E_CANT_OPEN;
    }
    match with_clipboard(null_mut(), || clipboard_formats()) {
        Ok(formats) => {
            out.write_unaligned(new_enumerator(Arc::new(formats), 0));
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn snapshot_advise(
    _this: *mut SnapshotObj,
    _fmt: *const FormatEtc,
    flags: u32,
    _sink: *mut c_void,
    connection: *mut u32,
) -> HRESULT {
    if super::advisory::writable(connection) {
        connection.write_unaligned(0);
    }
    log::warn!("ole32!OleGetClipboard: clipboard snapshots cannot DAdvise (flags={flags:#x})");
    E_NOTIMPL
}

unsafe extern "win64" fn snapshot_unadvise(_this: *mut SnapshotObj, connection: u32) -> HRESULT {
    log::warn!("ole32!OleGetClipboard: no advisory service for DUnadvise (cookie={connection})");
    E_NOTIMPL
}

unsafe extern "win64" fn snapshot_enum_advise(
    _this: *mut SnapshotObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if super::advisory::writable(out) {
        out.write_unaligned(null_mut());
    }
    log::warn!("ole32!OleGetClipboard: no advisory service for EnumDAdvise");
    E_NOTIMPL
}

fn snapshot_vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            snapshot_qi as *const () as usize,
            com_add_ref::<Snapshot> as *const () as usize,
            snapshot_release as *const () as usize,
            snapshot_data as *const () as usize,
            snapshot_data_here as *const () as usize,
            snapshot_query as *const () as usize,
            snapshot_canonical as *const () as usize,
            snapshot_set as *const () as usize,
            snapshot_enum as *const () as usize,
            snapshot_advise as *const () as usize,
            snapshot_unadvise as *const () as usize,
            snapshot_enum_advise as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn OleGetClipboard(out: *mut *mut c_void) -> HRESULT {
    if !super::advisory::writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let sequence = GetClipboardSequenceNumber();
    let table = snapshot_vtable();
    let apartment = std::thread::current().id();
    let mut latest = LATEST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((seq, ptr)) = *latest {
        let cached = ptr as *mut SnapshotObj;
        if seq == sequence && (*cached).inner.apartment == apartment {
            SnapshotObj::add_ref(cached);
            out.write_unaligned(cached.cast());
            return S_OK;
        }
    }
    let snapshot = SnapshotObj::new(
        table,
        Snapshot {
            data: OnceLock::new(),
            apartment,
        },
    );
    *latest = Some((sequence, snapshot as usize));
    out.write_unaligned(snapshot.cast());
    S_OK
}

// IMallocSpy and IAdviseSink callbacks may reenter Next, Skip or Reset.
// Reserve a range before making those calls. Roll it back on failure only
// if the cursor has not changed in the meantime, even if another operation
// has returned it to the same numeric position.
pub(super) struct EnumCursor(Mutex<(usize, u64)>);

pub(super) struct Reservation {
    pub(super) start: usize,
    pub(super) count: usize,
    generation: u64,
}

impl EnumCursor {
    pub(super) fn new(position: usize) -> Self {
        Self(Mutex::new((position, 0)))
    }

    pub(super) fn position(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0
    }

    pub(super) fn reserve(&self, requested: u32, length: usize) -> Reservation {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let start = state.0.min(length);
        let count = (length - start).min(requested as usize);
        if count != 0 {
            state.0 = start + count;
            state.1 = state.1.wrapping_add(1);
        }
        Reservation {
            start,
            count,
            generation: state.1,
        }
    }

    pub(super) fn rollback(&self, range: &Reservation) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if range.count != 0 && state.1 == range.generation {
            state.0 = range.start;
            state.1 = state.1.wrapping_add(1);
        }
    }

    pub(super) fn skip(&self, requested: u32, length: usize) -> HRESULT {
        if self.reserve(requested, length).count == requested as usize {
            S_OK
        } else {
            S_FALSE
        }
    }

    pub(super) fn reset(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.0 = 0;
        state.1 = state.1.wrapping_add(1);
    }
}

// Unlike the general shell enumerator, this one owns all device data and
// returns a separate CoTaskMem allocation for each FORMATETC::ptd.
struct Enumerator {
    formats: Arc<Vec<Format>>,
    position: EnumCursor,
}

type EnumObj = ComObj<Enumerator>;

unsafe extern "win64" fn enum_qi(
    this: *mut EnumObj,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_ENUM_FORMAT_ETC])
}

unsafe extern "win64" fn enum_next(
    this: *mut EnumObj,
    requested: u32,
    out: *mut FormatEtc,
    fetched: *mut u32,
) -> HRESULT {
    enum_next_with_allocator(this, requested, out, fetched, |n| CoTaskMemAlloc(n).cast())
}

unsafe fn enum_next_with_allocator(
    this: *mut EnumObj,
    requested: u32,
    out: *mut FormatEtc,
    fetched: *mut u32,
    mut allocate: impl FnMut(usize) -> *mut u8,
) -> HRESULT {
    if !fetched.is_null() {
        if !super::advisory::writable(fetched) {
            return E_INVALIDARG;
        }
        fetched.write_unaligned(0);
    } else if requested > 1 {
        return E_INVALIDARG;
    }
    if !super::advisory::writable(out) {
        return E_INVALIDARG;
    }
    // A reentrant allocator can also release the caller's last reference.
    let Some(_pin) = ComPtr::retain(this.cast()) else {
        return E_INVALIDARG;
    };
    let inner = &(*this).inner;
    let range = inner.position.reserve(requested, inner.formats.len());
    let length = range.count * std::mem::size_of::<FormatEtc>();
    let available = || {
        (length == 0 || inaccessible(out as usize, length, true).is_none())
            && (fetched.is_null() || super::advisory::writable(fetched))
    };
    let mut staged = Vec::<FormatEtc>::new();
    let mut result = if range.count == requested as usize {
        S_OK
    } else {
        S_FALSE
    };
    if !available() {
        result = E_INVALIDARG;
    } else if staged.try_reserve_exact(range.count).is_err() {
        result = E_OUTOFMEMORY;
    } else {
        // Keep all task-allocated targets private until the whole range
        // succeeds, so a failing allocation cannot expose a dangling ptd.
        for format in &inner.formats[range.start..range.start + range.count] {
            let mut target = null_mut();
            if !format.target.is_empty() {
                target = allocate(format.target.len());
                if target.is_null() {
                    result = E_OUTOFMEMORY;
                    break;
                }
                copy_nonoverlapping(format.target.as_ptr(), target, format.target.len());
            }
            staged.push(format.raw(target));
        }
    }
    if result >= 0 && !available() {
        result = E_INVALIDARG;
    }
    if result < 0 {
        inner.position.rollback(&range);
        for entry in staged {
            if !entry.ptd.is_null() {
                CoTaskMemFree(entry.ptd.cast());
            }
        }
        return result;
    }
    for (index, entry) in staged.into_iter().enumerate() {
        out.add(index).write_unaligned(entry);
    }
    if !fetched.is_null() {
        fetched.write_unaligned(range.count as u32);
    }
    result
}

unsafe extern "win64" fn enum_skip(this: *mut EnumObj, count: u32) -> HRESULT {
    let inner = &(*this).inner;
    inner.position.skip(count, inner.formats.len())
}

unsafe extern "win64" fn enum_reset(this: *mut EnumObj) -> HRESULT {
    (*this).inner.position.reset();
    S_OK
}

unsafe extern "win64" fn enum_clone(this: *mut EnumObj, out: *mut *mut c_void) -> HRESULT {
    if !super::advisory::writable(out) {
        return E_INVALIDARG;
    }
    let inner = &(*this).inner;
    out.write_unaligned(new_enumerator(
        Arc::clone(&inner.formats),
        inner.position.position(),
    ));
    S_OK
}

pub(super) fn new_enumerator(formats: Arc<Vec<Format>>, position: usize) -> *mut c_void {
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<Enumerator> as *const () as usize,
            com_release::<Enumerator> as *const () as usize,
            enum_next as *const () as usize,
            enum_skip as *const () as usize,
            enum_reset as *const () as usize,
            enum_clone as *const () as usize,
        ]
    });
    EnumObj::new(
        table,
        Enumerator {
            formats,
            position: EnumCursor::new(position),
        },
    )
    .cast()
}

#[cfg(test)]
mod tests {
    use super::super::{OleInitialize, OleUninitialize};
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw};
    use crate::misc::gdi32;
    use std::ptr::{addr_of, addr_of_mut};

    const TEXT: &[u8] = b"test clip\0";
    const TARGET: &[u8] = &[16, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, b'A', 0, 0, 0];

    // Only the private USER32 clipboard is used. The guard runs before the
    // first clipboard operation, including on a machine with an active UI.
    fn isolated(body: impl FnOnce() + Send + 'static) {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::clipboard_sync_enabled());
        std::thread::spawn(body).join().unwrap();
    }

    struct Mock {
        formats: Arc<Vec<Format>>,
        text: HANDLE,
        calls: Cell<u32>,
        reentered: Cell<bool>,
        fail: Cell<bool>,
        here: Cell<bool>,
    }

    impl Drop for Mock {
        fn drop(&mut self) {
            unsafe {
                GlobalFree(self.text);
            }
        }
    }

    unsafe extern "win64" fn mock_get(
        this: *mut ComObj<Mock>,
        fmt: *const FormatEtc,
        out: *mut Medium,
    ) -> HRESULT {
        let object = &(*this).inner;
        object.calls.set(object.calls.get() + 1);
        object
            .reentered
            .set(OleIsCurrentClipboard(this.cast()) == S_OK);
        let fmt = fmt.read_unaligned();
        if object.fail.get() {
            if !fmt.ptd.is_null() {
                fmt.ptd.cast::<u32>().write_unaligned(0);
            }
            return DV_E_FORMATETC;
        }
        if !object
            .formats
            .iter()
            .any(|f| f.cf == fmt.cf && f.tymed & fmt.tymed != 0)
        {
            return DV_E_FORMATETC;
        }
        let medium = if fmt.tymed == TYMED_ISTREAM {
            Medium {
                tymed: TYMED_ISTREAM,
                data: memory_stream(b"stream"),
                release: null_mut(),
            }
        } else if fmt.tymed == TYMED_ISTORAGE {
            let Ok((_backing, storage)) = ole_stream::new_compound() else {
                return E_FAIL;
            };
            let hr = super::super::SetConvertStg(storage.as_ptr(), TRUE);
            if hr < 0 {
                return hr;
            }
            Medium {
                tymed: TYMED_ISTORAGE,
                data: storage.into_raw(),
                release: null_mut(),
            }
        } else if fmt.tymed == TYMED_MFPICT {
            let hicon = crate::user32::cursor::LoadIconW(null_mut(), 32512usize as *const u16);
            let picture = super::super::OleMetafilePictFromIconAndLabel(
                hicon,
                std::ptr::null(),
                std::ptr::null(),
                0,
            );
            if picture.is_null() {
                return E_FAIL;
            }
            Medium {
                tymed: TYMED_MFPICT,
                data: picture,
                release: null_mut(),
            }
        } else if fmt.tymed == TYMED_GDI {
            let handle = match fmt.cf {
                2 => gdi32::CreateBitmap(2, 1, 1, 32, PIXELS.as_ptr()),
                9 => gdi32::CreatePalette(COLORS.as_ptr()),
                _ => return DV_E_TYMED,
            };
            if handle == 0 {
                return E_FAIL;
            }
            Medium {
                tymed: TYMED_GDI,
                data: handle as HANDLE,
                release: null_mut(),
            }
        } else {
            ComObj::add_ref(this);
            Medium {
                tymed: TYMED_HGLOBAL,
                data: object.text,
                release: this.cast(),
            }
        };
        out.write_unaligned(medium);
        S_OK
    }

    const PIXELS: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    const COLORS: [u8; 12] = [0, 3, 2, 0, 9, 8, 7, 0, 6, 5, 4, 0];

    unsafe extern "win64" fn mock_here(
        this: *mut ComObj<Mock>,
        fmt: *const FormatEtc,
        out: *mut Medium,
    ) -> HRESULT {
        if (*this).inner.here.get() && fmt.read_unaligned().tymed == TYMED_ISTORAGE {
            return super::super::SetConvertStg(out.read_unaligned().data, TRUE);
        }
        DV_E_FORMATETC
    }

    unsafe extern "win64" fn mock_enum(
        this: *mut ComObj<Mock>,
        dir: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if dir != DATADIR_GET {
            return E_NOTIMPL;
        }
        out.write_unaligned(new_enumerator(Arc::clone(&(*this).inner.formats), 0));
        S_OK
    }

    unsafe fn mock(formats: Vec<Format>) -> *mut ComObj<Mock> {
        static TABLE: OnceLock<[usize; 12]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            let mut table = [0usize; 12];
            table[1] = com_add_ref::<Mock> as *const () as usize;
            table[2] = com_release::<Mock> as *const () as usize;
            table[3] = mock_get as *const () as usize;
            table[4] = mock_here as *const () as usize;
            table[8] = mock_enum as *const () as usize;
            table
        });
        ComObj::new(
            table,
            Mock {
                formats: Arc::new(formats),
                text: alloc_global(TEXT).unwrap(),
                calls: Cell::new(0),
                reentered: Cell::new(false),
                fail: Cell::new(false),
                here: Cell::new(false),
            },
        )
    }

    fn format(cf: u16, tymed: u32) -> Format {
        Format {
            cf,
            target: Vec::new(),
            aspect: DVASPECT_CONTENT,
            index: -1,
            tymed,
        }
    }

    unsafe fn snapshot() -> *mut c_void {
        let mut result = [0u8; 10];
        let out = result.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(OleGetClipboard(out), S_OK);
        out.read_unaligned()
    }

    #[test]
    fn clipboard_named_abi_and_uninitialized_state() {
        isolated(|| unsafe {
            type ObjectFn = unsafe extern "win64" fn(*mut c_void) -> HRESULT;
            type GetFn = unsafe extern "win64" fn(*mut *mut c_void) -> HRESULT;
            type FlushFn = unsafe extern "win64" fn() -> HRESULT;
            macro_rules! registered {
                ($name:ident, $sig:ty) => {{
                    let declared: $sig = $name;
                    let addr = crate::lookup("ole32.dll", stringify!($name)).unwrap();
                    assert_eq!(addr, declared as *const ());
                    std::mem::transmute::<*const (), $sig>(addr)
                }};
            }
            let set = registered!(OleSetClipboard, ObjectFn);
            let get = registered!(OleGetClipboard, GetFn);
            let current = registered!(OleIsCurrentClipboard, ObjectFn);
            let flush = registered!(OleFlushClipboard, FlushFn);
            assert_eq!(set(null_mut()), CO_E_NOTINITIALIZED);
            assert_eq!(flush(), E_FAIL);
            assert_eq!(current(null_mut()), S_FALSE);
            assert_eq!(get(null_mut()), E_INVALIDARG);
            let mut first = null_mut();
            assert_eq!(get(&mut first), S_OK);
            assert_eq!(current(first), S_FALSE);
            assert_eq!(first, snapshot());
            assert_eq!(com_call_release(first), 1);
            assert_eq!(com_call_release(first), 0);
            assert!(!ole_initialized());
        });
    }

    #[test]
    fn clipboard_lazy_binding_render_flush_and_independent_copies() {
        isolated(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let src = mock(vec![format(1, TYMED_HGLOBAL)]);
            assert_eq!(OleSetClipboard(src.cast()), S_OK);
            assert_eq!(OleIsCurrentClipboard(src.cast()), S_OK);
            let window = GetClipboardOwner() as usize;
            assert!(window::exists(window));
            let before = snapshot();
            assert_eq!(OleIsCurrentClipboard(before), S_FALSE);
            assert_eq!(ComObj::ref_count(src), 2);
            let mut request = [0u8; 34];
            let fmt = request.as_mut_ptr().add(1).cast::<FormatEtc>();
            fmt.write_unaligned(format(1, super::super::TYMED_FILE).raw(null_mut()));
            assert_eq!(com_call_slot(before, 5, fmt as u64, 0, 0), S_OK);
            assert_eq!((*src).inner.calls.get(), 0);
            let mut invalid = format(1, TYMED_HGLOBAL).raw(null_mut());
            invalid.index = 3;
            assert_eq!(
                com_call_slot(before, 5, &invalid as *const _ as u64, 0, 0),
                DV_E_FORMATETC
            );
            fmt.write_unaligned(format(1, TYMED_HGLOBAL).raw(null_mut()));
            let mut buffer = [0xa5u8; 26];
            let out = buffer.as_mut_ptr().add(1).cast::<Medium>();
            assert_eq!(com_call_slot(before, 3, fmt as u64, out as u64, 0), S_OK);
            assert_eq!(out.read_unaligned().release, src.cast());
            assert_eq!(ComObj::ref_count(src), 4);
            ReleaseStgMedium(out.cast());
            assert_eq!(ComObj::ref_count(src), 3);
            assert_eq!((*src).inner.calls.get(), 1);
            assert_eq!(OpenClipboard(null_mut()), TRUE);
            let rendered = GetClipboardData(1) as HANDLE;
            assert_ne!(rendered, (*src).inner.text);
            assert_eq!(read_global(rendered).unwrap(), TEXT);
            let object = GetClipboardData(registered_formats().0) as HANDLE;
            assert_eq!(read_global(object).unwrap(), window.to_le_bytes());
            assert_eq!(CloseClipboard(), TRUE);
            assert!((*src).inner.reentered.get());
            assert_eq!((*src).inner.calls.get(), 2);
            assert_eq!(OleFlushClipboard(), S_OK);
            assert_eq!((*src).inner.calls.get(), 2);
            assert_eq!(OleIsCurrentClipboard(src.cast()), S_FALSE);
            assert_eq!(ComObj::ref_count(src), 2);
            let after = snapshot();
            assert_ne!(after, before);
            assert_eq!(com_call_release(before), 0);
            assert_eq!(ComObj::ref_count(src), 1);
            assert_eq!(com_call_slot(after, 3, fmt as u64, out as u64, 0), S_OK);
            let copy = out.read_unaligned();
            assert_eq!(copy.tymed, TYMED_HGLOBAL);
            assert!(copy.release.is_null());
            assert_ne!(copy.data, rendered);
            assert_eq!(read_global(copy.data).unwrap(), TEXT);
            ReleaseStgMedium(out.cast());
            fmt.write_unaligned(format(1, TYMED_ISTREAM).raw(null_mut()));
            assert_eq!(com_call_slot(after, 3, fmt as u64, out as u64, 0), S_OK);
            assert_eq!(read_stream(out.read_unaligned().data).unwrap(), TEXT);
            ReleaseStgMedium(out.cast());
            let invalid = std::ptr::dangling_mut::<c_void>();
            assert_eq!(read_stream(invalid), Err(CLIPBRD_E_BAD_DATA));
            out.write_unaligned(Medium {
                tymed: TYMED_ISTREAM,
                data: invalid,
                release: null_mut(),
            });
            assert_eq!(
                com_call_slot(after, 4, fmt as u64, out as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(out.read_unaligned().data, invalid);
            let small = alloc_global(b"a").unwrap();
            out.write_unaligned(Medium {
                tymed: TYMED_HGLOBAL,
                data: small,
                release: null_mut(),
            });
            assert_eq!(com_call_slot(after, 4, fmt as u64, out as u64, 0), E_FAIL);
            assert_eq!(read_global(small).unwrap(), b"a");
            ReleaseStgMedium(out.cast());
            assert_eq!(buffer[0], 0xa5);
            assert_eq!(buffer[25], 0xa5);
            assert_eq!(com_call_release(after), 0);
            assert_eq!(com_call_release(src.cast()), 0);
            assert_eq!(OleSetClipboard(null_mut()), S_OK);
            OleUninitialize();
            assert!(!window::exists(window));
        });
    }

    #[test]
    fn format_enum_allocates_after_unlock_and_rolls_back_only_its_own_range() {
        unsafe {
            let mut first = format(1, TYMED_HGLOBAL);
            first.target = TARGET.to_vec();
            let mut second = first.clone();
            second.cf = 13;
            let formats = Arc::new(vec![first, second, format(7, TYMED_HGLOBAL)]);
            let iter = new_enumerator(formats, 0).cast::<EnumObj>();
            let mut result = [0xa5u8; 66];
            let out = result.as_mut_ptr().add(1).cast::<FormatEtc>();
            let mut fetched = 42;
            let mut calls = 0;
            let cursor = &(*iter).inner.position;
            assert_eq!(
                enum_next_with_allocator(iter, 2, out, &mut fetched, |length| {
                    assert_eq!(cursor.position(), 2);
                    calls += 1;
                    if calls == 2 {
                        return null_mut();
                    }
                    CoTaskMemAlloc(length).cast()
                }),
                E_OUTOFMEMORY
            );
            assert_eq!((calls, fetched, cursor.position()), (2, 0, 0));
            assert!(result.iter().all(|&b| b == 0xa5));
            assert_eq!(
                enum_next_with_allocator(iter, 2, out, &mut fetched, |_| {
                    assert_eq!(enum_reset(iter), S_OK);
                    assert_eq!(enum_skip(iter, 2), S_OK);
                    null_mut()
                }),
                E_OUTOFMEMORY
            );
            // The nested Reset plus Skip put the cursor at the same
            // numerical position but supersede the failed reservation.
            assert_eq!((fetched, cursor.position()), (0, 2));
            assert_eq!(enum_next(iter, 1, out, null_mut()), S_OK);
            assert_eq!(out.read_unaligned().cf, 7);
            assert_eq!(enum_next(iter, 1, out, null_mut()), S_FALSE);
            assert_eq!(enum_reset(iter), S_OK);
            assert_eq!(enum_next(iter, 2, out, &mut fetched), S_OK);
            assert_eq!(fetched, 2);
            let a = out.read_unaligned();
            let b = out.add(1).read_unaligned();
            assert_eq!((a.cf, b.cf), (1, 13));
            assert_ne!(a.ptd, b.ptd);
            assert_eq!(copy_target(a.ptd).unwrap(), TARGET);
            assert_eq!(copy_target(b.ptd).unwrap(), TARGET);
            CoTaskMemFree(a.ptd.cast());
            CoTaskMemFree(b.ptd.cast());
            assert_eq!((result[0], result[65]), (0xa5, 0xa5));
            assert_eq!(com_call_release(iter.cast()), 0);
        }
    }

    #[test]
    fn format_enum_holds_its_own_reference_across_allocator_reentry() {
        unsafe {
            let mut first = format(1, TYMED_HGLOBAL);
            first.target = TARGET.to_vec();
            let iter = new_enumerator(Arc::new(vec![first]), 0).cast::<EnumObj>();
            let mut out = FormatEtc::default();
            assert_eq!(
                enum_next_with_allocator(iter, 1, &mut out, null_mut(), |size| {
                    assert_eq!(com_call_release(iter.cast()), 1);
                    CoTaskMemAlloc(size).cast()
                }),
                S_OK
            );
            // The function released its temporary pin before returning.
            // The caller still owns the returned target independently.
            assert_eq!(copy_target(out.ptd).unwrap(), TARGET);
            CoTaskMemFree(out.ptd.cast());
        }
    }

    #[test]
    fn format_enum_invalid_outputs_do_not_consume_entries() {
        unsafe {
            let iter =
                new_enumerator(Arc::new(vec![format(1, TYMED_HGLOBAL)]), 0).cast::<EnumObj>();
            let mut out = FormatEtc::default();
            let mut fetched = 33;
            assert_eq!(enum_next(iter, 2, &mut out, null_mut()), E_INVALIDARG);
            assert_eq!(
                enum_next(iter, 1, &mut out, std::ptr::dangling_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                enum_next(iter, 1, std::ptr::dangling_mut(), &mut fetched),
                E_INVALIDARG
            );
            assert_eq!(fetched, 0);
            assert_eq!(enum_clone(iter, std::ptr::dangling_mut()), E_INVALIDARG);
            assert_eq!(enum_next(iter, 1, &mut out, &mut fetched), S_OK);
            assert_eq!((out.cf, fetched), (1, 1));
            assert_eq!(com_call_release(iter.cast()), 0);
            assert_eq!(OleGetClipboard(std::ptr::dangling_mut()), E_INVALIDARG);
        }
    }

    #[test]
    fn clipboard_target_devices_are_deep_copied_and_stream_flush_retries() {
        isolated(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let id = RegisterClipboardFormatW(crate::strings::to_wide_z("Ole test stream").as_ptr())
                as u16;
            let mut stream = format(id, TYMED_ISTREAM);
            stream.target = TARGET.to_vec();
            let src = mock(vec![format(1, TYMED_HGLOBAL), stream]);
            assert_eq!(OleSetClipboard(src.cast()), S_OK);
            let proxy = snapshot();
            let mut iter = null_mut::<c_void>();
            assert_eq!(
                com_call_slot(proxy, 8, 1, &mut iter as *mut _ as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(iter, 4, 1, 0, 0), S_OK);
            let mut cloned = null_mut::<c_void>();
            assert_eq!(
                com_call_slot(iter, 6, &mut cloned as *mut _ as u64, 0, 0),
                S_OK
            );
            let mut requested = FormatEtc::default();
            assert_eq!(
                com_call_slot(iter, 3, 1, &mut requested as *mut _ as u64, 0),
                S_OK
            );
            assert_eq!(requested.cf, id);
            assert_eq!(copy_target(requested.ptd).unwrap(), TARGET);
            let mut another = FormatEtc::default();
            assert_eq!(
                com_call_slot(cloned, 3, 1, &mut another as *mut _ as u64, 0),
                S_OK
            );
            assert_ne!(requested.ptd, another.ptd);
            CoTaskMemFree(another.ptd.cast());
            assert_eq!(com_call_release(iter), 0);
            assert_eq!(com_call_release(cloned), 0);
            assert_eq!(com_call_release(proxy), 0);
            (*src).inner.fail.set(true);
            assert_eq!(OleFlushClipboard(), CLIPBRD_E_CANT_SET);
            assert_eq!(OleIsCurrentClipboard(src.cast()), S_OK);
            (*src).inner.fail.set(false);
            assert_eq!(OleFlushClipboard(), S_OK);
            assert_eq!(com_call_release(src.cast()), 0);
            let proxy = snapshot();
            let mut medium = Medium::default();
            let query = &mut requested as *mut _ as u64;
            let out = &mut medium as *mut _ as u64;
            assert_eq!(com_call_slot(proxy, 3, query, out, 0), S_OK);
            assert_eq!(medium.tymed, TYMED_ISTREAM);
            assert_eq!(read_stream(medium.data).unwrap(), b"stream");
            ReleaseStgMedium((&mut medium as *mut Medium).cast());
            *requested.ptd.add(12) = b'B';
            assert_eq!(com_call_slot(proxy, 3, query, out, 0), DV_E_FORMATETC);
            assert!(medium.data.is_null());
            CoTaskMemFree(requested.ptd.cast());
            assert_eq!(com_call_release(proxy), 0);
            assert_eq!(OleSetClipboard(null_mut()), S_OK);
            OleUninitialize();
        });
    }

    #[test]
    fn clipboard_target_survives_canonicalization_and_a_mutating_failed_delegate() {
        isolated(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let mut item = format(1, TYMED_HGLOBAL);
            item.target = TARGET.to_vec();
            let src = mock(vec![item.clone()]);
            assert_eq!(OleSetClipboard(src.cast()), S_OK);
            let proxy = snapshot();
            let ptd = item.target.as_mut_ptr();
            let mut request = item.raw(ptd);
            let input = &mut request as *mut FormatEtc as u64;
            let mut canonical = FormatEtc::default();
            assert_eq!(
                com_call_slot(proxy, 6, input, &mut canonical as *mut _ as u64, 0),
                DATA_S_SAMEFORMATETC
            );
            assert_eq!(canonical.cf, request.cf);
            assert!(canonical.ptd.is_null());
            assert_eq!(
                com_call_slot(proxy, 6, input, input, 0),
                DATA_S_SAMEFORMATETC
            );
            assert_eq!(copy_target(request.ptd).unwrap(), TARGET);

            // Bind this proxy before flushing. Its delegate remains live
            // after flush and deliberately corrupts tdSize on failure.
            let mut medium = Medium::default();
            let output = &mut medium as *mut Medium;
            assert_eq!(com_call_slot(proxy, 3, input, output as u64, 0), S_OK);
            assert_eq!(medium.release, src.cast());
            ReleaseStgMedium(output.cast());
            assert_eq!(OleFlushClipboard(), S_OK);
            let calls = (*src).inner.calls.get();
            (*src).inner.fail.set(true);
            assert_eq!(com_call_slot(proxy, 3, input, output as u64, 0), S_OK);
            assert_eq!((*src).inner.calls.get(), calls + 1);
            assert!(medium.release.is_null());
            assert_eq!(read_global(medium.data).unwrap(), TEXT);
            assert_eq!(copy_target(request.ptd).unwrap(), TARGET);
            ReleaseStgMedium(output.cast());
            assert_eq!(com_call_release(proxy), 0);
            assert_eq!(com_call_release(src.cast()), 0);
            assert_eq!(OleSetClipboard(null_mut()), S_OK);
            OleUninitialize();
        });
    }

    #[test]
    fn clipboard_rejects_unsupported_media_preserves_previous_owner_and_cleans_up() {
        isolated(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            assert_eq!(OleInitialize(null_mut()), S_FALSE);
            let src = mock(vec![format(1, TYMED_HGLOBAL)]);
            assert_eq!(OleSetClipboard(src.cast()), S_OK);
            let other = mock(vec![format(14, 64)]); // CF_ENHMETAFILE / TYMED_ENHMF
            assert_eq!(OleSetClipboard(other.cast()), DV_E_TYMED);
            assert_eq!(com_call_release(other.cast()), 0);
            assert_eq!(OleIsCurrentClipboard(src.cast()), S_OK);
            assert_eq!(OpenClipboard(null_mut()), TRUE);
            assert_eq!(OleSetClipboard(null_mut()), CLIPBRD_E_CANT_OPEN);
            assert_eq!(EmptyClipboard(), TRUE);
            assert_eq!(CloseClipboard(), TRUE);
            assert_eq!(OleIsCurrentClipboard(src.cast()), S_FALSE);
            assert_eq!(ComObj::ref_count(src), 1);
            assert_eq!(OleSetClipboard(src.cast()), S_OK);
            let hwnd = GetClipboardOwner() as usize;
            OleUninitialize();
            assert_eq!(OleIsCurrentClipboard(src.cast()), S_OK);
            OleUninitialize();
            assert_eq!(OleIsCurrentClipboard(src.cast()), S_FALSE);
            assert!(!window::exists(hwnd));
            assert_eq!(com_call_release(src.cast()), 0);
            assert_eq!(OpenClipboard(null_mut()), TRUE);
            assert_eq!(EmptyClipboard(), TRUE);
            assert_eq!(CloseClipboard(), TRUE);
        });
    }

    #[test]
    fn clipboard_readonly_snapshot_retains_input_and_rejects_advisory_slots() {
        isolated(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let src = mock(vec![format(1, TYMED_HGLOBAL)]);
            assert_eq!(OleSetClipboard(src.cast()), S_OK);
            let view = snapshot();
            let fmt = format(1, TYMED_HGLOBAL).raw(null_mut());
            let mut medium = Medium {
                tymed: TYMED_HGLOBAL,
                data: alloc_global(TEXT).unwrap(),
                release: null_mut(),
            };
            let sequence = GetClipboardSequenceNumber();
            let fmt_ptr = addr_of!(fmt) as u64;
            assert_eq!(
                com_call_slot(view, 7, fmt_ptr, addr_of_mut!(medium) as u64, 1),
                E_NOTIMPL
            );
            assert_eq!(read_global(medium.data).unwrap(), TEXT);
            assert_eq!(GetClipboardSequenceNumber(), sequence);
            let mut buffer = [0xa5u8; 10];
            let iter = buffer.as_mut_ptr().add(1).cast::<*mut c_void>();
            let cookie = iter.cast::<u32>();
            assert_eq!(com_call_slot(view, 8, 2, iter as u64, 0), E_NOTIMPL);
            assert!(iter.read_unaligned().is_null());
            cookie.write_unaligned(0xffff_ffff);
            assert_eq!(
                com_call_slot_raw(view, 9, &[fmt_ptr, 2, src as u64, cookie as u64]).unwrap()
                    as i32,
                E_NOTIMPL
            );
            assert_eq!(cookie.read_unaligned(), 0);
            assert_eq!(com_call_slot(view, 10, 1, 0, 0), E_NOTIMPL);
            iter.write_unaligned(src.cast());
            assert_eq!(com_call_slot(view, 11, iter as u64, 0, 0), E_NOTIMPL);
            assert!(iter.read_unaligned().is_null());
            assert_eq!((buffer[0], buffer[9]), (0xa5, 0xa5));
            assert_eq!((*src).inner.calls.get(), 0);
            assert_eq!(ComObj::ref_count(src), 2);
            assert_eq!(OleSetClipboard(view), E_INVALIDARG);
            assert_eq!(OleSetClipboard(1usize as HANDLE), E_INVALIDARG);
            assert_eq!(OleIsCurrentClipboard(src.cast()), S_OK);
            ReleaseStgMedium(addr_of_mut!(medium).cast());
            assert_eq!(com_call_release(view), 0);
            assert_eq!(OleSetClipboard(null_mut()), S_OK);
            assert_eq!(com_call_release(src.cast()), 0);
            OleUninitialize();
        });
    }

    #[test]
    fn clipboard_storage_both_source_methods_and_get_data_here() {
        isolated(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let cf = RegisterClipboardFormatW(
                crate::strings::to_wide_z("Test structured object").as_ptr(),
            ) as u16;
            for here in [false, true] {
                let src = mock(vec![format(cf, TYMED_ISTORAGE)]);
                (*src).inner.here.set(here);
                assert_eq!(OleSetClipboard(src.cast()), S_OK);
                assert_eq!(OleFlushClipboard(), S_OK);
                assert_eq!((*src).inner.calls.get(), if here { 0 } else { 1 });
                assert_eq!(com_call_release(src.cast()), 0);
                let view = snapshot();
                let mut fmt = format(cf, TYMED_ISTORAGE).raw(null_mut());
                let mut medium = Medium::default();
                assert_eq!(
                    com_call_slot(
                        view,
                        3,
                        addr_of!(fmt) as u64,
                        addr_of_mut!(medium) as u64,
                        0
                    ),
                    S_OK
                );
                assert_eq!(medium.tymed, TYMED_ISTORAGE);
                assert_eq!(crate::misc::coml2::GetConvertStg(medium.data), S_OK);
                assert_eq!(super::super::SetConvertStg(medium.data, FALSE), S_OK);
                ReleaseStgMedium(addr_of_mut!(medium).cast());
                let (_backing, storage) = ole_stream::new_compound().unwrap();
                medium = Medium {
                    tymed: TYMED_ISTORAGE,
                    data: storage.as_ptr(),
                    release: null_mut(),
                };
                assert_eq!(
                    com_call_slot(
                        view,
                        4,
                        addr_of!(fmt) as u64,
                        addr_of_mut!(medium) as u64,
                        0
                    ),
                    S_OK
                );
                assert_eq!(medium.data, storage.as_ptr());
                assert_eq!(crate::misc::coml2::GetConvertStg(storage.as_ptr()), S_OK);
                fmt.tymed = TYMED_HGLOBAL;
                assert_eq!(
                    com_call_slot(
                        view,
                        3,
                        addr_of!(fmt) as u64,
                        addr_of_mut!(medium) as u64,
                        0
                    ),
                    S_OK
                );
                assert_eq!(medium.tymed, TYMED_HGLOBAL);
                let bytes = read_global(medium.data).unwrap();
                assert_eq!(bytes[..8], [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]);
                ReleaseStgMedium(addr_of_mut!(medium).cast());
                assert_eq!(com_call_release(view), 0);
            }
            let src = mock(vec![format(cf, TYMED_HGLOBAL)]);
            assert_eq!(OleSetClipboard(src.cast()), S_OK);
            assert_eq!(OleFlushClipboard(), S_OK);
            assert_eq!(com_call_release(src.cast()), 0);
            let view = snapshot();
            let fmt = format(cf, TYMED_ISTORAGE).raw(null_mut());
            let mut medium = Medium::default();
            assert_eq!(
                com_call_slot(
                    view,
                    3,
                    addr_of!(fmt) as u64,
                    addr_of_mut!(medium) as u64,
                    0
                ),
                E_FAIL
            );
            assert!(medium.data.is_null());
            assert_eq!(com_call_release(view), 0);
            assert_eq!(OleSetClipboard(null_mut()), S_OK);
            OleUninitialize();
        });
    }

    #[test]
    fn clipboard_bitmap_palette_survive_clear_as_independent_copies() {
        isolated(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let src = mock(vec![format(2, TYMED_GDI), format(9, TYMED_GDI)]);
            assert_eq!(OleSetClipboard(src.cast()), S_OK);
            assert_eq!(OleFlushClipboard(), S_OK);
            assert_eq!(com_call_release(src.cast()), 0);
            let view = snapshot();
            let mut handles = [Medium::default(); 2];
            let mut original = [0usize; 2];
            for (index, cf) in [2, 9].into_iter().enumerate() {
                let mut fmt = format(cf, TYMED_HGLOBAL).raw(null_mut());
                let output = addr_of_mut!(handles[index]) as u64;
                assert_eq!(
                    com_call_slot(view, 3, addr_of!(fmt) as u64, output, 0),
                    DV_E_TYMED
                );
                fmt.tymed = TYMED_GDI;
                assert_eq!(
                    com_call_slot(view, 3, addr_of!(fmt) as u64, output, 0),
                    S_OK
                );
                assert_eq!(handles[index].tymed, TYMED_GDI);
                assert_eq!(OpenClipboard(null_mut()), TRUE);
                original[index] = GetClipboardData(cf as u32);
                assert_eq!(CloseClipboard(), TRUE);
                assert_ne!(original[index], handles[index].data as usize);
            }
            assert_eq!(com_call_release(view), 0);
            assert_eq!(OleSetClipboard(null_mut()), S_OK);
            assert_eq!(gdi32::GetObjectType(original[0]), 0);
            assert_eq!(gdi32::GetObjectType(original[1]), 0);
            let mut bits = [0u8; 8];
            assert_eq!(
                gdi32::GetBitmapBits(handles[0].data as usize, 8, bits.as_mut_ptr()),
                8
            );
            assert_eq!(bits, PIXELS);
            assert_eq!(
                gdi32::GetPaletteEntries(handles[1].data as usize, 0, 2, bits.as_mut_ptr()),
                2
            );
            assert_eq!(bits, COLORS[4..]);
            for item in &mut handles {
                let id = item.data as usize;
                ReleaseStgMedium((item as *mut Medium).cast());
                assert_eq!(gdi32::GetObjectType(id), 0);
            }
            OleUninitialize();
        });
    }

    #[test]
    fn clipboard_metafile_copy_survives_flush_and_frees_distinct_nested_handles() {
        isolated(|| unsafe {
            assert_eq!(OleInitialize(null_mut()), S_OK);
            let source = mock(vec![format(3, TYMED_MFPICT), format(0x83, TYMED_MFPICT)]);
            assert_eq!(OleSetClipboard(source.cast()), S_OK);
            assert_eq!(OleFlushClipboard(), S_OK);
            assert_eq!(com_call_release(source.cast()), 0);
            let view = snapshot();
            for cf in [3u16, 0x83] {
                let mut format = format(cf, TYMED_HGLOBAL).raw(null_mut());
                let mut medium = Medium::default();
                assert_eq!(
                    com_call_slot(
                        view,
                        3,
                        addr_of!(format) as u64,
                        addr_of_mut!(medium) as u64,
                        0
                    ),
                    DV_E_TYMED
                );
                format.tymed = TYMED_MFPICT;
                assert_eq!(
                    com_call_slot(
                        view,
                        3,
                        addr_of!(format) as u64,
                        addr_of_mut!(medium) as u64,
                        0
                    ),
                    S_OK
                );
                assert_eq!(medium.tymed, TYMED_MFPICT);
                assert!(medium.release.is_null());
                assert_eq!(OpenClipboard(null_mut()), TRUE);
                let original = GetClipboardData(cf as u32);
                assert_eq!(CloseClipboard(), TRUE);
                assert_ne!(original, medium.data as usize);
                let (metrics, nested) =
                    super::super::marshal::read_metafile_pict(original).unwrap();
                let (copy_metrics, copy) =
                    super::super::marshal::read_metafile_pict(medium.data as usize).unwrap();
                assert_eq!(metrics, copy_metrics);
                assert_ne!(nested, copy);
                let bytes = gdi32::metafile_bits(nested).unwrap();
                assert_eq!(gdi32::metafile_bits(copy).unwrap(), bytes);
                // Clearing one clipboard never invalidates a returned copy.
                if cf == 0x83 {
                    assert_eq!(OleSetClipboard(null_mut()), S_OK);
                    assert!(gdi32::metafile_bits(nested).is_none());
                    assert_eq!(gdi32::metafile_bits(copy).unwrap(), bytes);
                }
                ReleaseStgMedium(addr_of_mut!(medium).cast());
                assert!(gdi32::metafile_bits(copy).is_none());
                if cf == 3 {
                    assert!(gdi32::metafile_bits(nested).is_some());
                }
            }
            assert_eq!(com_call_release(view), 0);
            let bad = alloc_global(&[0; 16]).unwrap();
            assert!(matches!(duplicate_picture(bad), Err(CLIPBRD_E_BAD_DATA)));
            GlobalFree(bad);
            let empty = super::super::marshal::create_metafile_pict([8, 10, 10], &[]).unwrap();
            assert!(matches!(
                duplicate_picture(empty as HANDLE),
                Err(CLIPBRD_E_BAD_DATA)
            ));
            super::super::marshal::free_metafile_pict(empty).unwrap();
            OleUninitialize();
        });
    }

    #[test]
    fn target_packet_converts_offsets_devmode_and_driver_extra_without_device_access() {
        assert_eq!(encode_target(&[]).unwrap(), 4u32.to_le_bytes());
        assert_eq!(decode_target(&4u32.to_le_bytes()).unwrap(), (Vec::new(), 4));
        let wire = [10, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, b'A', 0];
        assert_eq!(encode_target(TARGET).unwrap(), wire);
        let mut larger = wire.to_vec();
        larger.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(
            decode_target(&larger).unwrap(),
            (TARGET.to_vec(), wire.len())
        );
        for n in 0..wire.len() {
            assert_eq!(decode_target(&wire[..n]), Err(DV_E_DVTARGETDEVICE));
        }
        let mut malformed = wire;
        malformed[4] = 7;
        assert_eq!(decode_target(&malformed), Err(DV_E_DVTARGETDEVICE));
        malformed[4] = 8;
        malformed[13] = b'B';
        assert_eq!(decode_target(&malformed), Err(DV_E_DVTARGETDEVICE));

        let mut target = TARGET.to_vec();
        target[10..12].copy_from_slice(&16u16.to_le_bytes());
        let mut mode = vec![0u8; 220];
        mode[..2].copy_from_slice(&[b'X', 0]);
        mode[68..70].copy_from_slice(&220u16.to_le_bytes());
        mode[70..72].copy_from_slice(&3u16.to_le_bytes());
        mode[72..76].copy_from_slice(&0x1_0001u32.to_le_bytes());
        mode[76..78].copy_from_slice(&1u16.to_le_bytes());
        mode[102..104].copy_from_slice(&[b'Y', 0]);
        target.extend_from_slice(&mode);
        target.extend_from_slice(&[0xc0, 0xca, 0x10]);
        let n = target.len() as u32;
        target[..4].copy_from_slice(&n.to_le_bytes());
        assert!(valid_target(&target));
        let packet = encode_target(&target).unwrap();
        assert_eq!(packet.len(), 14 + 156 + 3);
        assert_eq!(&packet[10..12], &10u16.to_le_bytes());
        assert_eq!(packet[14], b'X');
        assert_eq!(&packet[50..52], &156u16.to_le_bytes());
        assert_eq!(packet[84], b'Y');
        assert_eq!(decode_target(&packet).unwrap().0, target);
        let mut malformed = packet;
        malformed[52] = 4;
        assert_eq!(decode_target(&malformed), Err(DV_E_DVTARGETDEVICE));
        target[16 + 70] = 4;
        assert_eq!(encode_target(&target), Err(DV_E_DVTARGETDEVICE));
        assert!(!valid_target(&target));
    }

    #[test]
    fn clipboard_private_format_rejects_invalid_offsets_sizes_and_names() {
        let mut fmt = format(1, TYMED_HGLOBAL);
        fmt.target = TARGET.to_vec();
        let encoded = encode_formats(&[fmt.clone(), fmt]);
        let decoded = decode_formats(&encoded).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].target, TARGET);
        assert_eq!(encoded[HEADER_SIZE + 32], 1);
        assert_eq!(encoded[HEADER_SIZE + ENTRY_SIZE + 32], 0);
        for n in 0..encoded.len() {
            assert!(decode_formats(&encoded[..n]).is_none());
        }
        let mut bad = encoded.clone();
        bad[HEADER_SIZE + 8..HEADER_SIZE + 16].fill(0xff);
        assert!(decode_formats(&bad).is_none());
        let mut bad = encoded;
        bad[HEADER_SIZE + ENTRY_SIZE * 3 + 14] = 1;
        assert!(decode_formats(&bad).is_none());
    }
}
