//! Historic Windows 7 SP1 x64 `mfplat.dll` event binary serialization,
//! GUID creation, feature-version gating, and stream-descriptor media-type
//! protection exports.
//!
//! Verified statically via read-only disassembly and exact CodeView RSDS PDB
//! symbol mapping (`OMAP_FROM_SRC`) against Microsoft Windows 7 SP1 x64
//! `mfplat.dll` (`12.0.7601.24499`, `ImageBase 0x7ff385d0000`,
//! `TimeDateStamp 0x5d011578`, `SizeOfImage 0x6d000`, MSDL key `5D0115786d000`,
//! SHA-256 `b54f3ceda255c4a8b6850f55d34acb36ff88db4229fa4f323c222c367e54135e`;
//! RSDS `MFPLAT.pdb` `4D4377279C184042B95A7091566E033B2`, SHA-256
//! `bd41f92c2adbc54f7598c88db42e0a9cbaa654198074127e1a817426127a5fea`).
//!
//! Exports implemented here:
//! - `MFSerializeEvent` (Win7 ord `#130`, RVA `0x12f34..0x12fce`;
//!   `CEventBinaryWriter::Serialize` `0x25f18`, `SerializeEventAttributes`
//!   `0x254f0`, `SerializeVariant` `0x25b24`, `CBinaryWriter::WriteVariantValue`
//!   `0x241e0`, `WriteMediaType` `0x2403c`, `CBufferWriter::WriteUnknownByRef`
//!   `0x2186c`, `CDCOMInterfaceMashallerHelper::MarshalInterface` `0x24e08`)
//! - `MFDeserializeEvent` (Win7 ord `#77`, RVA `0x12fd8..0x1301a`;
//!   `CEventBinaryReader::Deserialize` `0x26034`, `DeserializeEventAttributes`
//!   `0x255b8`, `DeserializeVariant` `0x25c34`, `CBinaryReader::ReadVariantValue`
//!   `0x2465c`, `ReadMediaType` `0x244c0`, `CBufferReader::ReadUnknownByRef`
//!   `0x20d38`, `CDCOMInterfaceMashallerHelper::UnMarshalInterface` `0x24f64`)
//! - `MFCreateGuid` (Win7 ord `#2`, RVA `0x284d4`, `?MFCreateGuid@@YAJPEAU_GUID@@@Z`,
//!   tail-jumps directly to `ole32.dll!CoCreateGuid`)
//! - `MFIsFeatureEnabled` (Win7 ord `#6`, RVA `0x28514..0x28534`,
//!   `?MFIsFeatureEnabled@@YAHW4MF_DEPENDENT_FEATURE@@@Z`: returns `TRUE` for
//!   `feature != 0`, or `(MFGetPlatformVersion() & 0xFFFF0000) >= 0x00020000`
//!   for `feature == 0`)
//! - `MFStreamDescriptorProtectMediaType` (Win7 ord `#136`, RVA `0x1a9d0..0x1a9e1`;
//!   `CMFMediaTypeHandlerBase::ProtectMediaType` `0x26778..0x2682b`, wrapping each
//!   media type via `MFWrapMediaType` with `MFMediaType_Protected` at RVA `0x46488`)

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use crate::com::{com_call_qi, com_call_slot, guid, ComPtr, Guid, IID_IUnknown};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::combase::{CoMarshalInterface, CoUnmarshalInterface};
use crate::misc::mf::{check_hr, receive_com};
use crate::misc::ole32::{
    CoCreateGuid, CoTaskMemAlloc, CoTaskMemFree, CreateStreamOnHGlobal, PropVariantClear,
};
use crate::misc::oleaut32::{SysAllocStringLen, SysStringByteLen};
use crate::types::{
    BOOL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, S_OK, TRUE,
};

use super::attributes::AttributeBlob;
use super::{
    E_UNEXPECTED, IID_IMFMediaType, MFCreateMediaEvent, MFCreateMemoryStream,
    MFDeserializeMediaTypeFromStream, MFGetPlatformVersion, MFInitAttributesFromBlob,
    MFSerializeMediaTypeToStream,
};

// ============================================================================
// Constants & Limits
// ============================================================================

/// `MFMediaType_Protected` (`{7b4b6fe6-9d04-4494-be14-7e0bd076c8e4}`), verified
/// at Win7 SP1 x64 `mfplat.dll` RVA `0x46488` in
/// `CMFMediaTypeHandlerBase::ProtectMediaType` (`0x267ba`).
const MF_MEDIA_TYPE_PROTECTED: Guid = guid("7b4b6fe6-9d04-4494-be14-7e0bd076c8e4");

const PROPVARIANT_SIZE: usize = 24;
const MAX_EVENT_BYTES: usize = 64 * 1024 * 1024;
const MAX_STRING_BYTES: usize = 16 * 1024 * 1024;
const MAX_STRING_CHARS: usize = 8 * 1024 * 1024;
const MAX_VECTOR_ELEMS: u32 = 65_536;
const MAX_VARIANT_DEPTH: u32 = 16;

const MSHCTX_INPROC: u32 = 3;
const STREAM_SEEK_SET: u32 = 0;
const STREAM_SEEK_CUR: u32 = 1;

// Exact VARTYPE values handled by CBinaryWriter::WriteVariantValue (0x241e0)
// and CBinaryReader::ReadVariantValue (0x2465c), plus VT_UNKNOWN in
// CEventBinaryWriter::SerializeVariant (0x25b24) / DeserializeVariant (0x25c34).
const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_FILETIME: u16 = 64;
const VT_BLOB: u16 = 65;
const VT_CLSID: u16 = 72;
const VT_VECTOR: u16 = 0x1000;

const VT_VECTOR_I2: u16 = VT_VECTOR | VT_I2;
const VT_VECTOR_I4: u16 = VT_VECTOR | VT_I4;
const VT_VECTOR_R4: u16 = VT_VECTOR | VT_R4;
const VT_VECTOR_R8: u16 = VT_VECTOR | VT_R8;
const VT_VECTOR_VARIANT: u16 = VT_VECTOR | VT_VARIANT;
const VT_VECTOR_I1: u16 = VT_VECTOR | VT_I1;
const VT_VECTOR_UI1: u16 = VT_VECTOR | VT_UI1;
const VT_VECTOR_UI2: u16 = VT_VECTOR | VT_UI2;
const VT_VECTOR_UI4: u16 = VT_VECTOR | VT_UI4;
const VT_VECTOR_I8: u16 = VT_VECTOR | VT_I8;
const VT_VECTOR_UI8: u16 = VT_VECTOR | VT_UI8;
const VT_VECTOR_BLOB: u16 = VT_VECTOR | VT_BLOB;

// ============================================================================
// Checked Guest Memory & RAII Helpers
// ============================================================================

#[inline]
fn readable(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, std::mem::size_of::<T>(), true).is_none()
}

/// Owns a 24-byte Win64 `PROPVARIANT` buffer and releases any allocated
/// payload on drop, including `VT_VECTOR | VT_BLOB` (which `ole32::PropVariantClear`
/// does not handle directly).
struct PropVariantGuard([u8; PROPVARIANT_SIZE]);

impl PropVariantGuard {
    fn empty() -> Self {
        Self([0u8; PROPVARIANT_SIZE])
    }

    fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }
}

unsafe fn clear_propvariant_buf(pv: *mut u8) {
    let vt = pv.cast::<u16>().read_unaligned();
    if vt == VT_VECTOR_BLOB {
        let count = pv.add(8).cast::<u32>().read_unaligned() as usize;
        let elems = pv.add(16).cast::<*mut u8>().read_unaligned();
        if !elems.is_null() {
            for i in 0..count {
                let blob_ptr = elems.add(i * 16 + 8).cast::<*mut c_void>().read_unaligned();
                if !blob_ptr.is_null() {
                    CoTaskMemFree(blob_ptr);
                }
            }
            CoTaskMemFree(elems.cast());
        }
        std::ptr::write_bytes(pv, 0, PROPVARIANT_SIZE);
    } else if vt == VT_VECTOR_VARIANT {
        let count = pv.add(8).cast::<u32>().read_unaligned() as usize;
        let elems = pv.add(16).cast::<*mut u8>().read_unaligned();
        if !elems.is_null() {
            for i in 0..count {
                clear_propvariant_buf(elems.add(i * PROPVARIANT_SIZE));
            }
            CoTaskMemFree(elems.cast());
        }
        std::ptr::write_bytes(pv, 0, PROPVARIANT_SIZE);
    } else {
        let _ = PropVariantClear(pv);
    }
}

