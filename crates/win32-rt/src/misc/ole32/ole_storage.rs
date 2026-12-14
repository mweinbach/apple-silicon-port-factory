//! OLE structured storage helpers. Adapted from Wine 12.0-rc2 dlls/ole32/
//! storage32.c, datacache.c, ole2.c and tests/{storage32,ole2}.c,
//! LGPL-2.1-or-later. Copyright 1999 Francis Beaudet, Sylvain St-Germain,
//! Thuy Nguyen and Noel Borthwick, 2004-2005 Mike McCormack, 1995 Martin
//! von Loewis, 1999-2000 Marcus Meissner and Abey George, 2005 Juan Lang
//! and Robert Shearman, 2011 Adam Martinson for CodeWeavers, 2017 Dmitry
//! Timoshkov.

use super::{com_stream_read, com_stream_write, CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::combase::activation::{self, Source};
use crate::com::{com_call_slot, com_call_slot_raw, guid, ComPtr, Guid};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::combase::instance::{owned, query_owned};
use crate::misc::{combase, coml2};
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::*;
use crate::user32::misc::{GetClipboardFormatNameW, RegisterClipboardFormatW};
use std::ffi::c_void;
use std::ptr::null_mut;

pub(super) mod ole_stream;
pub use ole_stream::{
    OleConvertIStorageToOLESTREAM, OleConvertIStorageToOLESTREAMEx, OleConvertOLESTREAMToIStorage,
    OleConvertOLESTREAMToIStorageEx,
};

mod ole_stg;
pub use ole_stg::{ReadOleStg, WriteOleStg};

const STGM_WRITE: u32 = 1;
const STGM_READWRITE: u32 = 2;
const STGM_SHARE_EXCLUSIVE: u32 = 0x10;
const STGM_CREATE: u32 = 0x1000;
const STG_E_FILENOTFOUND: HRESULT = 0x8003_0002u32 as i32;
const STG_E_WRITEFAULT: HRESULT = 0x8003_001du32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
const STG_E_INVALIDHEADER: HRESULT = 0x8003_00fbu32 as i32;
const STG_E_INVALIDNAME: HRESULT = 0x8003_00fcu32 as i32;
const DV_E_CLIPFORMAT: HRESULT = 0x8004_006au32 as i32;
const OLE_CONVERT: u32 = 4;
const OLE_DOCUMENT: u32 = 8;
const OLE_VERSION: u32 = 0x0200_0001;
const OLE: &str = "\u{1}Ole";
const COMP_OBJ: &str = "\u{1}CompObj";
const COMP_HEADER: [u8; 12] = [1, 0, 0xfe, 0xff, 3, 10, 0, 0, 0xff, 0xff, 0xff, 0xff];
const COMP_FOOTER: [u8; 16] = [0xf4, 0x39, 0xb2, 0x71, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

unsafe fn storage_stream_wide(
    storage: *mut c_void,
    name: &[u16],
    mode: u32,
    create: bool,
) -> Result<ComPtr, HRESULT> {
    if storage.is_null() {
        return Err(E_INVALIDARG);
    }
    combase::interface::method(storage, if create { 3 } else { 4 })?;
    let mut stream = null_mut::<c_void>();
    let mode = (mode | STGM_SHARE_EXCLUSIVE) as u64;
    let out = &mut stream as *mut _ as u64;
    let hr = if create {
        com_call_slot_raw(storage, 3, &[name.as_ptr() as u64, mode, 0, 0, out])
    } else {
        com_call_slot_raw(storage, 4, &[name.as_ptr() as u64, 0, mode, 0, out])
    }
    .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if stream.is_null() {
        return Err(E_FAIL);
    }
    // Check Release before wrapping the guest result in an owning ComPtr.
    combase::interface::method(stream, 2)?;
    ComPtr::from_raw(stream).ok_or(E_FAIL)
}

/// OpenStream and CreateStream both take five parameters after this, with
/// the mode at different positions. The storage may be a guest implementation.
pub(super) unsafe fn storage_stream(
    storage: *mut c_void,
    name: &str,
    mode: u32,
    create: bool,
) -> Result<ComPtr, HRESULT> {
    let name = crate::strings::to_wide_z(name);
    storage_stream_wide(storage, &name, mode, create)
}

unsafe fn read_stream_exact(stream: *mut c_void, bytes: &mut [u8]) -> Result<(), HRESULT> {
    if stream.is_null() {
        return Err(E_INVALIDARG);
    }
    combase::interface::method(stream, 3)?;
    let count = u32::try_from(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
    let mut read = 0;
    let hr = com_stream_read(stream, bytes.as_mut_ptr().cast(), count, &mut read);
    if hr < 0 {
        return Err(hr);
    }
    if read != count {
        return Err(STG_E_READFAULT);
    }
    Ok(())
}

unsafe fn write_stream_exact(stream: *mut c_void, bytes: &[u8]) -> Result<(), HRESULT> {
    if stream.is_null() {
        return Err(E_INVALIDARG);
    }
    combase::interface::method(stream, 4)?;
    let count = u32::try_from(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
    let mut written = 0;
    let hr = com_stream_write(stream, bytes.as_ptr().cast(), count, &mut written);
    if hr < 0 {
        return Err(hr);
    }
    if written != count {
        return Err(STG_E_WRITEFAULT);
    }
    Ok(())
}

pub(super) unsafe fn read_exact(stream: &ComPtr, bytes: &mut [u8]) -> Result<(), HRESULT> {
    read_stream_exact(stream.as_ptr(), bytes)
}

pub(super) unsafe fn write_exact(stream: &ComPtr, bytes: &[u8]) -> Result<(), HRESULT> {
    write_stream_exact(stream.as_ptr(), bytes)
}

pub(super) unsafe fn create_ole_stream(storage: *mut c_void, flags: u32) -> Result<(), HRESULT> {
    // The other DWORDs (update options, reserved and moniker size) start at zero.
    let stream = storage_stream(storage, OLE, STGM_WRITE, true)?;
    let mut header = [0u8; 20];
    header[..4].copy_from_slice(&OLE_VERSION.to_le_bytes());
    header[4..8].copy_from_slice(&flags.to_le_bytes());
    write_exact(&stream, &header)
}

unsafe fn set_ole_bit(storage: *mut c_void, mask: u32, enabled: bool) -> Result<(), HRESULT> {
    let bit = if enabled { mask } else { 0 };
    let stream = match storage_stream(storage, OLE, STGM_READWRITE, false) {
        Ok(stream) => stream,
        Err(STG_E_FILENOTFOUND) => return create_ole_stream(storage, bit),
        Err(hr) => return Err(hr),
    };
    let mut header = [0u8; 8];
    read_exact(&stream, &mut header)?;
    let flags = u32::from_le_bytes(header[4..].try_into().unwrap());
    if flags & mask == bit {
        return Ok(());
    }
    // Preserve all other flags and any serialized moniker or extension data.
    combase::interface::method(stream.as_ptr(), 5)?;
    let hr = com_call_slot(stream.as_ptr(), 5, 4, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    write_exact(&stream, &((flags & !mask) | bit).to_le_bytes())
}

pub unsafe extern "win64" fn SetConvertStg(storage: *mut c_void, convert: BOOL) -> HRESULT {
    set_ole_bit(storage, OLE_CONVERT, convert != 0).map_or_else(|hr| hr, |()| S_OK)
}

// MS-OLEDS 2.3.3 OleStream OBJFLAGS_DOCUMENT (0x00000008).
pub unsafe extern "win64" fn SetDocumentBitStg(storage: *mut c_void, document: BOOL) -> HRESULT {
    set_ole_bit(storage, OLE_DOCUMENT, document != 0).map_or_else(|hr| hr, |()| S_OK)
}

pub unsafe extern "win64" fn GetDocumentBitStg(storage: *mut c_void) -> HRESULT {
    let stream = match storage_stream(storage, OLE, 0, false) {
        Ok(stream) => stream,
        Err(STG_E_FILENOTFOUND) => return S_FALSE,
        Err(hr) => return hr,
    };
    let mut header = [0u8; 8];
    if let Err(hr) = read_exact(&stream, &mut header) {
        return hr;
    }
    let flags = u32::from_le_bytes(header[4..].try_into().unwrap());
    if flags & OLE_DOCUMENT != 0 { S_OK } else { S_FALSE }
}

unsafe fn read_wide_z(ptr: *const u16) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Err(STG_E_INVALIDNAME);
    }
    let mut out = Vec::new();
    for i in 0..=DEFAULT_MAX_STR_LEN {
        let addr = (ptr as usize).checked_add(i * 2).ok_or(E_POINTER)?;
        if inaccessible(addr, 2, false).is_some() {
            return Err(E_POINTER);
        }
        let ch = (addr as *const u16).read_unaligned();
        out.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        out.push(ch);
        if ch == 0 {
            return Ok(out);
        }
    }
    Err(E_INVALIDARG)
}

pub unsafe extern "win64" fn OpenOrCreateStream(
    storage: *mut c_void,
    name: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if storage.is_null() {
        return E_INVALIDARG;
    }
    let wide = match read_wide_z(name) {
        Ok(wide) if wide.len() > 1 => wide,
        Ok(_) => return STG_E_INVALIDNAME,
        Err(hr) => return hr,
    };
    let stream = match storage_stream_wide(storage, &wide, STGM_READWRITE, false) {
        Ok(stream) => stream,
        Err(STG_E_FILENOTFOUND) => {
            match storage_stream_wide(storage, &wide, STGM_READWRITE | STGM_CREATE, true) {
                Ok(stream) => stream,
                Err(hr) => return hr,
            }
        }
        Err(hr) => return hr,
    };
    out.write_unaligned(stream.into_raw());
    S_OK
}

// OLE2 length-prefixed UTF-16LE stream string helpers: 4-byte byte count
// including NUL (0 for a null string) followed by UTF-16LE units.
pub unsafe extern "win64" fn WriteStringStream(
    stream: *mut c_void,
    text: *const u16,
) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    if text.is_null() {
        return write_stream_exact(stream, &0u32.to_le_bytes()).map_or_else(|hr| hr, |()| S_OK);
    }
    let wide = match read_wide_z(text) {
        Ok(wide) => wide,
        Err(hr) => return hr,
    };
    let byte_len = match u32::try_from(wide.len() * 2) {
        Ok(n) => n,
        Err(_) => return E_OUTOFMEMORY,
    };
    let mut payload = Vec::new();
    if payload.try_reserve_exact(4 + byte_len as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    payload.extend_from_slice(&byte_len.to_le_bytes());
    for unit in wide {
        payload.extend_from_slice(&unit.to_le_bytes());
    }
    write_stream_exact(stream, &payload).map_or_else(|hr| hr, |()| S_OK)
}

pub unsafe extern "win64" fn ReadStringStream(
    stream: *mut c_void,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, size_of::<*mut u16>(), true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if stream.is_null() {
        return E_INVALIDARG;
    }
    let mut len_bytes = [0u8; 4];
    if let Err(hr) = read_stream_exact(stream, &mut len_bytes) {
        return hr;
    }
    let byte_len = u32::from_le_bytes(len_bytes) as usize;
    if byte_len == 0 {
        return S_OK;
    }
    if byte_len < 2 || byte_len & 1 != 0 || byte_len > (DEFAULT_MAX_STR_LEN + 1) * 2 {
        return STG_E_INVALIDHEADER;
    }
    let raw = CoTaskMemAlloc(byte_len).cast::<u8>();
    if raw.is_null() {
        return E_OUTOFMEMORY;
    }
    let buf = std::slice::from_raw_parts_mut(raw, byte_len);
    if let Err(hr) = read_stream_exact(stream, buf) {
        CoTaskMemFree(raw.cast());
        return hr;
    }
    if buf[byte_len - 2] != 0 || buf[byte_len - 1] != 0 {
        CoTaskMemFree(raw.cast());
        return STG_E_INVALIDHEADER;
    }
    out.write_unaligned(raw.cast());
    S_OK
}

// MS-OLEDS 2.3.8. Preserve the classic ANSI prefix for older applications.
// The optional Unicode fields are needed when labels or registered names
// would otherwise change during a code-page conversion.
const UNICODE_MARKER: u32 = 0x71b2_39f4;
const MAX_CLIP_NAME: u32 = 0x190;
const MAX_RESERVED_NAME: u32 = 0x28;

fn append_ansi(bytes: &mut Vec<u8>, data: &[u8]) {
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(data);
}

unsafe fn ansi(units: &[u16]) -> Result<Vec<u8>, HRESULT> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    wide_to_mb(0, 0, units, None)
        .map(|(v, _)| v)
        .map_err(|_| E_INVALIDARG)
}

unsafe fn units(ptr: *const u16) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        // Wine's ole32/tests/ole2.c exercises an absent user type.
        return Ok(Vec::new());
    }
    super::registry::checked_filename(ptr).map_err(|_| E_INVALIDARG)
}