impl Drop for PropVariantGuard {
    fn drop(&mut self) {
        unsafe { clear_propvariant_buf(self.0.as_mut_ptr()) };
    }
}

/// Calls a 1-arg COM method `HRESULT Method(this, arg1)` after validating the
/// guest/native vtable slot.
unsafe fn call_com_1(obj: *mut c_void, slot: usize, arg1: u64) -> HRESULT {
    let target = match validated_com_method(obj, slot) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    crate::call_guest8(target, obj as u64, arg1, 0, 0, 0, 0, 0, 0) as HRESULT
}

/// Reads all bytes written so far into a growable `HGLOBAL`-backed `IStream`
/// by querying its current position, rewinding to 0, and reading back.
unsafe fn read_written_stream_bytes(stream: &ComPtr) -> Result<Vec<u8>, HRESULT> {
    let mut end_pos = 0u64;
    check_hr(com_call_slot(
        stream.as_ptr(),
        5, // IStream::Seek
        0,
        STREAM_SEEK_CUR as u64,
        (&mut end_pos as *mut u64) as u64,
    ))?;
    let len = usize::try_from(end_pos).map_err(|_| E_OUTOFMEMORY)?;
    if len > MAX_EVENT_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    check_hr(com_call_slot(
        stream.as_ptr(),
        5, // IStream::Seek
        0,
        STREAM_SEEK_SET as u64,
        0,
    ))?;
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    out.resize(len, 0);
    let mut offset = 0usize;
    while offset < len {
        let mut got = 0u32;
        let chunk = (len - offset).min(u32::MAX as usize) as u32;
        check_hr(com_call_slot(
            stream.as_ptr(),
            3, // ISequentialStream::Read
            out.as_mut_ptr().add(offset) as u64,
            chunk as u64,
            (&mut got as *mut u32) as u64,
        ))?;
        if got == 0 || (got as usize) > len - offset {
            return Err(E_UNEXPECTED);
        }
        offset += got as usize;
    }
    Ok(out)
}

// ============================================================================
// Win7 SP1 CEventBinaryWriter / CEventBinaryReader Wire Codec
// ============================================================================

#[derive(Default)]
struct EventWriter {
    buf: Vec<u8>,
}

impl EventWriter {
    fn write_bytes(&mut self, data: &[u8]) -> Result<(), HRESULT> {
        if data.len() > MAX_EVENT_BYTES.saturating_sub(self.buf.len()) {
            return Err(E_OUTOFMEMORY);
        }
        self.buf.try_reserve(data.len()).map_err(|_| E_OUTOFMEMORY)?;
        self.buf.extend_from_slice(data);
        Ok(())
    }

    fn write_u16(&mut self, v: u16) -> Result<(), HRESULT> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_u32(&mut self, v: u32) -> Result<(), HRESULT> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_u64(&mut self, v: u64) -> Result<(), HRESULT> {
        self.write_bytes(&v.to_le_bytes())
    }

    /// Mirrors `CEventBinaryWriter::SerializeVariant` (`0x25b24`).
    unsafe fn write_event_variant(&mut self, pv: *const u8) -> Result<(), HRESULT> {
        let vt = pv.cast::<u16>().read_unaligned();
        self.write_u16(vt)?;
        if vt == VT_UNKNOWN {
            let punk = pv.add(8).cast::<*mut c_void>().read_unaligned();
            if punk.is_null() {
                self.write_u32(0)?;
                return Ok(());
            }
            if validated_com_method(punk, 0).is_err() {
                return Err(E_POINTER);
            }
            self.write_u32(1)?;
            let mut mt_raw: *mut c_void = null_mut();
            let qi_hr = com_call_qi(punk, &IID_IMFMediaType, &mut mt_raw);
            if qi_hr >= 0 && !mt_raw.is_null() {
                let mt = ComPtr::from_raw(mt_raw).ok_or(E_UNEXPECTED)?;
                self.write_u32(0)?;
                let stm = receive_com(|out| CreateStreamOnHGlobal(null_mut(), TRUE, out))?;
                check_hr(MFSerializeMediaTypeToStream(mt.as_ptr(), stm.as_ptr()))?;
                let bytes = read_written_stream_bytes(&stm)?;
                self.write_bytes(&bytes)?;
            } else {
                // Non-IMFMediaType IUnknown: CBufferWriter::WriteUnknownByRef (0x2186c)
                // followed by CDCOMInterfaceMashallerHelper::MarshalInterface (0x24e08).
                self.write_u32(1)?; // is_byref = 1
                self.write_u32(1)?; // has_obj = 1
                let stm = receive_com(|out| CreateStreamOnHGlobal(null_mut(), TRUE, out))?;
                check_hr(CoMarshalInterface(
                    stm.as_ptr(),
                    &IID_IUnknown,
                    punk,
                    MSHCTX_INPROC,
                    null_mut(),
                    0,
                ))?;
                let bytes = read_written_stream_bytes(&stm)?;
                if bytes.is_empty() {
                    return Err(E_UNEXPECTED);
                }
                self.write_u64(bytes.len() as u64)?;
                self.write_bytes(&bytes)?;
            }
            return Ok(());
        }
        let mut budget = MAX_VECTOR_ELEMS;
        self.write_variant_value(vt, pv, 0, &mut budget)
    }

    /// Mirrors `CBinaryWriter::WriteVariant` (`0x241a0`).
    unsafe fn write_nested_variant(
        &mut self,
        pv: *const u8,
        depth: u32,
        budget: &mut u32,
    ) -> Result<(), HRESULT> {
        if depth >= MAX_VARIANT_DEPTH {
            return Err(E_INVALIDARG);
        }
        let vt = pv.cast::<u16>().read_unaligned();
        self.write_u16(vt)?;
        self.write_variant_value(vt, pv, depth + 1, budget)
    }

    /// Mirrors `CBinaryWriter::WriteVariantValue` (`0x241e0..0x244a0`).
    unsafe fn write_variant_value(
        &mut self,
        vt: u16,
        pv: *const u8,
        depth: u32,
        budget: &mut u32,
    ) -> Result<(), HRESULT> {
        match vt {
            VT_EMPTY | VT_NULL => Ok(()),
            VT_I1 | VT_UI1 => {
                let b = pv.add(8).read_unaligned();
                self.write_bytes(&[b])
            }
            VT_I2 | VT_BOOL | VT_UI2 => {
                let mut tmp = [0u8; 2];
                std::ptr::copy_nonoverlapping(pv.add(8), tmp.as_mut_ptr(), 2);
                self.write_bytes(&tmp)
            }
            VT_I4 | VT_R4 | VT_ERROR | VT_UI4 | VT_INT | VT_UINT => {
                let mut tmp = [0u8; 4];
                std::ptr::copy_nonoverlapping(pv.add(8), tmp.as_mut_ptr(), 4);
                self.write_bytes(&tmp)
            }
            VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 | VT_FILETIME => {
                let mut tmp = [0u8; 8];
                std::ptr::copy_nonoverlapping(pv.add(8), tmp.as_mut_ptr(), 8);
                self.write_bytes(&tmp)
            }
            VT_BSTR => {
                let bstr = pv.add(8).cast::<*mut u16>().read_unaligned();
                if bstr.is_null() {
                    return self.write_u32(0);
                }
                let prefix = (bstr as usize).checked_sub(4).ok_or(E_POINTER)? as *const u8;
                if !readable(prefix, 4) {
                    return Err(E_POINTER);
                }
                let cb = SysStringByteLen(bstr) as usize;
                if cb > MAX_STRING_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                if cb > 0 && !readable(bstr.cast::<u8>(), cb) {
                    return Err(E_POINTER);
                }
                self.write_u32(cb as u32)?;
                if cb > 0 {
                    let bytes = std::slice::from_raw_parts(bstr.cast::<u8>(), cb);
                    self.write_bytes(bytes)?;
                }
                Ok(())
            }
            VT_LPSTR => {
                let s = pv.add(8).cast::<*const u8>().read_unaligned();
                if s.is_null() {
                    return Err(E_POINTER);
                }
                let raw = read_terminated_bytes::<1>(s as usize, MAX_STRING_BYTES)
                    .map_err(|_| E_POINTER)?;
                let len = u32::try_from(raw.len() + 1).map_err(|_| E_OUTOFMEMORY)?;
                self.write_u32(len)?;
                self.write_bytes(&raw)?;
                self.write_bytes(&[0])
            }
            VT_LPWSTR => {
                let s = pv.add(8).cast::<*const u16>().read_unaligned();
                if s.is_null() {
                    return Err(E_POINTER);
                }
                let raw = read_terminated_bytes::<2>(s as usize, MAX_STRING_CHARS)
                    .map_err(|_| E_POINTER)?;
                let len = u32::try_from(raw.len() + 2).map_err(|_| E_OUTOFMEMORY)?;
                self.write_u32(len)?;
                self.write_bytes(&raw)?;
                self.write_bytes(&[0, 0])
            }
            VT_BLOB => {
                let cb = pv.add(8).cast::<u32>().read_unaligned() as usize;
                let data = pv.add(16).cast::<*const u8>().read_unaligned();
                if cb > MAX_EVENT_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                if cb > 0 && !readable(data, cb) {
                    return Err(E_POINTER);
                }
                self.write_u32(cb as u32)?;
                if cb > 0 {
                    self.write_bytes(std::slice::from_raw_parts(data, cb))?;
                }
                Ok(())
            }
            VT_CLSID => {
                let ptr = pv.add(8).cast::<*const u8>().read_unaligned();
                if !readable(ptr, 16) {
                    return Err(E_POINTER);
                }
                self.write_bytes(std::slice::from_raw_parts(ptr, 16))
            }
            VT_VECTOR_I1 | VT_VECTOR_UI1 | VT_VECTOR_I2 | VT_VECTOR_UI2 | VT_VECTOR_I4
            | VT_VECTOR_R4 | VT_VECTOR_UI4 | VT_VECTOR_R8 | VT_VECTOR_I8 | VT_VECTOR_UI8 => {
                let elem_size: usize = match vt {
                    VT_VECTOR_I1 | VT_VECTOR_UI1 => 1,
                    VT_VECTOR_I2 | VT_VECTOR_UI2 => 2,
                    VT_VECTOR_I4 | VT_VECTOR_R4 | VT_VECTOR_UI4 => 4,
                    _ => 8,
                };
                let count = pv.add(8).cast::<u32>().read_unaligned();
                *budget = budget.checked_sub(count).ok_or(E_INVALIDARG)?;
                let byte_len = (count as usize)
                    .checked_mul(elem_size)
                    .ok_or(E_OUTOFMEMORY)?;
                if byte_len > MAX_EVENT_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                let elems = pv.add(16).cast::<*const u8>().read_unaligned();
                if byte_len > 0 && !readable(elems, byte_len) {
                    return Err(E_POINTER);
                }
                self.write_u32(count)?;
                if byte_len > 0 {
                    self.write_bytes(std::slice::from_raw_parts(elems, byte_len))?;
                }
                Ok(())
            }
            VT_VECTOR_VARIANT => {
                let count = pv.add(8).cast::<u32>().read_unaligned();
                *budget = budget.checked_sub(count).ok_or(E_INVALIDARG)?;
                let byte_len = (count as usize)
                    .checked_mul(PROPVARIANT_SIZE)
                    .ok_or(E_OUTOFMEMORY)?;
                let elems = pv.add(16).cast::<*const u8>().read_unaligned();
                if byte_len > 0 && !readable(elems, byte_len) {
                    return Err(E_POINTER);
                }
                self.write_u32(count)?;
                for i in 0..count as usize {
                    self.write_nested_variant(elems.add(i * PROPVARIANT_SIZE), depth, budget)?;
                }
                Ok(())
            }
            VT_VECTOR_BLOB => {
                let count = pv.add(8).cast::<u32>().read_unaligned();
                *budget = budget.checked_sub(count).ok_or(E_INVALIDARG)?;
                let arr_bytes = (count as usize).checked_mul(16).ok_or(E_OUTOFMEMORY)?;
                let elems = pv.add(16).cast::<*const u8>().read_unaligned();
                if arr_bytes > 0 && !readable(elems, arr_bytes) {
                    return Err(E_POINTER);
                }
                self.write_u32(count)?;
                for i in 0..count as usize {
                    let entry = elems.add(i * 16);
                    let cb = entry.cast::<u32>().read_unaligned() as usize;
                    let data = entry.add(8).cast::<*const u8>().read_unaligned();
                    if cb > MAX_EVENT_BYTES {
                        return Err(E_OUTOFMEMORY);
                    }
                    if cb > 0 && !readable(data, cb) {
                        return Err(E_POINTER);
                    }
                    self.write_u32(cb as u32)?;
                    if cb > 0 {
                        self.write_bytes(std::slice::from_raw_parts(data, cb))?;
                    }
                }
                Ok(())
            }
            _ => Err(E_INVALIDARG),
        }
    }
}

struct EventReader<'a> {
    rest: &'a [u8],
}