unsafe fn append_string(bytes: &mut Vec<u8>, ptr: *const u16) -> Result<(), HRESULT> {
    append_ansi(bytes, &ansi(&units(ptr)?)?);
    Ok(())
}

fn append_wide(bytes: &mut Vec<u8>, units: &[u16], byte_count: bool) {
    // MS-OLEDS 2.1.5 counts bytes. 2.3.2 counts UTF-16 code units.
    let len = units.len() as u32 * if byte_count { 2 } else { 1 };
    bytes.extend_from_slice(&len.to_le_bytes());
    bytes.extend(units.iter().flat_map(|c| c.to_le_bytes()));
}

unsafe fn write_format(
    storage: *mut c_void,
    format: u16,
    user_type: *const u16,
) -> Result<(), HRESULT> {
    if storage.is_null() {
        return Err(E_INVALIDARG);
    }
    let label = units(user_type)?;
    let mut class = Guid::ZERO;
    if combase::interface::method(storage, 17).is_err()
        || coml2::ReadClassStg(storage, &mut class) < 0
    {
        class = Guid::ZERO;
    }
    let mut bytes = COMP_HEADER.to_vec();
    bytes.extend_from_slice(&class.to_bytes());
    append_ansi(&mut bytes, &ansi(&label)?);
    let mut clip = Vec::new();
    match format {
        0 => bytes.extend_from_slice(&0u32.to_le_bytes()),
        1..=0xbfff => {
            // Standard formats have a numeric clipboard marker and no name.
            bytes.extend_from_slice(&u32::MAX.to_le_bytes());
            bytes.extend_from_slice(&(format as u32).to_le_bytes());
        }
        _ => {
            let mut name = [0u16; 256];
            let len = GetClipboardFormatNameW(format as u32, name.as_mut_ptr(), name.len() as i32);
            if len <= 0 || len as usize >= name.len() {
                return Err(DV_E_CLIPFORMAT);
            }
            clip.extend_from_slice(&name[..=len as usize]);
            let fallback = ansi(&clip)?;
            // A multibyte name need not fit the ANSI field. The full name
            // remains available in the Unicode extension.
            if fallback.len() > MAX_CLIP_NAME as usize {
                append_ansi(&mut bytes, &[]);
            } else {
                append_ansi(&mut bytes, &fallback);
            }
        }
    }
    let mut prog_id = null_mut();
    combase::ProgIDFromCLSID(&class, &mut prog_id);
    let program = units(prog_id);
    CoTaskMemFree(prog_id.cast());
    let program = ansi(&program?)?;
    if label.iter().chain(&clip).any(|&c| c > 0x7f) {
        // Reserved1 must have a string field for the marker to be read.
        // Keep the terminating byte even when there is no registered ProgID.
        if program.len() > MAX_RESERVED_NAME as usize {
            return Err(STG_E_INVALIDHEADER);
        }
        append_ansi(&mut bytes, if program.is_empty() { &[0] } else { &program });
        bytes.extend_from_slice(&UNICODE_MARKER.to_le_bytes());
        append_wide(&mut bytes, &label, true);
        append_wide(&mut bytes, &clip, false);
        bytes.extend_from_slice(&0u32.to_le_bytes()); // Reserved2
    } else {
        append_ansi(&mut bytes, &program);
        bytes.extend_from_slice(&COMP_FOOTER);
    }
    // Finish all format validation before replacing the previous stream.
    let stream = storage_stream(storage, COMP_OBJ, STGM_CREATE | STGM_WRITE, true)?;
    write_exact(&stream, &bytes)
}