impl<'a> EventReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], HRESULT> {
        let (head, tail) = self.rest.split_at_checked(len).ok_or(E_INVALIDARG)?;
        self.rest = tail;
        Ok(head)
    }

    fn read_u16(&mut self) -> Result<u16, HRESULT> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, HRESULT> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, HRESULT> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Mirrors `CEventBinaryReader::DeserializeVariant` (`0x25c34`).
    unsafe fn read_event_variant(&mut self, pv: &mut PropVariantGuard) -> Result<(), HRESULT> {
        let vt = self.read_u16()?;
        if vt == VT_UNKNOWN {
            let has_unk = self.read_u32()?;
            if has_unk == 0 {
                pv.as_mut_ptr().cast::<u16>().write_unaligned(VT_UNKNOWN);
                pv.as_mut_ptr()
                    .add(8)
                    .cast::<*mut c_void>()
                    .write_unaligned(null_mut());
                return Ok(());
            }
            let is_byref = self.read_u32()?;
            let unk_raw: *mut c_void = if is_byref == 0 {
                // CBinaryReader::ReadMediaType (0x244c0): u32 flag + MFDeserializeAttributesFromStream
                let rem = self.rest;
                let rem_len = u32::try_from(rem.len()).map_err(|_| E_INVALIDARG)?;
                let stm = receive_com(|out| MFCreateMemoryStream(rem.as_ptr(), rem_len, TRUE, out))?;
                let mut mt: *mut c_void = null_mut();
                check_hr(MFDeserializeMediaTypeFromStream(&mut mt, stm.as_ptr()))?;
                let mut consumed = 0u64;
                check_hr(com_call_slot(
                    stm.as_ptr(),
                    5, // IStream::Seek
                    0,
                    STREAM_SEEK_CUR as u64,
                    (&mut consumed as *mut u64) as u64,
                ))?;
                let consumed = usize::try_from(consumed).map_err(|_| E_INVALIDARG)?;
                let _ = self.take(consumed)?;
                if mt.is_null() {
                    return Err(E_INVALIDARG);
                }
                mt
            } else {
                // CBufferReader::ReadUnknownByRef (0x20d38) + UnMarshalInterface (0x24f64)
                let has_obj = self.read_u32()?;
                if has_obj == 0 {
                    null_mut()
                } else {
                    let cb_marshal = self.read_u64()?;
                    let cb = usize::try_from(cb_marshal).map_err(|_| E_INVALIDARG)?;
                    if cb == 0 || cb > MAX_EVENT_BYTES {
                        return Err(E_INVALIDARG);
                    }
                    let packet = self.take(cb)?;
                    let stm = receive_com(|out| {
                        MFCreateMemoryStream(packet.as_ptr(), packet.len() as u32, TRUE, out)
                    })?;
                    let mut punk: *mut c_void = null_mut();
                    check_hr(CoUnmarshalInterface(stm.as_ptr(), &IID_IUnknown, &mut punk))?;
                    punk
                }
            };
            pv.as_mut_ptr().cast::<u16>().write_unaligned(VT_UNKNOWN);
            pv.as_mut_ptr()
                .add(8)
                .cast::<*mut c_void>()
                .write_unaligned(unk_raw);
            return Ok(());
        }
        let mut budget = MAX_VECTOR_ELEMS;
        self.read_variant_value(vt, pv.as_mut_ptr(), 0, &mut budget)
    }

    /// Mirrors `CBinaryReader::ReadVariant` (`0x24c2c`).
    unsafe fn read_nested_variant(
        &mut self,
        pv: *mut u8,
        depth: u32,
        budget: &mut u32,
    ) -> Result<(), HRESULT> {
        if depth >= MAX_VARIANT_DEPTH {
            return Err(E_INVALIDARG);
        }
        let vt = self.read_u16()?;
        self.read_variant_value(vt, pv, depth + 1, budget)
    }

    /// Mirrors `CBinaryReader::ReadVariantValue` (`0x2465c..0x24c22`).
    unsafe fn read_variant_value(
        &mut self,
        vt: u16,
        pv: *mut u8,
        depth: u32,
        budget: &mut u32,
    ) -> Result<(), HRESULT> {
        std::ptr::write_bytes(pv, 0, PROPVARIANT_SIZE);
        match vt {
            VT_EMPTY | VT_NULL => {
                pv.cast::<u16>().write_unaligned(vt);
                Ok(())
            }
            VT_I1 | VT_UI1 => {
                let b = self.take(1)?;
                pv.add(8).write_unaligned(b[0]);
                pv.cast::<u16>().write_unaligned(vt);
                Ok(())
            }
            VT_I2 | VT_BOOL | VT_UI2 => {
                let b = self.take(2)?;
                std::ptr::copy_nonoverlapping(b.as_ptr(), pv.add(8), 2);
                pv.cast::<u16>().write_unaligned(vt);
                Ok(())
            }
            VT_I4 | VT_R4 | VT_ERROR | VT_UI4 | VT_INT | VT_UINT => {
                let b = self.take(4)?;
                std::ptr::copy_nonoverlapping(b.as_ptr(), pv.add(8), 4);
                pv.cast::<u16>().write_unaligned(vt);
                Ok(())
            }
            VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 | VT_FILETIME => {
                let b = self.take(8)?;
                std::ptr::copy_nonoverlapping(b.as_ptr(), pv.add(8), 8);
                pv.cast::<u16>().write_unaligned(vt);
                Ok(())
            }
            VT_BSTR => {
                let cb = self.read_u32()? as usize;
                if cb > MAX_STRING_BYTES || cb % 2 != 0 {
                    return Err(E_INVALIDARG);
                }
                let data = self.take(cb)?;
                let cch = (cb / 2) as u32;
                let bstr = SysAllocStringLen(null(), cch);
                if bstr.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                if cb > 0 {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), bstr.cast::<u8>(), cb);
                }
                bstr.add(cch as usize).write_unaligned(0);
                pv.add(8).cast::<*mut u16>().write_unaligned(bstr);
                pv.cast::<u16>().write_unaligned(VT_BSTR);
                Ok(())
            }
            VT_LPSTR => {
                let cb = self.read_u32()? as usize;
                if cb == 0 || cb > MAX_STRING_BYTES {
                    return Err(E_INVALIDARG);
                }
                let data = self.take(cb)?;
                let dst = CoTaskMemAlloc(cb).cast::<u8>();
                if dst.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                std::ptr::copy_nonoverlapping(data.as_ptr(), dst, cb);
                dst.add(cb - 1).write_unaligned(0);
                pv.add(8).cast::<*mut u8>().write_unaligned(dst);
                pv.cast::<u16>().write_unaligned(VT_LPSTR);
                Ok(())
            }
            VT_LPWSTR => {
                let cb = self.read_u32()? as usize;
                if cb < 2 || cb % 2 != 0 || cb > MAX_STRING_BYTES {
                    return Err(E_INVALIDARG);
                }
                let data = self.take(cb)?;
                let dst = CoTaskMemAlloc(cb).cast::<u8>();
                if dst.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                std::ptr::copy_nonoverlapping(data.as_ptr(), dst, cb);
                dst.add(cb - 2).cast::<u16>().write_unaligned(0);
                pv.add(8).cast::<*mut u8>().write_unaligned(dst);
                pv.cast::<u16>().write_unaligned(VT_LPWSTR);
                Ok(())
            }
            VT_BLOB => {
                let cb = self.read_u32()? as usize;
                if cb > MAX_EVENT_BYTES {
                    return Err(E_INVALIDARG);
                }
                let data = self.take(cb)?;
                let dst = if cb == 0 {
                    null_mut()
                } else {
                    let mem = CoTaskMemAlloc(cb).cast::<u8>();
                    if mem.is_null() {
                        return Err(E_OUTOFMEMORY);
                    }
                    std::ptr::copy_nonoverlapping(data.as_ptr(), mem, cb);
                    mem
                };
                pv.add(8).cast::<u32>().write_unaligned(cb as u32);
                pv.add(16).cast::<*mut u8>().write_unaligned(dst);
                pv.cast::<u16>().write_unaligned(VT_BLOB);
                Ok(())
            }
            VT_CLSID => {
                let data = self.take(16)?;
                let dst = CoTaskMemAlloc(16).cast::<u8>();
                if dst.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                std::ptr::copy_nonoverlapping(data.as_ptr(), dst, 16);
                pv.add(8).cast::<*mut u8>().write_unaligned(dst);
                pv.cast::<u16>().write_unaligned(VT_CLSID);
                Ok(())
            }
            VT_VECTOR_I1 | VT_VECTOR_UI1 | VT_VECTOR_I2 | VT_VECTOR_UI2 | VT_VECTOR_I4
            | VT_VECTOR_R4 | VT_VECTOR_UI4 | VT_VECTOR_R8 | VT_VECTOR_I8 | VT_VECTOR_UI8 => {
                let elem_size: usize = match vt {
                    VT_VECTOR_I1 | VT_VECTOR_UI1 => 1,
                    VT_VECTOR_I2 | VT_VECTOR_UI2 => 2,
                    VT_VECTOR_I4 | VT_VECTOR_R4 | VT_VECTOR_UI4 => 4,
                    _ => 8,
                };
                let count = self.read_u32()?;
                *budget = budget.checked_sub(count).ok_or(E_INVALIDARG)?;
                let byte_len = (count as usize)
                    .checked_mul(elem_size)
                    .ok_or(E_INVALIDARG)?;
                if byte_len > MAX_EVENT_BYTES {
                    return Err(E_INVALIDARG);
                }
                let data = self.take(byte_len)?;
                let dst = if byte_len == 0 {
                    null_mut()
                } else {
                    let mem = CoTaskMemAlloc(byte_len).cast::<u8>();
                    if mem.is_null() {
                        return Err(E_OUTOFMEMORY);
                    }
                    std::ptr::copy_nonoverlapping(data.as_ptr(), mem, byte_len);
                    mem
                };
                pv.add(8).cast::<u32>().write_unaligned(count);
                pv.add(16).cast::<*mut u8>().write_unaligned(dst);
                pv.cast::<u16>().write_unaligned(vt);
                Ok(())
            }
            VT_VECTOR_VARIANT => {
                let count = self.read_u32()?;
                *budget = budget.checked_sub(count).ok_or(E_INVALIDARG)?;
                // Each nested PROPVARIANT consumes at least 2 bytes for its VARTYPE.
                if (count as usize).saturating_mul(2) > self.rest.len() {
                    return Err(E_INVALIDARG);
                }
                let byte_len = (count as usize)
                    .checked_mul(PROPVARIANT_SIZE)
                    .ok_or(E_OUTOFMEMORY)?;
                let arr = if count == 0 {
                    null_mut()
                } else {
                    let mem = CoTaskMemAlloc(byte_len).cast::<u8>();
                    if mem.is_null() {
                        return Err(E_OUTOFMEMORY);
                    }
                    std::ptr::write_bytes(mem, 0, byte_len);
                    mem
                };
                for i in 0..count as usize {
                    if let Err(hr) =
                        self.read_nested_variant(arr.add(i * PROPVARIANT_SIZE), depth, budget)
                    {
                        for j in 0..i {
                            clear_propvariant_buf(arr.add(j * PROPVARIANT_SIZE));
                        }
                        if !arr.is_null() {
                            CoTaskMemFree(arr.cast());
                        }
                        return Err(hr);
                    }
                }
                pv.add(8).cast::<u32>().write_unaligned(count);
                pv.add(16).cast::<*mut u8>().write_unaligned(arr);
                pv.cast::<u16>().write_unaligned(VT_VECTOR_VARIANT);
                Ok(())
            }
            VT_VECTOR_BLOB => {
                let count = self.read_u32()?;
                *budget = budget.checked_sub(count).ok_or(E_INVALIDARG)?;
                // Each BLOB entry consumes at least 4 bytes for its cbSize.
                if (count as usize).saturating_mul(4) > self.rest.len() {
                    return Err(E_INVALIDARG);
                }
                let arr_bytes = (count as usize).checked_mul(16).ok_or(E_OUTOFMEMORY)?;
                let arr = if count == 0 {
                    null_mut()
                } else {
                    let mem = CoTaskMemAlloc(arr_bytes).cast::<u8>();
                    if mem.is_null() {
                        return Err(E_OUTOFMEMORY);
                    }
                    std::ptr::write_bytes(mem, 0, arr_bytes);
                    mem
                };
                for i in 0..count as usize {
                    let read_res = (|| -> Result<(u32, *mut u8), HRESULT> {
                        let cb = self.read_u32()? as usize;
                        if cb > MAX_EVENT_BYTES {
                            return Err(E_INVALIDARG);
                        }
                        let data = self.take(cb)?;
                        let dst = if cb == 0 {
                            null_mut()
                        } else {
                            let mem = CoTaskMemAlloc(cb).cast::<u8>();
                            if mem.is_null() {
                                return Err(E_OUTOFMEMORY);
                            }
                            std::ptr::copy_nonoverlapping(data.as_ptr(), mem, cb);
                            mem
                        };
                        Ok((cb as u32, dst))
                    })();
                    match read_res {
                        Ok((cb, dst)) => {
                            let entry = arr.add(i * 16);
                            entry.cast::<u32>().write_unaligned(cb);
                            entry.add(8).cast::<*mut u8>().write_unaligned(dst);
                        }
                        Err(hr) => {
                            for j in 0..i {
                                let p = arr.add(j * 16 + 8).cast::<*mut c_void>().read_unaligned();
                                if !p.is_null() {
                                    CoTaskMemFree(p);
                                }
                            }
                            if !arr.is_null() {
                                CoTaskMemFree(arr.cast());
                            }
                            return Err(hr);
                        }
                    }
                }
                pv.add(8).cast::<u32>().write_unaligned(count);
                pv.add(16).cast::<*mut u8>().write_unaligned(arr);
                pv.cast::<u16>().write_unaligned(VT_VECTOR_BLOB);
                Ok(())
            }
            _ => Err(E_INVALIDARG),
        }
    }
}

// ============================================================================
// Exported Win64 Functions
// ============================================================================

/// Win7 SP1 x64 `mfplat.dll` ord `#130` (RVA `0x12f34`):
/// `HRESULT MFSerializeEvent(IMFMediaEvent *pEvent, DWORD *pcbSize, BYTE **ppbData)`.
///
/// Serializes an `IMFMediaEvent` (event type, extended type GUID, status,
/// attribute blob, inline value-serialization marker, and `PROPVARIANT` value)
/// into a `CoTaskMemFree`-owned byte array using the exact `CEventBinaryWriter`
/// wire layout.
pub unsafe extern "win64" fn MFSerializeEvent(
    p_event: *mut c_void,
    pcb_size: *mut u32,
    ppb_data: *mut *mut u8,
) -> HRESULT {
    if !writable(pcb_size) || !writable(ppb_data) {
        return E_POINTER;
    }
    if (pcb_size as usize) < (ppb_data as usize).saturating_add(8)
        && (ppb_data as usize) < (pcb_size as usize).saturating_add(4)
    {
        return E_INVALIDARG;
    }
    pcb_size.write_unaligned(0);
    ppb_data.write_unaligned(null_mut());
    if p_event.is_null() || !readable(p_event.cast(), 8) {
        return E_POINTER;
    }
    let Some(_event) = super::attributes::pin_attribute(p_event, super::events::media_event_vtable()) else {
        return E_INVALIDARG;
    };

    let mut pv = PropVariantGuard::empty();
    let hr = call_com_1(p_event, 36, pv.as_mut_ptr() as u64); // IMFMediaEvent::GetValue
    if hr < 0 {
        return hr;
    }
    let mut met = 0u32;
    let hr = call_com_1(p_event, 33, (&mut met as *mut u32) as u64); // IMFMediaEvent::GetType
    if hr < 0 {
        return hr;
    }
    let mut ext_guid = Guid::ZERO;
    let hr = call_com_1(p_event, 34, (&mut ext_guid as *mut Guid) as u64); // GetExtendedType
    if hr < 0 {
        return hr;
    }
    let mut hr_status: HRESULT = 0;
    let hr = call_com_1(p_event, 35, (&mut hr_status as *mut HRESULT) as u64); // GetStatus
    if hr < 0 {
        return hr;
    }

    let mut writer = EventWriter::default();
    let encode_res = (|| -> Result<(), HRESULT> {
        // 24-byte header: met (u32 LE) + guidExtendedType (16B) + hrStatus (i32 LE).
        writer.write_u32(met)?;
        let mut guid_bytes = [0u8; 16];
        std::ptr::copy_nonoverlapping(
            (&ext_guid as *const Guid).cast::<u8>(),
            guid_bytes.as_mut_ptr(),
            16,
        );
        writer.write_bytes(&guid_bytes)?;
        writer.write_u32(hr_status as u32)?;

        // Event attributes: u32 blob_size + MFGetAttributesAsBlob bytes.
        let blob = AttributeBlob::snapshot(p_event)?;
        let blob_len = blob.size as usize;
        if blob_len > MAX_EVENT_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        let mut blob_bytes = Vec::new();
        blob_bytes
            .try_reserve_exact(blob_len)
            .map_err(|_| E_OUTOFMEMORY)?;
        blob_bytes.resize(blob_len, 0);
        check_hr(blob.write(blob_bytes.as_mut_ptr(), blob.size))?;
        writer.write_u32(blob.size)?;
        writer.write_bytes(&blob_bytes)?;

        // Inline value serialization marker (VALUE_SERIALIZATION_TYPE = 0).
        writer.write_u32(0)?;

        // Event PROPVARIANT value.
        writer.write_event_variant(pv.as_ptr())
    })();

    if let Err(hr) = encode_res {
        return hr;
    }

    drop(pv);
    drop(_event);
    if !writable(pcb_size) || !writable(ppb_data) {
        return E_POINTER;
    }
    let total = writer.buf.len();
    let total_u32 = match u32::try_from(total) {
        Ok(v) => v,
        Err(_) => return E_OUTOFMEMORY,
    };
    let out = CoTaskMemAlloc(total).cast::<u8>();
    if out.is_null() {
        return E_OUTOFMEMORY;
    }
    if total > 0 {
        std::ptr::copy_nonoverlapping(writer.buf.as_ptr(), out, total);
    }
    pcb_size.write_unaligned(total_u32);
    ppb_data.write_unaligned(out);
    S_OK
}