pub unsafe extern "win64" fn WriteFmtUserTypeStg(
    storage: *mut c_void,
    format: u16,
    user_type: *const u16,
) -> HRESULT {
    write_format(storage, format, user_type).map_or_else(|hr| hr, |()| S_OK)
}

unsafe fn read_word(stream: &ComPtr) -> Result<u32, HRESULT> {
    let mut word = [0u8; 4];
    read_exact(stream, &mut word)?;
    Ok(u32::from_le_bytes(word))
}

unsafe fn read_string(stream: &ComPtr, length: u32) -> Result<Vec<u16>, HRESULT> {
    if length == 0 {
        return Ok(vec![0]);
    }
    if length as usize > DEFAULT_MAX_STR_LEN * 4 {
        return Err(STG_E_INVALIDHEADER);
    }
    let mut bytes = vec![0u8; length as usize];
    read_exact(stream, &mut bytes)?;
    if bytes.last() != Some(&0) {
        return Err(STG_E_INVALIDHEADER);
    }
    mb_to_wide(0, 0, &bytes).map_err(|_| STG_E_INVALIDHEADER)
}

struct CompObj {
    name: Vec<u16>,
    id: u16,
    clip_name: Option<Vec<u16>>,
    prog_id: Vec<u8>,
}

unsafe fn optional_word(stream: &ComPtr) -> Result<Option<u32>, HRESULT> {
    combase::interface::method(stream.as_ptr(), 3)?;
    let mut bytes = [0u8; 4];
    let mut n = 0;
    let hr = com_stream_read(stream.as_ptr(), bytes.as_mut_ptr().cast(), 4, &mut n);
    if hr < 0 {
        return Err(hr);
    }
    match n {
        0 => Ok(None),
        4 => Ok(Some(u32::from_le_bytes(bytes))),
        _ => Err(STG_E_READFAULT),
    }
}

unsafe fn read_unicode(stream: &ComPtr, length: u32) -> Result<Vec<u16>, HRESULT> {
    if length % 2 != 0 || length as usize > DEFAULT_MAX_STR_LEN * 2 {
        return Err(STG_E_INVALIDHEADER);
    }
    if length == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = vec![0u8; length as usize];
    read_exact(stream, &mut bytes)?;
    if !bytes.ends_with(&[0, 0]) {
        return Err(STG_E_INVALIDHEADER);
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect())
}

unsafe fn read_clipboard_id(
    stream: &ComPtr,
    unicode: bool,
    result: &mut CompObj,
) -> Result<(), HRESULT> {
    match read_word(stream)? {
        0 => {}
        0xffff_ffff | 0xffff_fffe => {
            result.id = u16::try_from(read_word(stream)?).map_err(|_| DV_E_CLIPFORMAT)?;
            result.clip_name = None;
        }
        length if length <= MAX_CLIP_NAME => {
            let name = if unicode {
                read_unicode(stream, 2 * length)?
            } else {
                read_string(stream, length)?
            };
            if name.last() != Some(&0) || name[..name.len() - 1].contains(&0) {
                return Err(DV_E_CLIPFORMAT);
            }
            result.id = 0;
            result.clip_name = Some(name);
        }
        _ => return Err(DV_E_CLIPFORMAT),
    }
    Ok(())
}

unsafe fn read_comp_obj(storage: *mut c_void) -> Result<CompObj, HRESULT> {
    read_comp_obj_details(storage, None)
}

unsafe fn read_comp_obj_details(
    storage: *mut c_void,
    legacy_name_limit: Option<usize>,
) -> Result<CompObj, HRESULT> {
    let stream = storage_stream(storage, COMP_OBJ, 0, false)?;
    // MS-OLEDS 2.3.7 declares all header fields reserved, including the
    // version. The registered class is read separately from IStorage.
    let mut header = [0u8; 28];
    read_exact(&stream, &mut header)?;
    let mut result = CompObj {
        name: read_string(&stream, read_word(&stream)?)?,
        id: 0,
        clip_name: None,
        prog_id: Vec::new(),
    };
    read_clipboard_id(&stream, false, &mut result)?;
    // Legacy streams may end after the format. A missing Reserved1 string
    // or an unrecognized marker makes the remaining bytes opaque.
    let Some(length) = optional_word(&stream)? else {
        return Ok(result);
    };
    if length == 0 || (length > MAX_RESERVED_NAME && legacy_name_limit.is_none()) {
        return Ok(result);
    }
    // Wine's OLECONVERT_GetOLE10ProgID reads Reserved1 as the original
    // ANSI OLE 1 class name. Preserve those exact bytes on export, even
    // when the field is too long to introduce an OLE 2 Unicode extension.
    // Only OLE 1 processing accepts the longer bounded form.
    if let Some(limit) = legacy_name_limit {
        if length as usize > limit {
            return Err(STG_E_INVALIDHEADER);
        }
    }
    result.prog_id.resize(length as usize, 0);
    read_exact(&stream, &mut result.prog_id)?;
    if result.prog_id.last() != Some(&0) || result.prog_id[..length as usize - 1].contains(&0) {
        return Err(STG_E_INVALIDHEADER);
    }
    if length > MAX_RESERVED_NAME || optional_word(&stream)? != Some(UNICODE_MARKER) {
        return Ok(result);
    }
    let name = read_unicode(&stream, read_word(&stream)?)?;
    if !name.is_empty() {
        result.name = name;
    }
    read_clipboard_id(&stream, true, &mut result)?;
    read_unicode(&stream, read_word(&stream)?)?; // Reserved2
    Ok(result)
}

unsafe fn read_format(
    storage: *mut c_void,
    format: *mut u16,
    user_type: *mut *mut u16,
) -> Result<(), HRESULT> {
    if (!format.is_null() && !super::advisory::writable(format))
        || (!user_type.is_null() && !super::advisory::writable(user_type))
    {
        return Err(E_INVALIDARG);
    }
    let CompObj {
        name,
        mut id,
        clip_name,
        ..
    } = read_comp_obj(storage)?;
    if !format.is_null() {
        if let Some(clip) = clip_name.filter(|s| s.first() != Some(&0)) {
            id = RegisterClipboardFormatW(clip.as_ptr()) as u16;
            if id == 0 {
                return Err(DV_E_CLIPFORMAT);
            }
        }
    }
    // Publish neither result until the entire record was read successfully.
    if !user_type.is_null() {
        let result = CoTaskMemAlloc(name.len() * 2);
        if result.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), result.cast(), name.len() * 2);
        user_type.write_unaligned(result.cast());
    }
    if !format.is_null() {
        format.write_unaligned(id);
    }
    Ok(())
}

pub unsafe extern "win64" fn ReadFmtUserTypeStg(
    storage: *mut c_void,
    format: *mut u16,
    user_type: *mut *mut u16,
) -> HRESULT {
    read_format(storage, format, user_type).map_or_else(|hr| hr, |()| S_OK)
}

const IID_PERSIST_STORAGE: Guid = guid("0000010a-0000-0000-c000-000000000046");
const IID_OLE_OBJECT: Guid = guid("00000112-0000-0000-c000-000000000046");

const IID_OLE_CACHE: Guid = guid("0000011e-0000-0000-c000-000000000046");
const OLERENDER_DRAW: u32 = 1;
const OLERENDER_FORMAT: u32 = 2;
const OLERENDER_ASIS: u32 = 3;
const ADVF_PRIMEFIRST: u32 = 2;
const CLSCTX_INPROC_HANDLER: u32 = 2;

pub(in crate::misc) unsafe fn activate(
    source: Source,
    storage: *mut c_void,
    class: Guid,
    iid: *const u8,
    site: *mut c_void,
    create: bool,
) -> Result<(ComPtr, HRESULT), HRESULT> {
    let mut instance = null_mut();
    // Filter rejections must not fall through to the default handler.
    let class = activation::resolve(source, class)?;
    let mut hr = super::create_resolved(
        class.to_bytes().as_ptr(),
        null_mut(),
        super::CLSCTX_INPROC_SERVER | CLSCTX_INPROC_HANDLER,
        iid,
        &mut instance,
    );
    // StdOleLink requires its own moniker loader, even when activation fails.
    if hr < 0 && !create && class != guid("00000300-0000-0000-c000-000000000046") {
        // The installed class may be absent. OleLoad can still recover the
        // object's cached presentations through the local default handler.
        hr = super::OleCreateDefaultHandler(&class, null_mut(), iid.cast(), &mut instance);
    }
    let instance = owned(hr, instance)?;
    if create {
        let hr = coml2::WriteClassStg(storage, &class);
        if hr < 0 {
            return Err(hr);
        }
    }
    let object = if site.is_null() {
        None
    } else {
        let object = query_owned(&instance, &IID_OLE_OBJECT)?;
        // GetMiscStatus(DVASPECT_CONTENT) is advisory. The OLEMISC
        // specification explicitly excludes OleCreate and OleLoad from
        // OLEMISC_SETCLIENTSITEFIRST, even when a control reports that bit.
        let mut status = 0u32;
        if combase::interface::method(object.as_ptr(), 22).is_ok() {
            com_call_slot(object.as_ptr(), 22, 1, &mut status as *mut _ as u64, 0);
        }
        Some(object)
    };
    let mut hr = {
        let persist = query_owned(&instance, &IID_PERSIST_STORAGE)?;
        // IPersistStorage::InitNew or IPersistStorage::Load.
        let slot = if create { 5 } else { 6 };
        combase::interface::method(persist.as_ptr(), slot)?;
        com_call_slot(persist.as_ptr(), slot, storage as u64, 0, 0)
    };
    if hr >= 0 {
        if let Some(object) = object {
            combase::interface::method(object.as_ptr(), 3)?;
            hr = com_call_slot(object.as_ptr(), 3, site as u64, 0, 0);
        }
    }
    if hr < 0 {
        return Err(hr);
    }
    Ok((instance, hr))
}

pub unsafe extern "win64" fn OleLoad(
    storage: *mut c_void,
    iid: *const u8,
    site: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    load_from(Source::Storage, storage, iid, site, out)
}