/// Win7 SP1 x64 `mfplat.dll` ord `#77` (RVA `0x12fd8`):
/// `HRESULT MFDeserializeEvent(const BYTE *pbData, DWORD cbData, IMFMediaEvent **ppEvent)`.
///
/// Deserializes a byte array produced by [`MFSerializeEvent`] back into a new
/// `IMFMediaEvent` instance using the exact `CEventBinaryReader` wire layout.
pub unsafe extern "win64" fn MFDeserializeEvent(
    pb_data: *const u8,
    cb_data: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if !writable(pp_event) {
        return E_POINTER;
    }
    pp_event.write_unaligned(null_mut());
    if pb_data.is_null() {
        return E_POINTER;
    }
    let len = cb_data as usize;
    if len == 0 || len > MAX_EVENT_BYTES {
        return E_INVALIDARG;
    }
    if !readable(pb_data, len) {
        return E_POINTER;
    }

    // Snapshot guest bytes up front so reentrant COM calls cannot observe
    // concurrent guest buffer modifications.
    let mut owned = Vec::new();
    if owned.try_reserve_exact(len).is_err() {
        return E_OUTOFMEMORY;
    }
    owned.resize(len, 0);
    std::ptr::copy_nonoverlapping(pb_data, owned.as_mut_ptr(), len);

    let mut reader = EventReader::new(&owned);
    let mut pv = PropVariantGuard::empty();

    let decode_res = (|| -> Result<ComPtr, HRESULT> {
        // 24-byte header: met (u32 LE) + guidExtendedType (16B) + hrStatus (i32 LE).
        let met = reader.read_u32()?;
        let guid_slice = reader.take(16)?;
        let ext_guid = guid_slice.as_ptr().cast::<Guid>().read_unaligned();
        let hr_status = reader.read_u32()? as HRESULT;

        // Event attributes: u32 blob_size + blob bytes.
        let attr_len = reader.read_u32()? as usize;
        let attr_bytes = reader.take(attr_len)?;

        // Value serialization mode: MFDeserializeEvent passes no external reader,
        // so any non-zero value returns E_INVALIDARG (Win7 RVA 0x26121).
        let value_mode = reader.read_u32()?;
        if value_mode != 0 {
            return Err(E_INVALIDARG);
        }

        // Event PROPVARIANT value.
        reader.read_event_variant(&mut pv)?;

        // Create event and populate attributes.
        let event = receive_com(|out| {
            MFCreateMediaEvent(met, &ext_guid, hr_status, pv.as_ptr(), out)
        })?;
        check_hr(MFInitAttributesFromBlob(
            event.as_ptr(),
            attr_bytes.as_ptr(),
            attr_bytes.len() as u32,
        ))?;
        Ok(event)
    })();

    drop(pv);
    if !writable(pp_event) {
        return E_POINTER;
    }
    match decode_res {
        Ok(event) => {
            pp_event.write_unaligned(event.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

/// Win7 SP1 x64 `mfplat.dll` ord `#2` (RVA `0x284d4`, `?MFCreateGuid@@YAJPEAU_GUID@@@Z`):
/// `HRESULT MFCreateGuid(GUID *pguid)`.
///
/// Forwards directly to `ole32.dll!CoCreateGuid`.
pub unsafe extern "win64" fn MFCreateGuid(pguid: *mut Guid) -> HRESULT {
    if pguid.is_null() {
        return E_INVALIDARG;
    }
    if !writable(pguid) {
        return E_POINTER;
    }
    CoCreateGuid(pguid.cast::<u8>())
}

/// Win7 SP1 x64 `mfplat.dll` ord `#6` (RVA `0x28514..0x28534`,
/// `?MFIsFeatureEnabled@@YAHW4MF_DEPENDENT_FEATURE@@@Z`):
/// `BOOL MFIsFeatureEnabled(DWORD feature)`.
///
/// Returns `TRUE` for all non-zero feature values; for `feature == 0`, returns
/// `TRUE` iff the active platform version recorded by `MFStartup` has major
/// SDK version `>= 2` (`(version & 0xFFFF0000) >= 0x00020000`).
pub unsafe extern "win64" fn MFIsFeatureEnabled(feature: u32) -> BOOL {
    if feature != 0 {
        return TRUE;
    }
    let version = MFGetPlatformVersion();
    if (version & 0xFFFF_0000) >= 0x0002_0000 {
        TRUE
    } else {
        FALSE
    }
}

/// Win7 SP1 x64 `mfplat.dll` ord `#136` (RVA `0x1a9d0..0x1a9e1`;
/// `CMFMediaTypeHandlerBase::ProtectMediaType` `0x26778..0x2682b`):
/// `HRESULT MFStreamDescriptorProtectMediaType(IMFStreamDescriptor *pSD, const GUID *pguidSubtype)`.
///
/// Wraps each media type stored in `pSD`'s native media type handler via
/// `MFWrapMediaType(mt, &MFMediaType_Protected, pguidSubtype, &wrapped)` and
/// atomically replaces the handler's media-type slots without mutating any
/// caller-owned `IMFMediaType` instances.
pub unsafe extern "win64" fn MFStreamDescriptorProtectMediaType(
    p_sd: *mut c_void,
    pguid_subtype: *const Guid,
) -> HRESULT {
    if p_sd.is_null() || !readable(p_sd.cast(), 8) {
        return E_POINTER;
    }
    if pguid_subtype.is_null() || !readable(pguid_subtype.cast(), 16) {
        return E_POINTER;
    }
    let subtype = pguid_subtype.read_unaligned();
    super::descriptors::protect_stream_descriptor_media_types(
        p_sd,
        &MF_MEDIA_TYPE_PROTECTED,
        &subtype,
    )
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::misc::mfplat::{
        MFCreateAttributes, MFCreateMediaType, MFCreateStreamDescriptor, MFShutdown, MFStartup,
        MFUnwrapMediaType, MFSTARTUP_FULL, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_VERSION,
    };
    use crate::misc::oleaut32::SysAllocString;

    const MF_MEDIA_TYPE_VIDEO: Guid = guid("73646976-0000-0010-8000-00aa00389b71");
    const MF_VIDEO_FORMAT_NV12: Guid = guid("3231564e-0000-0010-8000-00aa00389b71");
    const MF_AUDIO_FORMAT_PCM: Guid = guid("00000001-0000-0010-8000-00aa00389b71");
    const TEST_EXT_GUID: Guid = guid("12345678-9abc-4def-8123-456789abcdef");
    const TEST_ATTR_U32: Guid = guid("a1a2a3a4-b1b2-4c1c-8d1d-e1e2e3e4e5e6");
    const TEST_ATTR_STR: Guid = guid("b1b2b3b4-c1c2-4d1d-8e1e-f1f2f3f4f5f6");
    const TEST_PROT_SUBTYPE: Guid = guid("99887766-5544-4321-abcd-0123456789ab");

    unsafe fn make_event_with_attrs(
        met: u32,
        ext: &Guid,
        hr_status: HRESULT,
        pv: *const u8,
    ) -> ComPtr {
        let mut raw: *mut c_void = null_mut();
        assert_eq!(MFCreateMediaEvent(met, ext, hr_status, pv, &mut raw), S_OK);
        let ev = ComPtr::from_raw(raw).unwrap();
        // IMFAttributes::SetUINT32 is slot 21
        assert_eq!(
            com_call_slot(
                ev.as_ptr(),
                21,
                (&TEST_ATTR_U32 as *const Guid) as u64,
                0xCAFE_BABEu64,
                0,
            ),
            S_OK
        );
        // IMFAttributes::SetString is slot 25
        let w: Vec<u16> = "event107".encode_utf16().chain(Some(0)).collect();
        assert_eq!(
            com_call_slot(
                ev.as_ptr(),
                25,
                (&TEST_ATTR_STR as *const Guid) as u64,
                w.as_ptr() as u64,
                0,
            ),
            S_OK
        );
        ev
    }

    unsafe fn roundtrip_event(ev: &ComPtr) -> (Vec<u8>, ComPtr) {
        let mut cb = 0u32;
        let mut data: *mut u8 = null_mut();
        assert_eq!(MFSerializeEvent(ev.as_ptr(), &mut cb, &mut data), S_OK);
        assert!(cb >= 30 && !data.is_null());
        let bytes = std::slice::from_raw_parts(data, cb as usize).to_vec();
        CoTaskMemFree(data.cast());

        let mut out: *mut c_void = null_mut();
        assert_eq!(MFDeserializeEvent(bytes.as_ptr(), cb, &mut out), S_OK);
        assert!(!out.is_null());
        (bytes, ComPtr::from_raw(out).unwrap())
    }

    #[test]
    fn mf_create_guid_produces_distinct_rfc4122_v4_guids_and_validates_args() {
        unsafe {
            assert_eq!(MFCreateGuid(null_mut()), E_INVALIDARG);
            assert_eq!(MFCreateGuid(0x10 as *mut Guid), E_POINTER);

            // Unaligned destination buffer
            let mut raw = [0u8; 34];
            let g1_ptr = raw.as_mut_ptr().add(1).cast::<Guid>();
            let g2_ptr = raw.as_mut_ptr().add(17).cast::<Guid>();
            assert_eq!(MFCreateGuid(g1_ptr), S_OK);
            assert_eq!(MFCreateGuid(g2_ptr), S_OK);

            let g1 = g1_ptr.read_unaligned();
            let g2 = g2_ptr.read_unaligned();
            assert_ne!(g1, Guid::ZERO);
            assert_ne!(g2, Guid::ZERO);
            assert_ne!(g1, g2);
            // Version 4 (0x4xxx) and RFC 4122 variant (0x80..0xbf)
            assert_eq!(g1.d3 & 0xF000, 0x4000);
            assert_eq!(g1.d4[0] & 0xC0, 0x80);
        }
    }

    #[test]
    fn mf_is_feature_enabled_tracks_platform_version_threshold() {
        unsafe {
            let prev = MFGetPlatformVersion();

            // Non-zero feature always returns TRUE regardless of platform version.
            super::super::var54::record_platform_version(0);
            assert_eq!(MFIsFeatureEnabled(0), FALSE);
            assert_eq!(MFIsFeatureEnabled(1), TRUE);
            assert_eq!(MFIsFeatureEnabled(0xFFFF_FFFF), TRUE);

            // Vista SDK version (0x0001_0070): feature 0 is FALSE.
            assert_eq!(MFStartup(0x0001_0070, MFSTARTUP_FULL), S_OK);
            assert_eq!(MFIsFeatureEnabled(0), FALSE);
            assert_eq!(MFIsFeatureEnabled(1), TRUE);
            assert_eq!(MFShutdown(), S_OK);

            // Win7+ SDK version (0x0002_0070): feature 0 is TRUE.
            assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);
            assert_eq!(MFIsFeatureEnabled(0), TRUE);
            assert_eq!(MFIsFeatureEnabled(2), TRUE);
            assert_eq!(MFShutdown(), S_OK);

            super::super::var54::record_platform_version(prev);
        }
    }

    #[test]
    fn serialize_and_deserialize_event_scalars_strings_blobs_vectors_and_objects() {
        unsafe {
            // 1. VT_UI4 + exact Win7 wire header check + attributes round-trip.
            let mut pv_u32 = PropVariantGuard::empty();
            pv_u32.as_mut_ptr().cast::<u16>().write_unaligned(VT_UI4);
            pv_u32
                .as_mut_ptr()
                .add(8)
                .cast::<u32>()
                .write_unaligned(0x1357_2468);
            let ev = make_event_with_attrs(42, &TEST_EXT_GUID, S_OK, pv_u32.as_ptr());
            let (wire, out) = roundtrip_event(&ev);

            // Verify exact 24-byte Win7 header layout at offset 0.
            assert_eq!(u32::from_le_bytes(wire[0..4].try_into().unwrap()), 42);
            let wire_guid = wire[4..20].as_ptr().cast::<Guid>().read_unaligned();
            assert_eq!(wire_guid, TEST_EXT_GUID);
            assert_eq!(i32::from_le_bytes(wire[20..24].try_into().unwrap()), S_OK);

            let mut met = 0u32;
            let mut ext = Guid::ZERO;
            let mut status: HRESULT = -1;
            let mut got_pv = PropVariantGuard::empty();
            assert_eq!(call_com_1(out.as_ptr(), 33, (&mut met as *mut u32) as u64), S_OK);
            assert_eq!(call_com_1(out.as_ptr(), 34, (&mut ext as *mut Guid) as u64), S_OK);
            assert_eq!(
                call_com_1(out.as_ptr(), 35, (&mut status as *mut HRESULT) as u64),
                S_OK
            );
            assert_eq!(call_com_1(out.as_ptr(), 36, got_pv.as_mut_ptr() as u64), S_OK);
            assert_eq!(met, 42);
            assert_eq!(ext, TEST_EXT_GUID);
            assert_eq!(status, S_OK);
            assert_eq!(got_pv.as_ptr().cast::<u16>().read_unaligned(), VT_UI4);
            assert_eq!(
                got_pv.as_ptr().add(8).cast::<u32>().read_unaligned(),
                0x1357_2468
            );
            let mut attr_u32 = 0u32;
            assert_eq!(
                com_call_slot(
                    out.as_ptr(),
                    7, // GetUINT32
                    (&TEST_ATTR_U32 as *const Guid) as u64,
                    (&mut attr_u32 as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(attr_u32, 0xCAFE_BABE);

            // 2. VT_LPWSTR + VT_BSTR + VT_CLSID + VT_BLOB.
            let wide_src: Vec<u16> = "hello-w7".encode_utf16().chain(Some(0)).collect();
            let mut pv_wstr = PropVariantGuard::empty();
            let wbuf = CoTaskMemAlloc(wide_src.len() * 2).cast::<u16>();
            std::ptr::copy_nonoverlapping(wide_src.as_ptr(), wbuf, wide_src.len());
            pv_wstr.as_mut_ptr().cast::<u16>().write_unaligned(VT_LPWSTR);
            pv_wstr.as_mut_ptr().add(8).cast::<*mut u16>().write_unaligned(wbuf);
            let ev_wstr = make_event_with_attrs(7, &Guid::ZERO, 0x0000_0001, pv_wstr.as_ptr());
            let (_w, out_wstr) = roundtrip_event(&ev_wstr);
            let mut got_w = PropVariantGuard::empty();
            assert_eq!(call_com_1(out_wstr.as_ptr(), 36, got_w.as_mut_ptr() as u64), S_OK);
            assert_eq!(got_w.as_ptr().cast::<u16>().read_unaligned(), VT_LPWSTR);
            let got_wptr = got_w.as_ptr().add(8).cast::<*const u16>().read_unaligned();
            let got_slice = std::slice::from_raw_parts(got_wptr, wide_src.len());
            assert_eq!(got_slice, wide_src.as_slice());

            let bstr_in = SysAllocString(wide_src.as_ptr());
            let mut pv_bstr = PropVariantGuard::empty();
            pv_bstr.as_mut_ptr().cast::<u16>().write_unaligned(VT_BSTR);
            pv_bstr.as_mut_ptr().add(8).cast::<*mut u16>().write_unaligned(bstr_in);
            let ev_bstr = make_event_with_attrs(8, &Guid::ZERO, S_OK, pv_bstr.as_ptr());
            let (_wb, out_bstr) = roundtrip_event(&ev_bstr);
            let mut got_b = PropVariantGuard::empty();
            assert_eq!(call_com_1(out_bstr.as_ptr(), 36, got_b.as_mut_ptr() as u64), S_OK);
            assert_eq!(got_b.as_ptr().cast::<u16>().read_unaligned(), VT_BSTR);
            let got_bptr = got_b.as_ptr().add(8).cast::<*mut u16>().read_unaligned();
            assert_eq!(SysStringByteLen(got_bptr), ((wide_src.len() - 1) * 2) as u32);

            // 3. VT_VECTOR | VT_UI4.
            let elems = CoTaskMemAlloc(12).cast::<u32>();
            elems.add(0).write_unaligned(10);
            elems.add(1).write_unaligned(20);
            elems.add(2).write_unaligned(30);
            let mut pv_vec = PropVariantGuard::empty();
            pv_vec.as_mut_ptr().cast::<u16>().write_unaligned(VT_VECTOR_UI4);
            pv_vec.as_mut_ptr().add(8).cast::<u32>().write_unaligned(3);
            pv_vec.as_mut_ptr().add(16).cast::<*mut u32>().write_unaligned(elems);
            let ev_vec = make_event_with_attrs(9, &Guid::ZERO, S_OK, pv_vec.as_ptr());
            let (_wv, out_vec) = roundtrip_event(&ev_vec);
            let mut got_v = PropVariantGuard::empty();
            assert_eq!(call_com_1(out_vec.as_ptr(), 36, got_v.as_mut_ptr() as u64), S_OK);
            assert_eq!(got_v.as_ptr().cast::<u16>().read_unaligned(), VT_VECTOR_UI4);
            assert_eq!(got_v.as_ptr().add(8).cast::<u32>().read_unaligned(), 3);
            let got_elems = got_v.as_ptr().add(16).cast::<*const u32>().read_unaligned();
            assert_eq!(got_elems.add(0).read_unaligned(), 10);
            assert_eq!(got_elems.add(1).read_unaligned(), 20);
            assert_eq!(got_elems.add(2).read_unaligned(), 30);

            // 4. VT_UNKNOWN holding an IMFMediaType (inline media-type path).
            let mut mt_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateMediaType(&mut mt_raw), S_OK);
            let mt = ComPtr::from_raw(mt_raw).unwrap();
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    24, // SetGUID
                    (&MF_MT_MAJOR_TYPE as *const Guid) as u64,
                    (&MF_MEDIA_TYPE_VIDEO as *const Guid) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    24,
                    (&MF_MT_SUBTYPE as *const Guid) as u64,
                    (&MF_VIDEO_FORMAT_NV12 as *const Guid) as u64,
                    0,
                ),
                S_OK
            );
            let mut pv_mt = [0u8; PROPVARIANT_SIZE];
            pv_mt.as_mut_ptr().cast::<u16>().write_unaligned(VT_UNKNOWN);
            pv_mt
                .as_mut_ptr()
                .add(8)
                .cast::<*mut c_void>()
                .write_unaligned(mt.as_ptr());
            let ev_mt = make_event_with_attrs(10, &Guid::ZERO, S_OK, pv_mt.as_ptr());
            let (_wmt, out_mt_ev) = roundtrip_event(&ev_mt);
            let mut got_mt_pv = PropVariantGuard::empty();
            assert_eq!(
                call_com_1(out_mt_ev.as_ptr(), 36, got_mt_pv.as_mut_ptr() as u64),
                S_OK
            );
            assert_eq!(got_mt_pv.as_ptr().cast::<u16>().read_unaligned(), VT_UNKNOWN);
            let got_mt = got_mt_pv.as_ptr().add(8).cast::<*mut c_void>().read_unaligned();
            assert!(!got_mt.is_null());
            let mut got_sub = Guid::ZERO;
            assert_eq!(
                com_call_slot(
                    got_mt,
                    10, // GetGUID
                    (&MF_MT_SUBTYPE as *const Guid) as u64,
                    (&mut got_sub as *mut Guid) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(got_sub, MF_VIDEO_FORMAT_NV12);

            // 5. VT_UNKNOWN holding a non-IMFMediaType COM object (marshal by-ref path).
            assert!(crate::misc::ole32::CoInitializeEx(null_mut(), 0) >= 0);
            let mut attrs_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateAttributes(&mut attrs_raw, 1), S_OK);
            let attrs = ComPtr::from_raw(attrs_raw).unwrap();
            assert_eq!(
                com_call_slot(
                    attrs.as_ptr(),
                    21,
                    (&TEST_ATTR_U32 as *const Guid) as u64,
                    0x55AA_1122,
                    0,
                ),
                S_OK
            );
            let mut pv_unk = [0u8; PROPVARIANT_SIZE];
            pv_unk.as_mut_ptr().cast::<u16>().write_unaligned(VT_UNKNOWN);
            pv_unk
                .as_mut_ptr()
                .add(8)
                .cast::<*mut c_void>()
                .write_unaligned(attrs.as_ptr());
            let ev_unk = make_event_with_attrs(11, &Guid::ZERO, S_OK, pv_unk.as_ptr());
            let (_wunk, out_unk_ev) = roundtrip_event(&ev_unk);
            let mut got_unk_pv = PropVariantGuard::empty();
            assert_eq!(
                call_com_1(out_unk_ev.as_ptr(), 36, got_unk_pv.as_mut_ptr() as u64),
                S_OK
            );
            let got_unk = got_unk_pv.as_ptr().add(8).cast::<*mut c_void>().read_unaligned();
            assert!(!got_unk.is_null());
            let mut v = 0u32;
            assert_eq!(
                com_call_slot(
                    got_unk,
                    7,
                    (&TEST_ATTR_U32 as *const Guid) as u64,
                    (&mut v as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(v, 0x55AA_1122);
            drop(got_unk_pv);
            drop(out_unk_ev);
            drop(ev_unk);
            drop(attrs);
            crate::misc::ole32::CoUninitialize();

            // 6. Negative checks: null/bad pointers, truncated wire, non-zero value mode.
            let mut cb = 99u32;
            let mut ptr: *mut u8 = 1usize as *mut u8;
            assert_eq!(MFSerializeEvent(null_mut(), &mut cb, &mut ptr), E_POINTER);
            assert_eq!(cb, 0);
            assert!(ptr.is_null());
            assert_eq!(MFSerializeEvent(ev.as_ptr(), null_mut(), &mut ptr), E_POINTER);
            assert_eq!(MFSerializeEvent(ev.as_ptr(), &mut cb, null_mut()), E_POINTER);

            let mut ev_out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(MFDeserializeEvent(null(), 16, &mut ev_out), E_POINTER);
            assert!(ev_out.is_null());
            assert_eq!(MFDeserializeEvent(wire.as_ptr(), 0, &mut ev_out), E_INVALIDARG);
            assert_eq!(MFDeserializeEvent(wire.as_ptr(), 10, &mut ev_out), E_INVALIDARG);
            assert_eq!(MFDeserializeEvent(wire.as_ptr(), wire.len() as u32, null_mut()), E_POINTER);

            // Corrupt value_serialization_type to non-zero -> E_INVALIDARG.
            let mut bad_mode = wire.clone();
            let attr_blob_len = u32::from_le_bytes(bad_mode[24..28].try_into().unwrap()) as usize;
            let mode_off = 28 + attr_blob_len;
            bad_mode[mode_off..mode_off + 4].copy_from_slice(&1u32.to_le_bytes());
            assert_eq!(
                MFDeserializeEvent(bad_mode.as_ptr(), bad_mode.len() as u32, &mut ev_out),
                E_INVALIDARG
            );
            assert!(ev_out.is_null());

            // Truncated right before value payload -> E_INVALIDARG.
            assert_eq!(
                MFDeserializeEvent(wire.as_ptr(), (wire.len() - 1) as u32, &mut ev_out),
                E_INVALIDARG
            );
            assert!(ev_out.is_null());
        }
    }

    #[test]
    fn stream_descriptor_protect_media_type_wraps_handler_without_mutating_originals() {
        unsafe {
            assert_eq!(MFStreamDescriptorProtectMediaType(null_mut(), &TEST_PROT_SUBTYPE), E_POINTER);

            let mut mt0_raw: *mut c_void = null_mut();
            let mut mt1_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateMediaType(&mut mt0_raw), S_OK);
            assert_eq!(MFCreateMediaType(&mut mt1_raw), S_OK);
            let mt0 = ComPtr::from_raw(mt0_raw).unwrap();
            let mt1 = ComPtr::from_raw(mt1_raw).unwrap();

            assert_eq!(
                com_call_slot(
                    mt0.as_ptr(),
                    24,
                    (&MF_MT_MAJOR_TYPE as *const Guid) as u64,
                    (&MF_MEDIA_TYPE_VIDEO as *const Guid) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt0.as_ptr(),
                    24,
                    (&MF_MT_SUBTYPE as *const Guid) as u64,
                    (&MF_VIDEO_FORMAT_NV12 as *const Guid) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt1.as_ptr(),
                    24,
                    (&MF_MT_SUBTYPE as *const Guid) as u64,
                    (&MF_AUDIO_FORMAT_PCM as *const Guid) as u64,
                    0,
                ),
                S_OK
            );

            // Passing a non-stream-descriptor COM object returns E_INVALIDARG.
            assert_eq!(
                MFStreamDescriptorProtectMediaType(mt0.as_ptr(), &TEST_PROT_SUBTYPE),
                E_INVALIDARG
            );

            let mts = [mt0.as_ptr(), mt1.as_ptr()];
            let mut sd_raw: *mut c_void = null_mut();
            assert_eq!(MFCreateStreamDescriptor(1, 2, mts.as_ptr(), &mut sd_raw), S_OK);
            let sd = ComPtr::from_raw(sd_raw).unwrap();

            // Null subtype pointer fails cleanly.
            assert_eq!(MFStreamDescriptorProtectMediaType(sd.as_ptr(), null()), E_POINTER);

            // Protect stream descriptor with unaligned subtype GUID.
            let mut raw_sub = [0u8; 18];
            std::ptr::copy_nonoverlapping(
                (&TEST_PROT_SUBTYPE as *const Guid).cast::<u8>(),
                raw_sub.as_mut_ptr().add(1),
                16,
            );
            assert_eq!(
                MFStreamDescriptorProtectMediaType(sd.as_ptr(), raw_sub.as_ptr().add(1).cast()),
                S_OK
            );

            // Caller-owned original media types are NOT mutated.
            let mut orig_major = Guid::ZERO;
            assert_eq!(
                com_call_slot(
                    mt0.as_ptr(),
                    10,
                    (&MF_MT_MAJOR_TYPE as *const Guid) as u64,
                    (&mut orig_major as *mut Guid) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(orig_major, MF_MEDIA_TYPE_VIDEO);

            // Handler now exposes MFMediaType_Protected + TEST_PROT_SUBTYPE and unwraps cleanly.
            let handler = receive_com(|out| com_call_slot(sd.as_ptr(), 34, out as u64, 0, 0)).unwrap();
            let mut major = Guid::ZERO;
            assert_eq!(
                com_call_slot(handler.as_ptr(), 8, (&mut major as *mut Guid) as u64, 0, 0),
                S_OK
            );
            assert_eq!(major, MF_MEDIA_TYPE_PROTECTED);

            for (idx, expected_sub) in [MF_VIDEO_FORMAT_NV12, MF_AUDIO_FORMAT_PCM]
                .into_iter()
                .enumerate()
            {
                let wrapped = receive_com(|out| {
                    com_call_slot(handler.as_ptr(), 5, idx as u64, out as u64, 0)
                })
                .unwrap();
                let mut w_major = Guid::ZERO;
                let mut w_sub = Guid::ZERO;
                assert_eq!(
                    com_call_slot(
                        wrapped.as_ptr(),
                        10,
                        (&MF_MT_MAJOR_TYPE as *const Guid) as u64,
                        (&mut w_major as *mut Guid) as u64,
                        0,
                    ),
                    S_OK
                );
                assert_eq!(
                    com_call_slot(
                        wrapped.as_ptr(),
                        10,
                        (&MF_MT_SUBTYPE as *const Guid) as u64,
                        (&mut w_sub as *mut Guid) as u64,
                        0,
                    ),
                    S_OK
                );
                assert_eq!(w_major, MF_MEDIA_TYPE_PROTECTED);
                assert_eq!(w_sub, TEST_PROT_SUBTYPE);

                let mut unwrapped: *mut c_void = null_mut();
                assert_eq!(MFUnwrapMediaType(wrapped.as_ptr(), &mut unwrapped), S_OK);
                assert!(!unwrapped.is_null());
                let mut u_sub = Guid::ZERO;
                assert_eq!(
                    com_call_slot(
                        unwrapped,
                        10,
                        (&MF_MT_SUBTYPE as *const Guid) as u64,
                        (&mut u_sub as *mut Guid) as u64,
                        0,
                    ),
                    S_OK
                );
                assert_eq!(u_sub, expected_sub);
                com_call_release(unwrapped);
            }
        }
    }
}