pub(in crate::misc) unsafe fn load_from(
    source: Source,
    storage: *mut c_void,
    iid: *const u8,
    site: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !super::advisory::writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if iid.is_null() || inaccessible(iid as usize, 16, false).is_some() {
        return E_POINTER;
    }
    let iid = iid.cast::<[u8; 16]>().read_unaligned();
    if let Err(hr) = combase::interface::method(storage, 17) {
        return hr;
    }
    let mut class = Guid::ZERO;
    let hr = coml2::ReadClassStg(storage, &mut class);
    if hr < 0 {
        return hr;
    }
    match activate(source, storage, class, iid.as_ptr(), site, false) {
        Ok((instance, hr)) => {
            out.write_unaligned(instance.into_raw());
            hr
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn OleCreate(
    class: *const u8,
    iid: *const u8,
    render: u32,
    format: *mut c_void,
    site: *mut c_void,
    storage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !super::advisory::writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if [class, iid]
        .iter()
        .any(|&id| id.is_null() || inaccessible(id as usize, 16, false).is_some())
    {
        return E_POINTER;
    }
    if let Err(hr) = combase::interface::method(storage, 15) {
        return hr;
    }
    if render > OLERENDER_ASIS || (render == OLERENDER_FORMAT && format.is_null()) {
        return E_INVALIDARG;
    }
    // The factory, InitNew and OleRun can reenter the caller and change
    // its request. Capture both the FORMATETC and any variable-length
    // target before the first external call.
    let mut requested = if matches!(render, OLERENDER_DRAW | OLERENDER_FORMAT) && !format.is_null()
    {
        match super::data_cache::owned_format(format.cast()) {
            Ok(value) => Some(value),
            Err(hr) => return hr,
        }
    } else {
        None
    };
    let class = class.cast::<Guid>().read_unaligned();
    let iid = iid.cast::<[u8; 16]>().read_unaligned();
    let (instance, mut hr) = match activate(Source::Unspecified, storage, class, iid.as_ptr(), site, true) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if matches!(render, OLERENDER_DRAW | OLERENDER_FORMAT) {
        hr = super::OleRun(instance.as_ptr());
        if hr < 0 {
            return hr;
        }
        // Wine's test_OleCreate includes successful DRAW without IOleCache.
        // An available cache must accept the requested presentation.
        let cache = match query_owned(&instance, &IID_OLE_CACHE) {
            Ok(cache) => Some(cache),
            Err(E_NOINTERFACE) => None,
            Err(hr) => return hr,
        };
        if let Some(cache) = cache {
            if let Err(hr) = combase::interface::method(cache.as_ptr(), 3) {
                return hr;
            }
            let mut request = requested
                .as_mut()
                .map(super::data_cache::caller_format)
                .unwrap_or(super::clipboard::FormatEtc {
                    aspect: 1,
                    index: -1,
                    ..Default::default()
                });
            let mut connection = 0u32;
            hr = com_call_slot(
                cache.as_ptr(),
                3,
                std::ptr::addr_of_mut!(request) as u64,
                ADVF_PRIMEFIRST as u64,
                &mut connection as *mut _ as u64,
            );
            if hr < 0 {
                return hr;
            }
        }
    }
    out.write_unaligned(instance.into_raw());
    hr
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{CoRegisterClassObject, CoRevokeClassObject};
    use super::*;
    use crate::com::{
        com_add_ref, com_call_release, com_release, qi_helper, register_vtable_once, ComObj,
        IID_IClassFactory,
    };
    use std::cell::{Cell, RefCell};
    use std::ptr::null;
    use std::sync::OnceLock;

    type WriteFn = unsafe extern "win64" fn(*mut c_void, u16, *const u16) -> HRESULT;
    type ReadFn = unsafe extern "win64" fn(*mut c_void, *mut u16, *mut *mut u16) -> HRESULT;
    type ConvertFn = unsafe extern "win64" fn(*mut c_void, BOOL) -> HRESULT;
    type LoadFn =
        unsafe extern "win64" fn(*mut c_void, *const u8, *mut c_void, *mut *mut c_void) -> HRESULT;

    const MODE: u32 = STGM_SHARE_EXCLUSIVE | STGM_READWRITE;
    const CLASS: Guid = guid("ad287213-ad31-4d54-9c7a-1577921248ed");

    macro_rules! registered {
        ($name:ident, $sig:ty) => {{
            let declared: $sig = $name;
            let addr = crate::lookup("ole32.dll", stringify!($name)).unwrap();
            assert_eq!(addr, declared as *const ());
            std::mem::transmute::<*const (), $sig>(addr)
        }};
    }

    pub(in crate::misc::ole32) unsafe fn storage() -> (ComPtr, ComPtr) {
        let mut backing = null_mut();
        assert_eq!(
            coml2::CreateILockBytesOnHGlobal(null_mut(), TRUE, &mut backing),
            S_OK
        );
        let mut storage = null_mut();
        assert_eq!(
            coml2::StgCreateDocfileOnILockBytes(backing, MODE | STGM_CREATE, 0, &mut storage),
            S_OK
        );
        (
            ComPtr::from_raw(backing).unwrap(),
            ComPtr::from_raw(storage).unwrap(),
        )
    }

    #[test]
    fn storage_compobj_reopens_with_class_registered_format_and_odd_outputs() {
        unsafe {
            let write = registered!(WriteFmtUserTypeStg, WriteFn);
            let read = registered!(ReadFmtUserTypeStg, ReadFn);
            let (backing, stg) = storage();
            let mut output = [0xa5u8; 14];
            let format = output.as_mut_ptr().add(1).cast::<u16>();
            let label = output.as_mut_ptr().add(5).cast::<*mut u16>();
            assert_eq!(read(stg.as_ptr(), format, label), STG_E_FILENOTFOUND);
            assert_eq!(output, [0xa5; 14]);
            assert_eq!(coml2::WriteClassStg(stg.as_ptr(), &CLASS), S_OK);
            let registered =
                RegisterClipboardFormatW(crate::strings::to_wide_z("OLE test format").as_ptr());
            assert!((0xc000..=0xffff).contains(&registered));
            let text = crate::strings::to_wide_z("StgUsrType");
            let mut odd = vec![0u8; text.len() * 2 + 1];
            std::ptr::copy_nonoverlapping(
                text.as_ptr().cast::<u8>(),
                odd.as_mut_ptr().add(1),
                text.len() * 2,
            );
            assert_eq!(write(stg.as_ptr(), 0, null()), S_OK);
            assert_eq!(
                write(stg.as_ptr(), registered as u16, odd.as_ptr().add(1).cast()),
                S_OK
            );
            let stream = storage_stream(stg.as_ptr(), COMP_OBJ, 0, false).unwrap();
            let mut header = [0u8; 28];
            read_exact(&stream, &mut header).unwrap();
            assert_eq!(&header[..12], &COMP_HEADER);
            assert_eq!(&header[12..], &CLASS.to_bytes());
            assert_eq!(read_word(&stream), Ok(11));
            drop(stream);
            assert_eq!(com_call_slot(stg.as_ptr(), 9, 0, 0, 0), S_OK);
            drop(stg);
            let mut reopened = null_mut();
            assert_eq!(
                coml2::StgOpenStorageOnILockBytes(
                    backing.as_ptr(),
                    null_mut(),
                    MODE,
                    null(),
                    0,
                    &mut reopened,
                ),
                S_OK
            );
            let reopened = ComPtr::from_raw(reopened).unwrap();
            assert_eq!(read(reopened.as_ptr(), format, label), S_OK);
            assert_eq!(format.read_unaligned() as u32, registered);
            assert_eq!(
                crate::strings::from_wide(label.read_unaligned()),
                "StgUsrType"
            );
            assert_eq!(
                (output[0], output[3], output[4], output[13]),
                (0xa5, 0xa5, 0xa5, 0xa5)
            );
            CoTaskMemFree(label.read_unaligned().cast());
            assert_eq!(write(reopened.as_ptr(), 13, null()), S_OK);
            assert_eq!(read(reopened.as_ptr(), format, null_mut()), S_OK);
            assert_eq!(format.read_unaligned(), 13);
            assert_eq!(write(reopened.as_ptr(), 0, null()), S_OK);
            assert_eq!(read(reopened.as_ptr(), format, label), S_OK);
            assert_eq!(format.read_unaligned(), 0);
            assert_eq!(label.read_unaligned().read_unaligned(), 0);
            CoTaskMemFree(label.read_unaligned().cast());
        }
    }

    #[test]
    fn storage_unicode_user_type_and_registered_format_preserve_full_utf16() {
        unsafe {
            let (_backing, stg) = storage();
            let text = crate::strings::to_wide_z("Embedded 表 📄");
            let clip = crate::strings::to_wide_z("Test format 表");
            let id = RegisterClipboardFormatW(clip.as_ptr()) as u16;
            assert!(id >= 0xc000);
            assert_eq!(coml2::WriteClassStg(stg.as_ptr(), &CLASS), S_OK);
            assert_eq!(WriteFmtUserTypeStg(stg.as_ptr(), id, text.as_ptr()), S_OK);
            let mut label = null_mut();
            let mut actual = 0;
            assert_eq!(
                ReadFmtUserTypeStg(stg.as_ptr(), &mut actual, &mut label),
                S_OK
            );
            assert_eq!(actual, id);
            assert_eq!(crate::strings::from_wide(label), "Embedded 表 📄");
            CoTaskMemFree(label.cast());
            let record = read_comp_obj(stg.as_ptr()).unwrap();
            assert_eq!(record.name, text);
            assert_eq!(record.clip_name, Some(clip));
            assert_eq!(WriteFmtUserTypeStg(stg.as_ptr(), 13, text.as_ptr()), S_OK);
            let record = read_comp_obj(stg.as_ptr()).unwrap();
            assert_eq!(record.id, 13);
            assert_eq!(record.name, text);
            assert_eq!(
                WriteFmtUserTypeStg(stg.as_ptr(), id, std::ptr::dangling()),
                E_INVALIDARG
            );
            assert_eq!(
                ReadFmtUserTypeStg(stg.as_ptr(), std::ptr::dangling_mut(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(read_comp_obj(stg.as_ptr()).unwrap().id, 13);
        }
    }

    #[test]
    fn storage_compobj_optional_fields_marker_limits_and_unicode_byte_counts() {
        unsafe {
            let (_backing, stg) = storage();
            let check = |data: &[u8], expected: HRESULT, id: u16, name: &str| {
                let stream =
                    storage_stream(stg.as_ptr(), COMP_OBJ, STGM_WRITE | STGM_CREATE, true).unwrap();
                write_exact(&stream, data).unwrap();
                drop(stream);
                let mut actual = 77;
                let mut label = null_mut();
                assert_eq!(
                    ReadFmtUserTypeStg(stg.as_ptr(), &mut actual, &mut label),
                    expected
                );
                if expected < 0 {
                    assert!(label.is_null());
                    assert_eq!(actual, 77);
                } else {
                    assert_eq!(actual, id);
                    assert_eq!(crate::strings::from_wide(label), name);
                    CoTaskMemFree(label.cast());
                }
            };
            let mut bytes = vec![0x5a; 28]; // all header fields are reserved
            append_ansi(&mut bytes, b"old\0");
            let mut bad = bytes.clone();
            bad.extend_from_slice(&401u32.to_le_bytes());
            check(&bad, DV_E_CLIPFORMAT, 0, "");
            bytes.extend_from_slice(&0xffff_fffeu32.to_le_bytes());
            bytes.extend_from_slice(&13u32.to_le_bytes());
            check(&bytes, S_OK, 13, "old");
            let mut long = bytes.clone();
            long.extend_from_slice(&41u32.to_le_bytes());
            check(&long, S_OK, 13, "old");
            append_ansi(&mut bytes, b"X.Y\0");
            let mut opaque = bytes.clone();
            opaque.extend_from_slice(&0x5566_7788u32.to_le_bytes());
            check(&opaque, S_OK, 13, "old");
            bytes.extend_from_slice(&0x71b2_39f4u32.to_le_bytes());
            let mut odd = bytes.clone();
            odd.extend_from_slice(&3u32.to_le_bytes());
            check(&odd, STG_E_INVALIDHEADER, 0, "");
            bytes.extend_from_slice(&[4, 0, 0, 0, 0x68, 0x88, 0, 0]); // 表 and terminator
            let mut bad = bytes.clone();
            bad.extend_from_slice(&401u32.to_le_bytes());
            check(&bad, DV_E_CLIPFORMAT, 0, "");
            bytes.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 1, 0, 0, 0]);
            check(&bytes, STG_E_READFAULT, 0, "");
            bytes.extend_from_slice(&[0; 4]);
            check(&bytes, S_OK, 1, "表");
        }
    }

    #[test]
    fn storage_rejects_truncated_payloads_without_publishing_outputs() {
        unsafe {
            let (_backing, stg) = storage();
            let mut id = 44;
            let mut label = 1usize as *mut u16;
            let stream = storage_stream(stg.as_ptr(), COMP_OBJ, STGM_WRITE, true).unwrap();
            write_exact(&stream, &[0u8; 12]).unwrap();
            drop(stream);
            assert_eq!(
                ReadFmtUserTypeStg(stg.as_ptr(), &mut id, &mut label),
                STG_E_READFAULT
            );
            let stream =
                storage_stream(stg.as_ptr(), COMP_OBJ, STGM_WRITE | STGM_CREATE, true).unwrap();
            write_exact(&stream, &[0u8; 28]).unwrap();
            write_exact(&stream, &u32::MAX.to_le_bytes()).unwrap();
            drop(stream);
            assert_eq!(
                ReadFmtUserTypeStg(stg.as_ptr(), &mut id, &mut label),
                STG_E_INVALIDHEADER
            );
            assert_eq!(id, 44);
            assert_eq!(label as usize, 1);
            assert_eq!(WriteFmtUserTypeStg(null_mut(), 0, null()), E_INVALIDARG);
            assert_eq!(
                ReadFmtUserTypeStg(null_mut(), null_mut(), null_mut()),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn storage_convert_updates_only_bit_two() {
        unsafe {
            let convert = registered!(SetConvertStg, ConvertFn);
            let (_backing, stg) = storage();
            assert_eq!(convert(null_mut(), TRUE), E_INVALIDARG);
            assert_eq!(coml2::GetConvertStg(stg.as_ptr()), STG_E_FILENOTFOUND);
            assert_eq!(convert(stg.as_ptr(), TRUE), S_OK);
            assert_eq!(convert(stg.as_ptr(), TRUE), S_OK);
            assert_eq!(coml2::GetConvertStg(stg.as_ptr()), S_OK);
            let stream = storage_stream(stg.as_ptr(), OLE, STGM_READWRITE, false).unwrap();
            let mut original = [0u8; 20];
            read_exact(&stream, &mut original).unwrap();
            assert_eq!(&original[..8], &[1, 0, 0, 2, 4, 0, 0, 0]);
            assert_eq!(&original[8..], &[0; 12]);
            assert_eq!(com_call_slot(stream.as_ptr(), 5, 4, 0, 0), S_OK);
            write_exact(&stream, &[0x87, 1, 2, 3, 4, 5, 6, 7]).unwrap();
            drop(stream);
            assert_eq!(convert(stg.as_ptr(), FALSE), S_OK);
            assert_eq!(coml2::GetConvertStg(stg.as_ptr()), S_FALSE);
            let stream = storage_stream(stg.as_ptr(), OLE, 0, false).unwrap();
            read_exact(&stream, &mut original).unwrap();
            assert_eq!(&original[4..12], &[0x83, 1, 2, 3, 4, 5, 6, 7]);
            drop(stream);
            let stream = storage_stream(stg.as_ptr(), OLE, STGM_CREATE | STGM_WRITE, true).unwrap();
            write_exact(&stream, &[1, 2]).unwrap();
            drop(stream);
            assert_eq!(convert(stg.as_ptr(), TRUE), STG_E_READFAULT);
        }
    }

    #[derive(Debug, PartialEq)]
    enum Event {
        Status(u32),
        Load(usize),
        Init(usize, Guid),
        Site(usize),
        Run,
        Cache(u16, u32, i32, u32, u32),
        Device(u8),
    }

    struct Object {
        calls: RefCell<Vec<Event>>,
        fail_load: Cell<bool>,
        cache: Cell<bool>,
        fail_cache: Cell<bool>,
        invalid_result: Cell<Option<Guid>>,
        rewrite: Cell<*mut super::super::clipboard::FormatEtc>,
    }

    unsafe extern "win64" fn object_qi(
        this: *mut ComObj<Object>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if (*this).inner.invalid_result.get() == Some(iid.read_unaligned()) {
            out.write_unaligned(std::ptr::dangling_mut());
            return S_OK;
        }
        if iid.read_unaligned() == IID_OLE_CACHE && (*this).inner.cache.get() {
            static CACHE: OnceLock<[usize; 4]> = OnceLock::new();
            let table = register_vtable_once(&CACHE, || {
                [
                    cache_qi as *const () as usize,
                    com_add_ref::<ComPtr> as *const () as usize,
                    com_release::<ComPtr> as *const () as usize,
                    object_cache as *const () as usize,
                ]
            });
            let Some(owner) = ComPtr::retain(this.cast()) else {
                return E_POINTER;
            };
            out.write_unaligned(ComObj::new(table, owner).cast());
            return S_OK;
        }
        qi_helper(
            this,
            iid,
            out,
            &[
                IID_OLE_OBJECT,
                IID_PERSIST_STORAGE,
                super::super::IID_IRUNNABLE_OBJECT,
            ],
        )
    }

    unsafe extern "win64" fn object_status(
        this: *mut ComObj<Object>,
        aspect: u32,
        _status: *mut u32,
    ) -> HRESULT {
        (*this).inner.calls.borrow_mut().push(Event::Status(aspect));
        E_FAIL // Advisory failure must not abort Load or InitNew.
    }

    unsafe extern "win64" fn object_load(
        this: *mut ComObj<Object>,
        storage: *mut c_void,
    ) -> HRESULT {
        (*this)
            .inner
            .calls
            .borrow_mut()
            .push(Event::Load(storage as usize));
        if (*this).inner.fail_load.get() {
            E_FAIL
        } else {
            S_OK
        }
    }

    unsafe extern "win64" fn object_init(
        this: *mut ComObj<Object>,
        storage: *mut c_void,
    ) -> HRESULT {
        let mut class = Guid::ZERO;
        let hr = coml2::ReadClassStg(storage, &mut class);
        (*this)
            .inner
            .calls
            .borrow_mut()
            .push(Event::Init(storage as usize, class));
        hr
    }

    unsafe extern "win64" fn object_site(this: *mut ComObj<Object>, site: *mut c_void) -> HRESULT {
        (*this)
            .inner
            .calls
            .borrow_mut()
            .push(Event::Site(site as usize));
        S_OK
    }

    unsafe extern "win64" fn object_run(this: *mut ComObj<Object>, _bind: *mut c_void) -> HRESULT {
        (*this).inner.calls.borrow_mut().push(Event::Run);
        let original = (*this).inner.rewrite.replace(null_mut());
        if !original.is_null() {
            let mut request = original.read_unaligned();
            request.cf = 42;
            request.ptd.add(12).write(b'B');
            original.write_unaligned(request);
        }
        S_OK
    }

    unsafe extern "win64" fn cache_qi(
        this: *mut ComObj<ComPtr>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        crate::com::com_call_qi((*this).inner.as_ptr(), iid, out)
    }

    unsafe extern "win64" fn object_cache(
        this: *mut ComObj<ComPtr>,
        request: *const super::super::clipboard::FormatEtc,
        flags: u32,
        connection: *mut u32,
    ) -> HRESULT {
        let obj = (*this).inner.as_ptr().cast::<ComObj<Object>>();
        let fmt = request.read_unaligned();
        (*obj).inner.calls.borrow_mut().push(Event::Cache(
            fmt.cf, fmt.aspect, fmt.index, fmt.tymed, flags,
        ));
        if !fmt.ptd.is_null() {
            (*obj)
                .inner
                .calls
                .borrow_mut()
                .push(Event::Device(fmt.ptd.add(12).read()));
        }
        if (*obj).inner.fail_cache.get() {
            return E_FAIL;
        }
        connection.write_unaligned(123);
        S_OK
    }

    unsafe extern "win64" fn factory_qi(
        this: *mut ComObj<ComPtr>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IClassFactory])
    }

    unsafe extern "win64" fn factory_create(
        this: *mut ComObj<ComPtr>,
        _outer: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        crate::com::com_call_qi((*this).inner.as_ptr(), iid, out)
    }

    struct Server {
        cookie: u32,
        object: *mut ComObj<Object>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            unsafe {
                CoRevokeClassObject(self.cookie);
            }
        }
    }

    impl Server {
        unsafe fn new(class: Guid) -> Self {
            static OBJECT: OnceLock<[usize; 23]> = OnceLock::new();
            static FACTORY: OnceLock<[usize; 5]> = OnceLock::new();
            let table = register_vtable_once(&OBJECT, || {
                let mut table = [0usize; 23];
                table[0] = object_qi as *const () as usize;
                table[1] = com_add_ref::<Object> as *const () as usize;
                table[2] = com_release::<Object> as *const () as usize;
                table[3] = object_site as *const () as usize;
                table[4] = object_run as *const () as usize;
                table[5] = object_init as *const () as usize;
                table[6] = object_load as *const () as usize;
                table[22] = object_status as *const () as usize;
                table
            });
            let object = ComObj::new(
                table,
                Object {
                    calls: RefCell::new(Vec::new()),
                    fail_load: Cell::new(false),
                    cache: Cell::new(true),
                    fail_cache: Cell::new(false),
                    invalid_result: Cell::new(None),
                    rewrite: Cell::new(null_mut()),
                },
            );
            let table = register_vtable_once(&FACTORY, || {
                [
                    factory_qi as *const () as usize,
                    com_add_ref::<ComPtr> as *const () as usize,
                    com_release::<ComPtr> as *const () as usize,
                    factory_create as *const () as usize,
                    0,
                ]
            });
            let factory = ComObj::new(table, ComPtr::from_raw(object.cast()).unwrap());
            let mut cookie = 0;
            assert_eq!(
                CoRegisterClassObject(class.to_bytes().as_ptr(), factory.cast(), 1, 1, &mut cookie),
                S_OK
            );
            assert_eq!(com_call_release(factory.cast()), 1);
            Self { cookie, object }
        }
    }

    #[test]
    fn storage_load_registered_server_dispatch_and_failure_release() {
        use Event::*;
        unsafe {
            let load = registered!(OleLoad, LoadFn);
            let server = Server::new(CLASS);
            let object = server.object;
            let (_backing, stg) = storage();
            assert_eq!(coml2::WriteClassStg(stg.as_ptr(), &CLASS), S_OK);
            let iid = IID_OLE_OBJECT.to_bytes();
            let mut output = [0u8; 9];
            let out = output.as_mut_ptr().add(1).cast::<*mut c_void>();
            let site = 0x1234usize as *mut c_void;
            assert_eq!(load(stg.as_ptr(), iid.as_ptr(), site, out), S_OK);
            assert_eq!(out.read_unaligned(), object.cast());
            assert_eq!(
                (*object).inner.calls.take(),
                [Status(1), Load(stg.as_usize()), Site(site as usize)]
            );
            assert_eq!(com_call_release(out.read_unaligned()), 1);
            (*object).inner.fail_load.set(true);
            assert_eq!(load(stg.as_ptr(), iid.as_ptr(), site, out), E_FAIL);
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                (*object).inner.calls.take(),
                [Status(1), Load(stg.as_usize())]
            );
            assert_eq!(ComObj::ref_count(object), 1);
        }
    }

    #[test]
    fn storage_rejects_unmapped_persist_and_cache_results_without_releasing_them() {
        unsafe {
            let class = guid("6eaf6f5d-f483-40e3-a551-a12d6c76846e");
            let server = Server::new(class);
            let (_backing, storage) = storage();
            assert_eq!(coml2::WriteClassStg(storage.as_ptr(), &class), S_OK);
            let iid = IID_OLE_OBJECT.to_bytes();
            let mut out = std::ptr::dangling_mut();
            let state = &(*server.object).inner;
            state.invalid_result.set(Some(IID_PERSIST_STORAGE));
            assert_eq!(
                OleLoad(storage.as_ptr(), iid.as_ptr(), null_mut(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            assert!(state.calls.borrow().is_empty());
            assert_eq!(ComObj::ref_count(server.object), 1);

            state.invalid_result.set(Some(IID_OLE_CACHE));
            assert_eq!(
                OleCreate(
                    class.to_bytes().as_ptr(),
                    iid.as_ptr(),
                    OLERENDER_DRAW,
                    null_mut(),
                    null_mut(),
                    storage.as_ptr(),
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(
                state.calls.take(),
                [Event::Init(storage.as_usize(), class), Event::Run]
            );
            assert_eq!(ComObj::ref_count(server.object), 1);
        }
    }

    #[test]
    fn storage_create_captures_format_and_target_before_reentrant_run() {
        use super::super::clipboard::FormatEtc;
        use Event::*;
        unsafe {
            let class = guid("9b8edb3a-58b9-4eda-a300-2297d6a7d493");
            let server = Server::new(class);
            let object = server.object;
            let (_backing, stg) = storage();
            let mut output = null_mut();
            let out = std::ptr::addr_of_mut!(output);
            let create = |format: *mut FormatEtc| {
                OleCreate(
                    class.to_bytes().as_ptr(),
                    IID_OLE_OBJECT.to_bytes().as_ptr(),
                    OLERENDER_FORMAT,
                    format.cast(),
                    null_mut(),
                    stg.as_ptr(),
                    out,
                )
            };
            assert_eq!(create(std::ptr::dangling_mut()), E_INVALIDARG);
            let mut target = [16u8, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, b'A', 0, 0, 0];
            let mut request = FormatEtc {
                cf: 1,
                ptd: target.as_mut_ptr(),
                aspect: 1,
                index: -1,
                tymed: 1,
            };
            let format = std::ptr::addr_of_mut!(request);
            target[0] = 8;
            assert_eq!(create(format), 0x8004_0065u32 as HRESULT); // DV_E_DVTARGETDEVICE
            assert!(output.is_null());
            assert!((*object).inner.calls.take().is_empty());
            target[0] = 16;
            (*object).inner.rewrite.set(format);
            assert_eq!(create(format), S_OK);
            assert_eq!((request.cf, target[12]), (42, b'B'));
            assert_eq!(
                (*object).inner.calls.take(),
                [
                    Init(stg.as_usize(), class),
                    Run,
                    Cache(1, 1, -1, 1, 2),
                    Device(b'A')
                ]
            );
            assert_eq!(com_call_release(output), 1);
        }
    }

    #[test]
    fn storage_rejects_unmapped_abi_arguments_before_activation_or_writing() {
        unsafe {
            let invalid = std::ptr::dangling_mut::<c_void>();
            let iid = IID_OLE_OBJECT.to_bytes();
            let mut output = invalid;
            assert_eq!(
                OleLoad(invalid, iid.as_ptr(), null_mut(), &mut output),
                E_POINTER
            );
            assert!(output.is_null());
            let (_backing, stg) = storage();
            assert_eq!(
                OleLoad(
                    stg.as_ptr(),
                    iid.as_ptr(),
                    null_mut(),
                    std::ptr::dangling_mut()
                ),
                E_POINTER
            );
            assert_eq!(
                OleCreate(
                    std::ptr::dangling(),
                    iid.as_ptr(),
                    0,
                    null_mut(),
                    null_mut(),
                    stg.as_ptr(),
                    &mut output
                ),
                E_POINTER
            );
            assert_eq!(WriteFmtUserTypeStg(invalid, 1, null()), E_POINTER);
            assert_eq!(
                ReadFmtUserTypeStg(invalid, null_mut(), null_mut()),
                E_POINTER
            );
            assert_eq!(SetConvertStg(invalid, 1), E_POINTER);
        }
    }

    #[test]
    fn storage_create_orders_initialization_site_run_and_optional_cache() {
        use Event::*;
        type Create = unsafe extern "win64" fn(
            *const u8,
            *const u8,
            u32,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT;
        unsafe {
            let create = registered!(OleCreate, Create);
            let class = guid("ad287213-ad31-4d54-9c7a-1577921248ee");
            let server = Server::new(class);
            let object = server.object;
            let (_backing, stg) = storage();
            let iid = IID_OLE_OBJECT.to_bytes();
            let mut output = [0u8; 9];
            let out = output.as_mut_ptr().add(1).cast::<*mut c_void>();
            let invoke = |mode, fmt, site| {
                create(
                    class.to_bytes().as_ptr(),
                    iid.as_ptr(),
                    mode,
                    fmt,
                    site,
                    stg.as_ptr(),
                    out,
                )
            };
            let site = 0x1234usize as *mut c_void;
            assert_eq!(invoke(OLERENDER_DRAW, null_mut(), site), S_OK);
            assert_eq!(
                (*object).inner.calls.take(),
                [
                    Status(1),
                    Init(stg.as_usize(), class),
                    Site(site as usize),
                    Run,
                    Cache(0, 1, -1, 0, 2),
                ]
            );
            assert_eq!(com_call_release(out.read_unaligned()), 1);
            assert_eq!(invoke(OLERENDER_ASIS, null_mut(), null_mut()), S_OK);
            assert_eq!((*object).inner.calls.take(), [Init(stg.as_usize(), class)]);
            assert_eq!(com_call_release(out.read_unaligned()), 1);
            assert_eq!(
                invoke(OLERENDER_FORMAT, null_mut(), null_mut()),
                E_INVALIDARG
            );
            assert!(out.read_unaligned().is_null());
            let mut request = [0u8; 33];
            let format = request
                .as_mut_ptr()
                .add(1)
                .cast::<super::super::clipboard::FormatEtc>();
            format.write_unaligned(super::super::clipboard::FormatEtc {
                cf: 1,
                ptd: null_mut(),
                aspect: 1,
                index: -1,
                tymed: 1,
            });
            (*object).inner.fail_cache.set(true);
            assert_eq!(invoke(OLERENDER_FORMAT, format.cast(), null_mut()), E_FAIL);
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                (*object).inner.calls.take(),
                [Init(stg.as_usize(), class), Run, Cache(1, 1, -1, 1, 2)]
            );
            assert_eq!(ComObj::ref_count(object), 1);
            (*object).inner.cache.set(false);
            assert_eq!(invoke(OLERENDER_DRAW, null_mut(), null_mut()), S_OK);
            assert_eq!(
                (*object).inner.calls.take(),
                [Init(stg.as_usize(), class), Run]
            );
            assert_eq!(com_call_release(out.read_unaligned()), 1);
        }
    }

    #[test]
    fn document_bit_open_or_create_and_string_stream_roundtrip() {
        unsafe {
            let (_backing, stg) = storage();
            assert_eq!(GetDocumentBitStg(null_mut()), E_INVALIDARG);
            assert_eq!(GetDocumentBitStg(stg.as_ptr()), S_FALSE);
            assert_eq!(SetConvertStg(stg.as_ptr(), TRUE), S_OK);
            assert_eq!(GetDocumentBitStg(stg.as_ptr()), S_FALSE);
            assert_eq!(SetDocumentBitStg(stg.as_ptr(), TRUE), S_OK);
            assert_eq!(GetDocumentBitStg(stg.as_ptr()), S_OK);
            assert_eq!(coml2::GetConvertStg(stg.as_ptr()), S_OK);
            assert_eq!(SetDocumentBitStg(stg.as_ptr(), FALSE), S_OK);
            assert_eq!(GetDocumentBitStg(stg.as_ptr()), S_FALSE);
            assert_eq!(coml2::GetConvertStg(stg.as_ptr()), S_OK);

            let mut raw_stm = [0x55u8; 10];
            let out_stm = raw_stm.as_mut_ptr().add(1).cast::<*mut c_void>();
            let name = crate::strings::to_wide_z("Strings");
            assert_eq!(OpenOrCreateStream(null_mut(), name.as_ptr(), out_stm), E_INVALIDARG);
            assert_eq!(OpenOrCreateStream(stg.as_ptr(), std::ptr::null(), out_stm), STG_E_INVALIDNAME);
            assert_eq!(OpenOrCreateStream(stg.as_ptr(), name.as_ptr(), null_mut()), E_POINTER);
            assert_eq!(OpenOrCreateStream(stg.as_ptr(), name.as_ptr(), out_stm), S_OK);
            let stm1 = ComPtr::from_raw(out_stm.read_unaligned()).unwrap();
            let text = crate::strings::to_wide_z("Hello OLE");
            assert_eq!(WriteStringStream(stm1.as_ptr(), text.as_ptr()), S_OK);
            assert_eq!(WriteStringStream(stm1.as_ptr(), std::ptr::null()), S_OK);
            drop(stm1);

            // Re-opening existing stream preserves written string payloads.
            assert_eq!(OpenOrCreateStream(stg.as_ptr(), name.as_ptr(), out_stm), S_OK);
            let stm2 = ComPtr::from_raw(out_stm.read_unaligned()).unwrap();
            let mut raw_str = [0xa5u8; 10];
            let out_str = raw_str.as_mut_ptr().add(1).cast::<*mut u16>();
            assert_eq!(ReadStringStream(stm2.as_ptr(), out_str), S_OK);
            let ptr = out_str.read_unaligned();
            assert!(!ptr.is_null());
            let read_back = read_wide_z(ptr).unwrap();
            assert_eq!(read_back, text);
            CoTaskMemFree(ptr.cast());
            assert_eq!(ReadStringStream(stm2.as_ptr(), out_str), S_OK);
            assert!(out_str.read_unaligned().is_null());
            assert_eq!(ReadStringStream(stm2.as_ptr(), out_str), STG_E_READFAULT);
            assert_eq!((raw_stm[0], raw_stm[9]), (0x55, 0x55));
            assert_eq!((raw_str[0], raw_str[9]), (0xa5, 0xa5));
        }
    }
}
