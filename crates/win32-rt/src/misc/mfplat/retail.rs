//! Retail x64 `mfplat.dll` guest-local helpers verified via read-only
//! `llvm-objdump` against Microsoft symbol-server x64 `mfplat.dll`
//! (`ImageBase 0x180000000`).
//!
//! Exports implemented here (all verified from retail x64 disassembly):
//! - `MFPlatformBigEndian` (`0xad240`) / `MFPlatformLittleEndian` (`0x8b650`)
//! - `FormatTagFromWfx` (`0xa6910`)
//! - `ValidateWaveFormat` (`0xa66b0`, helpers `0xa6700` & `0xe63cc`)
//! - `GetAMSubtypeFromD3DFormat` (`0x50430`, table `0x1ed280`)
//! - `GetD3DFormatFromMFSubtype` (`0x50390`, helper `0x561e0`)
//! - `MFAppendCollection` (`0xef1f0` -> `0x1991cc`)
//! - `MFCreateMemoryStream` (`0xa6990`, `CMemoryStream` vtable `0x1b0848`)
//! - `MFSerializeMediaTypeToStream` (`0xef730`, body `0x62e04`)
//! - `MFDeserializeMediaTypeFromStream` (`0x886a0`, body `0x8890c`)
//! - `PropVariantToStream` (`0xe9270`) / `PropVariantFromStream` (`0xe8ec0`)
//! Note: `MFCreateGuid` is absent from the verified Win10/11 x64 retail
//! `mfplat.dll` export table and public SDK headers, so it is intentionally
//! omitted rather than guessed.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_call_slot, guid, read_guid, register_vtable_once, ComPtr, Guid, IID_ISequentialStream,
    IID_IStream, IID_IUnknown,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::mf::{check_hr, receive_com};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::oleaut32::{SysAllocStringLen, SysStringByteLen};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK,
};

use super::{MFCreateMediaType, MFDeserializeAttributesFromStream, MFSerializeAttributesToStream};

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const WAVEFORMATEX_MIN_BYTES: usize = 18;
const WAVEFORMATEXTENSIBLE_MIN_BYTES: usize = 40;
const WAVEFORMATEXTENSIBLE_EXTRA_SIZE: u16 = 22;

const PROPVARIANT_SIZE: usize = 24;
const STATSTG_SIZE: usize = 0x50;
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;

const STG_E_WRITEFAULT: HRESULT = 0x8003_001Du32 as HRESULT;
const STG_E_READFAULT: HRESULT = 0x8003_001Eu32 as HRESULT;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as HRESULT;
const HRESULT_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as HRESULT;
const HRESULT_UNSUPPORTED_TYPE: HRESULT = 0x8007_065Eu32 as HRESULT;
const MF_E_INVALIDFORMAT: HRESULT = 0xC00D_36BBu32 as HRESULT;

const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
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
const VT_BLOB: u16 = 65;
const VT_CLSID: u16 = 72;
const VT_VECTOR_UI1: u16 = 0x1011;

/// Bytes `[2..16]` of `KSDATAFORMAT_SUBTYPE_WAVEFORMATEX`
/// (`{00000000-0000-0010-8000-00AA00389B71}`), verified at `0x1801cabfa`.
const WFX_SUBTYPE_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// `MFVideoFormat_Base` (`{00000000-0000-0010-8000-00AA00389B71}`), verified at `0x1801c63a0`.
const MF_VIDEO_FORMAT_BASE_TAIL: [u8; 12] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// Non-Base `D3DFORMAT -> MEDIASUBTYPE_*` entries verified in order from retail
/// `mfplat.dll` table `0x1801ed280` (entries 0..14; entries 15..58 all use
/// `MFVideoFormat_Base` with `d1 = d3d_format`).
///
/// Order matters for reverse lookup (`GetD3DFormatFromMFSubtype`): `0x1a`
/// (`D3DFMT_A4R4G4B4`) precedes `0x1e` (`D3DFMT_X4R4G4B4`), both mapping to
/// `MEDIASUBTYPE_ARGB4444`.
const D3D_AM_SUBTYPE_MAP: &[(u32, Guid)] = &[
    (0x0000_0076, guid("e436eb78-524f-11ce-9f53-0020af0ba770")), // MEDIASUBTYPE_RGB1
    (0x7878_5034, guid("e436eb79-524f-11ce-9f53-0020af0ba770")), // MEDIASUBTYPE_RGB4 ('4Pxx')
    (0x0000_0029, guid("e436eb7a-524f-11ce-9f53-0020af0ba770")), // D3DFMT_P8 -> MEDIASUBTYPE_RGB8
    (0x0000_0018, guid("e436eb7c-524f-11ce-9f53-0020af0ba770")), // D3DFMT_X1R5G5B5 -> MEDIASUBTYPE_RGB555
    (0x0000_0019, guid("297c55af-e209-4cb3-b757-c76d6b9c88a8")), // D3DFMT_A1R5G5B5 -> MEDIASUBTYPE_ARGB1555
    (0x0000_0016, guid("e436eb7e-524f-11ce-9f53-0020af0ba770")), // D3DFMT_X8R8G8B8 -> MEDIASUBTYPE_RGB32
    (0x0000_0015, guid("773c9ac0-3274-11d0-b724-00aa006c1a01")), // D3DFMT_A8R8G8B8 -> MEDIASUBTYPE_ARGB32
    (0x0000_0017, guid("e436eb7b-524f-11ce-9f53-0020af0ba770")), // D3DFMT_R5G6B5 -> MEDIASUBTYPE_RGB565
    (0x0000_0014, guid("e436eb7d-524f-11ce-9f53-0020af0ba770")), // D3DFMT_R8G8B8 -> MEDIASUBTYPE_RGB24
    (0x0000_001a, guid("6e6415e6-5c24-425f-93cd-80102b3d1cca")), // D3DFMT_A4R4G4B4 -> MEDIASUBTYPE_ARGB4444
    (0x0000_001e, guid("6e6415e6-5c24-425f-93cd-80102b3d1cca")), // D3DFMT_X4R4G4B4 -> MEDIASUBTYPE_ARGB4444
    (0x0000_0023, guid("2f8bb76d-b644-4550-acf3-d30caa65d5c5")), // D3DFMT_A2R10G10B10 -> MEDIASUBTYPE_A2R10G10B10
    (0x0000_001f, guid("576f7893-bdf6-48c4-875f-ae7b81834567")), // D3DFMT_A2B10G10R10 -> MEDIASUBTYPE_A2B10G10R10
];

#[inline]
fn readable(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, std::mem::size_of::<T>(), true).is_none()
}

#[inline]
fn writable_bytes(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, true).is_none()
}

#[inline]
fn make_mf_video_subtype(d3d_format: u32) -> Guid {
    Guid::new(
        d3d_format,
        0x0000,
        0x0010,
        [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
    )
}

// ============================================================================
// Endianness & Wave Format Helpers
// ============================================================================

/// Retail `mfplat.dll` `0x1800ad240`: `BOOL MFPlatformBigEndian(void)` -> `0`.
pub unsafe extern "win64" fn MFPlatformBigEndian() -> BOOL {
    i32::from(cfg!(target_endian = "big"))
}

/// Retail `mfplat.dll` `0x18008b650`: `BOOL MFPlatformLittleEndian(void)` -> `1`.
pub unsafe extern "win64" fn MFPlatformLittleEndian() -> BOOL {
    i32::from(cfg!(target_endian = "little"))
}

/// Retail `mfplat.dll` `0x1800a6910`: `WORD FormatTagFromWfx(const WAVEFORMATEX *pwfx)`.
///
/// For `WAVE_FORMAT_EXTENSIBLE` (`0xFFFE`), requires `cbSize >= 22` and
/// `SubFormat[2..16] == KSDATAFORMAT_SUBTYPE_WAVEFORMATEX[2..16]` (requiring the
/// upper 16 bits of `SubFormat.Data1` to be zero), returning the lower 16 bits
/// of `SubFormat.Data1` or `0` (`WAVE_FORMAT_UNKNOWN`) otherwise.
pub unsafe extern "win64" fn FormatTagFromWfx(wfx: *const u8) -> u16 {
    if !readable(wfx, 2) {
        return 0;
    }
    let tag = wfx.cast::<u16>().read_unaligned();
    if tag != WAVE_FORMAT_EXTENSIBLE {
        return tag;
    }
    if !readable(wfx, WAVEFORMATEX_MIN_BYTES) {
        return 0;
    }
    let cb_size = wfx.add(0x10).cast::<u16>().read_unaligned();
    if cb_size < WAVEFORMATEXTENSIBLE_EXTRA_SIZE || !readable(wfx, WAVEFORMATEXTENSIBLE_MIN_BYTES) {
        return 0;
    }
    let mut subformat = [0u8; 16];
    std::ptr::copy_nonoverlapping(wfx.add(0x18), subformat.as_mut_ptr(), 16);
    if subformat[2..16] == WFX_SUBTYPE_TAIL {
        u16::from_le_bytes([subformat[0], subformat[1]])
    } else {
        0
    }
}

/// Retail `mfplat.dll` `0x1800a66b0`: `BOOL ValidateWaveFormat(WAVEFORMATEX *pwfx)`.
///
/// Validates PCM / IEEE float formats (normalizing `nBlockAlign` and
/// `nAvgBytesPerSec` in place, matching helper `0x1800a6700`) and extensible
/// headers (`cbSize >= 22 && wValidBitsPerSample <= wBitsPerSample`, matching
/// `IsValidExtensibleWfx` at `0x1800e63cc`).
pub unsafe extern "win64" fn ValidateWaveFormat(wfx: *mut u8) -> BOOL {
    if !readable(wfx, WAVEFORMATEX_MIN_BYTES) {
        return 0;
    }
    let effective_tag = FormatTagFromWfx(wfx);
    let raw_tag = wfx.cast::<u16>().read_unaligned();

    if effective_tag == WAVE_FORMAT_PCM || effective_tag == WAVE_FORMAT_IEEE_FLOAT {
        let channels = wfx.add(0x02).cast::<u16>().read_unaligned();
        let sample_rate = wfx.add(0x04).cast::<u32>().read_unaligned();
        if channels == 0 || sample_rate == 0 {
            return 0;
        }
        let bits = wfx.add(0x0E).cast::<u16>().read_unaligned();
        if raw_tag == WAVE_FORMAT_PCM {
            // Retail bit test `(bits - 8) & 0xFFE7 == 0` accepts {8, 16, 24, 32}.
            if (bits.wrapping_sub(8) & 0xFFE7) != 0 {
                return 0;
            }
        } else if raw_tag == WAVE_FORMAT_IEEE_FLOAT {
            // Retail bit test `(bits - 32) & 0xFFDF == 0` accepts {32, 64}.
            if (bits.wrapping_sub(32) & 0xFFDF) != 0 {
                return 0;
            }
        }

        let expected_align = (channels as u32).wrapping_mul((bits as u32) >> 3);
        let cur_align = wfx.add(0x0C).cast::<u16>().read_unaligned();
        let eff_align = if (cur_align as u32) != expected_align {
            if !writable_bytes(wfx.add(0x0C), 2) {
                return 0;
            }
            let fixed = expected_align as u16;
            wfx.add(0x0C).cast::<u16>().write_unaligned(fixed);
            fixed
        } else {
            cur_align
        };

        let expected_avg = (eff_align as u32).wrapping_mul(sample_rate);
        let cur_avg = wfx.add(0x08).cast::<u32>().read_unaligned();
        if cur_avg != expected_avg {
            if !writable_bytes(wfx.add(0x08), 4) {
                return 0;
            }
            wfx.add(0x08).cast::<u32>().write_unaligned(expected_avg);
        }
    }

    if raw_tag == WAVE_FORMAT_EXTENSIBLE {
        let cb_size = wfx.add(0x10).cast::<u16>().read_unaligned();
        if cb_size < WAVEFORMATEXTENSIBLE_EXTRA_SIZE || !readable(wfx, 0x14) {
            return 0;
        }
        let bits = wfx.add(0x0E).cast::<u16>().read_unaligned();
        let valid_bits = wfx.add(0x12).cast::<u16>().read_unaligned();
        if valid_bits > bits {
            return 0;
        }
    }

    1
}

// ============================================================================
// D3D Format <-> DirectShow / MF Subtype Mapping
// ============================================================================

/// Retail `mfplat.dll` `0x180050430`: `GUID GetAMSubtypeFromD3DFormat(DWORD d3dFormat)`.
///
/// On Win64, a 16-byte `GUID` return value uses a caller-allocated hidden
/// return buffer passed in `RCX` and returned in `RAX`, with `d3dFormat` in `EDX`.
pub unsafe extern "win64" fn GetAMSubtypeFromD3DFormat(
    out: *mut Guid,
    d3d_format: u32,
) -> *mut Guid {
    if !writable(out) {
        return out;
    }
    let result = if d3d_format == 0 {
        Guid::ZERO
    } else if let Some(&(_, am_subtype)) = D3D_AM_SUBTYPE_MAP
        .iter()
        .find(|&&(fmt, _)| fmt == d3d_format)
    {
        am_subtype
    } else {
        make_mf_video_subtype(d3d_format)
    };
    out.write_unaligned(result);
    out
}

/// Retail `mfplat.dll` `0x180050390`: `DWORD GetD3DFormatFromMFSubtype(REFGUID pSubtype)`.
pub unsafe extern "win64" fn GetD3DFormatFromMFSubtype(subtype: *const Guid) -> u32 {
    if !readable(subtype.cast(), 16) {
        return 0;
    }
    let Some(g) = read_guid(subtype) else {
        return 0;
    };
    let bytes = g.to_bytes();
    if bytes[4..16] == MF_VIDEO_FORMAT_BASE_TAIL {
        return g.d1;
    }
    if let Some(&(fmt, _)) = D3D_AM_SUBTYPE_MAP.iter().find(|&&(_, sub)| sub == g) {
        return fmt;
    }
    0
}

// ============================================================================
// Collection Helper
// ============================================================================

/// Retail `mfplat.dll` `0x1800ef1f0` -> `0x1801991cc`:
/// `HRESULT MFAppendCollection(IMFCollection *pDest, IMFCollection *pSrc)`.
pub unsafe extern "win64" fn MFAppendCollection(dest: *mut c_void, src: *mut c_void) -> HRESULT {
    if !readable(dest.cast(), 8) || !readable(src.cast(), 8) {
        return E_POINTER;
    }
    let mut count = 0u32;
    let hr = com_call_slot(src, 3, &mut count as *mut u32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    for index in 0..count {
        let mut elem: *mut c_void = null_mut();
        let hr = com_call_slot(
            src,
            4,
            index as u64,
            &mut elem as *mut *mut c_void as u64,
            0,
        );
        let _guard = ComPtr::from_raw(elem);
        if hr < 0 {
            return hr;
        }
        let hr = com_call_slot(dest, 5, elem as u64, 0, 0);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

// ============================================================================
// MFCreateMemoryStream (CMemoryStream IStream)
// ============================================================================

enum MemoryBacking {
    Owned(Vec<u8>),
    Borrowed { base: usize, len: usize },
}

struct MemoryStreamState {
    backing: MemoryBacking,
    pos: usize,
}

impl MemoryStreamState {
    fn len(&self) -> usize {
        match &self.backing {
            MemoryBacking::Owned(buf) => buf.len(),
            MemoryBacking::Borrowed { len, .. } => *len,
        }
    }
}

#[repr(C)]
struct MemoryStreamObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<MemoryStreamState>,
}

#[inline]
unsafe fn mem_stream_ref<'a>(this: usize) -> Option<&'a MemoryStreamObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const MemoryStreamObj))
    }
}

unsafe extern "win64" fn mem_stream_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if !readable(riid.cast(), 16) {
        return E_POINTER;
    }
    let Some(obj) = mem_stream_ref(this) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_ISequentialStream || iid == IID_IStream {
        obj.refs.fetch_add(1, Ordering::Relaxed);
        ppv.write_unaligned(this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn mem_stream_add_ref(this: usize) -> u32 {
    let Some(obj) = mem_stream_ref(this) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn mem_stream_release(this: usize) -> u32 {
    let Some(obj) = mem_stream_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut MemoryStreamObj));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn mem_stream_read(
    this: usize,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    let Some(obj) = mem_stream_ref(this) else {
        return E_POINTER;
    };
    if !pcb_read.is_null() && !writable(pcb_read) {
        return E_POINTER;
    }
    let mut guard = obj.state.lock().unwrap();
    let len = guard.len();
    let remaining = len.saturating_sub(guard.pos);
    let to_read = (cb as usize).min(remaining);
    if to_read > 0 {
        if !writable_bytes(pv, to_read) {
            return E_POINTER;
        }
        match &guard.backing {
            MemoryBacking::Owned(buf) => {
                std::ptr::copy_nonoverlapping(buf.as_ptr().add(guard.pos), pv, to_read);
            }
            MemoryBacking::Borrowed { base, .. } => {
                let src = base.wrapping_add(guard.pos);
                if inaccessible(src, to_read, false).is_some() {
                    return E_POINTER;
                }
                std::ptr::copy(src as *const u8, pv, to_read);
            }
        }
        guard.pos += to_read;
    }
    if !pcb_read.is_null() {
        pcb_read.write_unaligned(to_read as u32);
    }
    S_OK
}

/// Retail `CMemoryStream::Write` (`0x1800eb1d0`):
/// - Borrowed streams (`fCopyBuffer == 0`) return `E_NOTIMPL`.
/// - Owned streams return `STG_E_MEDIUMFULL` (`0x80030070`) if `cb > remaining`.
/// - Copies `cb` bytes into the owned buffer at `pos` without advancing `pos`
///   (verified directly against retail `0x1800eb2e0..0x1800eb3c6`).
unsafe extern "win64" fn mem_stream_write(
    this: usize,
    pv: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    let Some(obj) = mem_stream_ref(this) else {
        return E_POINTER;
    };
    let mut guard = obj.state.lock().unwrap();
    let pos = guard.pos;
    let MemoryBacking::Owned(ref mut buf) = guard.backing else {
        return E_NOTIMPL;
    };
    if !pcb_written.is_null() {
        if !writable(pcb_written) {
            return E_POINTER;
        }
        pcb_written.write_unaligned(0);
    }
    let remaining = buf.len().saturating_sub(pos);
    let count = cb as usize;
    if count > remaining {
        return STG_E_MEDIUMFULL;
    }
    if count > 0 {
        if !readable(pv, count) {
            return E_POINTER;
        }
        std::ptr::copy_nonoverlapping(pv, buf.as_mut_ptr().add(pos), count);
    }
    if !pcb_written.is_null() {
        pcb_written.write_unaligned(cb);
    }
    S_OK
}

unsafe extern "win64" fn mem_stream_seek(
    this: usize,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_pos: *mut u64,
) -> HRESULT {
    let Some(obj) = mem_stream_ref(this) else {
        return E_POINTER;
    };
    if !plib_new_pos.is_null() && !writable(plib_new_pos) {
        return E_POINTER;
    }
    let mut guard = obj.state.lock().unwrap();
    let len = guard.len() as i64;
    let new_pos = match dw_origin {
        0 => {
            if dlib_move < 0 || dlib_move > len {
                return E_INVALIDARG;
            }
            dlib_move as usize
        }
        1 => {
            let Some(next) = (guard.pos as i64).checked_add(dlib_move) else {
                return E_INVALIDARG;
            };
            if next < 0 || next > len {
                return E_INVALIDARG;
            }
            next as usize
        }
        2 => {
            if dlib_move > 0 {
                return E_INVALIDARG;
            }
            let Some(next) = len.checked_add(dlib_move) else {
                return E_INVALIDARG;
            };
            if next < 0 {
                return E_INVALIDARG;
            }
            next as usize
        }
        _ => return E_INVALIDARG,
    };
    guard.pos = new_pos;
    if !plib_new_pos.is_null() {
        plib_new_pos.write_unaligned(new_pos as u64);
    }
    S_OK
}

unsafe extern "win64" fn mem_stream_set_size(_this: usize, _lib_new_size: u64) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mem_stream_copy_to(
    this: usize,
    pstm: *mut c_void,
    cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> HRESULT {
    let Some(obj) = mem_stream_ref(this) else {
        return E_POINTER;
    };
    if !readable(pstm.cast(), 8) {
        return E_INVALIDARG;
    }
    if (!pcb_read.is_null() && !writable(pcb_read))
        || (!pcb_written.is_null() && !writable(pcb_written))
    {
        return E_POINTER;
    }

    let mut remaining = {
        let guard = obj.state.lock().unwrap();
        let avail = guard.len().saturating_sub(guard.pos) as u64;
        cb.min(avail)
    };
    let mut total_read = 0u64;
    let mut total_written = 0u64;
    let mut chunk = [0u8; 1024];
    let mut hr = S_OK;

    while remaining > 0 {
        let want = (remaining as usize).min(chunk.len()) as u32;
        let mut got = 0u32;
        hr = mem_stream_read(this, chunk.as_mut_ptr(), want, &mut got);
        if hr < 0 {
            break;
        }
        if got == 0 {
            break;
        }
        let mut wrote = 0u32;
        hr = com_call_slot(
            pstm,
            4,
            chunk.as_ptr() as u64,
            got as u64,
            &mut wrote as *mut u32 as u64,
        );
        if hr < 0 {
            break;
        }
        total_read += got as u64;
        total_written += wrote as u64;
        remaining -= got as u64;
        if wrote != got {
            hr = HRESULT_INSUFFICIENT_BUFFER;
            break;
        }
    }

    if !pcb_read.is_null() {
        pcb_read.write_unaligned(total_read);
    }
    if !pcb_written.is_null() {
        pcb_written.write_unaligned(total_written);
    }
    hr
}

unsafe extern "win64" fn mem_stream_commit(_this: usize, _flags: u32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn mem_stream_revert(_this: usize) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mem_stream_lock_region(
    _this: usize,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mem_stream_unlock_region(
    _this: usize,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mem_stream_stat(
    this: usize,
    pstatstg: *mut u8,
    _grf_stat_flag: u32,
) -> HRESULT {
    let Some(obj) = mem_stream_ref(this) else {
        return E_POINTER;
    };
    if !writable_bytes(pstatstg, STATSTG_SIZE) {
        return E_POINTER;
    }
    std::ptr::write_bytes(pstatstg, 0, STATSTG_SIZE);
    let len = obj.state.lock().unwrap().len() as u64;
    pstatstg.add(0x10).cast::<u64>().write_unaligned(len);
    S_OK
}

unsafe extern "win64" fn mem_stream_clone(_this: usize, _ppstm: *mut *mut c_void) -> HRESULT {
    E_NOTIMPL
}

fn mem_stream_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mem_stream_qi as *const () as usize,
            mem_stream_add_ref as *const () as usize,
            mem_stream_release as *const () as usize,
            mem_stream_read as *const () as usize,
            mem_stream_write as *const () as usize,
            mem_stream_seek as *const () as usize,
            mem_stream_set_size as *const () as usize,
            mem_stream_copy_to as *const () as usize,
            mem_stream_commit as *const () as usize,
            mem_stream_revert as *const () as usize,
            mem_stream_lock_region as *const () as usize,
            mem_stream_unlock_region as *const () as usize,
            mem_stream_stat as *const () as usize,
            mem_stream_clone as *const () as usize,
        ]
    })
}

/// Retail `mfplat.dll` `0x1800a6990`:
/// `HRESULT MFCreateMemoryStream(const BYTE *pbBuffer, ULONG cbBuffer, BOOL fCopyBuffer, IStream **ppStream)`.
pub unsafe extern "win64" fn MFCreateMemoryStream(
    buffer: *const u8,
    size: u32,
    copy_buffer: BOOL,
    out_stream: *mut *mut c_void,
) -> HRESULT {
    if !writable(out_stream) {
        return E_POINTER;
    }
    let len = size as usize;
    if len > MAX_STREAM_BYTES {
        return E_OUTOFMEMORY;
    }
    if len > 0 && !readable(buffer, len) {
        return E_POINTER;
    }
    let backing = if copy_buffer != 0 {
        let mut owned = Vec::new();
        if owned.try_reserve_exact(len).is_err() {
            return E_OUTOFMEMORY;
        }
        owned.resize(len, 0);
        if len > 0 {
            std::ptr::copy_nonoverlapping(buffer, owned.as_mut_ptr(), len);
        }
        MemoryBacking::Owned(owned)
    } else {
        MemoryBacking::Borrowed {
            base: buffer as usize,
            len,
        }
    };
    let obj = Box::new(MemoryStreamObj {
        vtbl: mem_stream_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(MemoryStreamState { backing, pos: 0 }),
    });
    out_stream.write_unaligned(Box::into_raw(obj).cast());
    S_OK
}

// ============================================================================
// IStream Transfer Helpers
// ============================================================================

unsafe fn stream_read_exact(stream: *mut c_void, mut dst: &mut [u8]) -> Result<(), HRESULT> {
    while !dst.is_empty() {
        let mut done = 0u32;
        let hr = com_call_slot(
            stream,
            3,
            dst.as_mut_ptr() as u64,
            dst.len() as u64,
            &mut done as *mut u32 as u64,
        );
        check_hr(hr)?;
        if done == 0 || done as usize > dst.len() {
            return Err(STG_E_READFAULT);
        }
        dst = &mut dst[done as usize..];
        if hr == S_FALSE && !dst.is_empty() {
            return Err(STG_E_READFAULT);
        }
    }
    Ok(())
}

unsafe fn stream_write_exact(stream: *mut c_void, mut src: &[u8]) -> Result<(), HRESULT> {
    while !src.is_empty() {
        let mut done = 0u32;
        let hr = com_call_slot(
            stream,
            4,
            src.as_ptr() as u64,
            src.len() as u64,
            &mut done as *mut u32 as u64,
        );
        check_hr(hr)?;
        if done == 0 || done as usize > src.len() {
            return Err(STG_E_WRITEFAULT);
        }
        src = &src[done as usize..];
        if hr == S_FALSE && !src.is_empty() {
            return Err(STG_E_WRITEFAULT);
        }
    }
    Ok(())
}

// ============================================================================
// MediaType <-> IStream Serialization
// ============================================================================

/// Retail `mfplat.dll` `0x1800ef730` (body `0x180062e04`):
/// `HRESULT MFSerializeMediaTypeToStream(IMFMediaType *pMediaType, IStream *pStream)`.
pub unsafe extern "win64" fn MFSerializeMediaTypeToStream(
    media_type: *mut c_void,
    stream: *mut c_void,
) -> HRESULT {
    if !readable(stream.cast(), 8) {
        return E_POINTER;
    }
    if media_type.is_null() {
        return stream_write_exact(stream, &0u32.to_le_bytes())
            .err()
            .unwrap_or(S_OK);
    }
    if !readable(media_type.cast(), 8) {
        return E_POINTER;
    }
    if let Err(hr) = stream_write_exact(stream, &1u32.to_le_bytes()) {
        return hr;
    }
    MFSerializeAttributesToStream(media_type, 0, stream)
}

/// Retail `mfplat.dll` `0x1800886a0` (body `0x18008890c`):
/// `HRESULT MFDeserializeMediaTypeFromStream(IMFMediaType **ppMediaType, IStream *pStream)`.
pub unsafe extern "win64" fn MFDeserializeMediaTypeFromStream(
    out_media_type: *mut *mut c_void,
    stream: *mut c_void,
) -> HRESULT {
    if !writable(out_media_type) {
        return E_INVALIDARG;
    }
    if !readable(stream.cast(), 8) {
        return E_POINTER;
    }
    let mut flag = [0u8; 4];
    if let Err(hr) = stream_read_exact(stream, &mut flag) {
        return hr;
    }
    if u32::from_le_bytes(flag) == 0 {
        out_media_type.write_unaligned(null_mut());
        return S_OK;
    }
    let mt = match receive_com(|p| MFCreateMediaType(p)) {
        Ok(mt) => mt,
        Err(hr) => return hr,
    };
    let hr = MFDeserializeAttributesFromStream(mt.as_ptr(), 0, stream);
    if hr < 0 {
        return hr;
    }
    out_media_type.write_unaligned(mt.into_raw());
    S_OK
}

// ============================================================================
// PropVariant <-> IStream Serialization
// ============================================================================

// Do not lend a slice of guest memory across a reentrant IStream::Write.
unsafe fn write_payload(stream: *mut c_void, data: *const u8, len: usize) -> Result<(), HRESULT> {
    if len == 0 {
        return Ok(());
    }
    if len > MAX_STREAM_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    if !readable(data, len) {
        return Err(E_POINTER);
    }
    let bytes = std::slice::from_raw_parts(data, len).to_vec();
    stream_write_exact(stream, &bytes)
}

/// Retail `mfplat.dll` `0x1800e9270`:
/// `HRESULT PropVariantToStream(IStream *pStream, const PROPVARIANT *pPropVar)`.
pub unsafe extern "win64" fn PropVariantToStream(
    stream: *mut c_void,
    propvar: *const u8,
) -> HRESULT {
    if !readable(stream.cast(), 8) || !readable(propvar, PROPVARIANT_SIZE) {
        return E_INVALIDARG;
    }
    let snapshot = propvar.cast::<[u8; PROPVARIANT_SIZE]>().read_unaligned();
    let propvar = snapshot.as_ptr();
    let vt = propvar.cast::<u16>().read_unaligned();
    if let Err(hr) = stream_write_exact(stream, &vt.to_le_bytes()) {
        return hr;
    }
    let result: Result<(), HRESULT> = match vt {
        VT_I1 | VT_UI1 => {
            let b = propvar.add(8).read_unaligned();
            stream_write_exact(stream, &[b])
        }
        VT_I2 | VT_BOOL | VT_UI2 => {
            let v = propvar.add(8).cast::<u16>().read_unaligned();
            stream_write_exact(stream, &v.to_le_bytes())
        }
        VT_I4 | VT_R4 | VT_ERROR | VT_UI4 | VT_INT | VT_UINT => {
            let v = propvar.add(8).cast::<u32>().read_unaligned();
            stream_write_exact(stream, &v.to_le_bytes())
        }
        VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 => {
            let v = propvar.add(8).cast::<u64>().read_unaligned();
            stream_write_exact(stream, &v.to_le_bytes())
        }
        VT_BSTR => {
            let bstr = propvar.add(8).cast::<*mut u16>().read_unaligned();
            let cb = if bstr.is_null() {
                0
            } else if !readable(bstr.cast::<u8>().wrapping_sub(4), 4) {
                return E_POINTER;
            } else {
                SysStringByteLen(bstr)
            };
            stream_write_exact(stream, &cb.to_le_bytes())
                .and_then(|()| write_payload(stream, bstr.cast(), cb as usize))
        }
        VT_LPSTR => {
            let ptr = propvar.add(8).cast::<*const u8>().read_unaligned();
            if ptr.is_null() {
                Err(E_POINTER)
            } else {
                match read_terminated_bytes::<1>(ptr as usize, MAX_STREAM_BYTES - 1) {
                    Ok(mut bytes) => {
                        bytes.push(0);
                        let len = bytes.len() as u32;
                        stream_write_exact(stream, &len.to_le_bytes())
                            .and_then(|()| stream_write_exact(stream, &bytes))
                    }
                    Err(_) => Err(E_POINTER),
                }
            }
        }
        VT_LPWSTR => {
            let ptr = propvar.add(8).cast::<*const u16>().read_unaligned();
            if ptr.is_null() {
                Err(E_POINTER)
            } else {
                match read_terminated_bytes::<2>(ptr as usize, (MAX_STREAM_BYTES / 2) - 1) {
                    Ok(mut bytes) => {
                        bytes.extend_from_slice(&[0, 0]);
                        let len = bytes.len() as u32;
                        stream_write_exact(stream, &len.to_le_bytes())
                            .and_then(|()| stream_write_exact(stream, &bytes))
                    }
                    Err(_) => Err(E_POINTER),
                }
            }
        }
        VT_BLOB | VT_VECTOR_UI1 => {
            let cb = propvar.add(8).cast::<u32>().read_unaligned();
            let ptr = propvar.add(16).cast::<*const u8>().read_unaligned();
            stream_write_exact(stream, &cb.to_le_bytes())
                .and_then(|()| write_payload(stream, ptr, cb as usize))
        }
        VT_CLSID => {
            let ptr = propvar.add(8).cast::<*const u8>().read_unaligned();
            write_payload(stream, ptr, 16)
        }
        _ => Err(HRESULT_UNSUPPORTED_TYPE),
    };
    result.err().unwrap_or(S_OK)
}

/// Retail `mfplat.dll` `0x1800e8ec0`:
/// `HRESULT PropVariantFromStream(IStream *pStream, PROPVARIANT *pPropVar)`.
pub unsafe extern "win64" fn PropVariantFromStream(
    stream: *mut c_void,
    propvar: *mut u8,
) -> HRESULT {
    if !readable(stream.cast(), 8) || !writable_bytes(propvar, PROPVARIANT_SIZE) {
        return E_INVALIDARG;
    }
    std::ptr::write_bytes(propvar, 0, PROPVARIANT_SIZE);
    let mut vt_bytes = [0u8; 2];
    if let Err(hr) = stream_read_exact(stream, &mut vt_bytes) {
        return hr;
    }
    let vt = u16::from_le_bytes(vt_bytes);
    propvar.cast::<u16>().write_unaligned(vt);

    let result: Result<(), HRESULT> = match vt {
        VT_I1 | VT_UI1 => {
            let mut b = [0u8; 1];
            stream_read_exact(stream, &mut b).map(|()| propvar.add(8).write_unaligned(b[0]))
        }
        VT_I2 | VT_BOOL | VT_UI2 => {
            let mut b = [0u8; 2];
            stream_read_exact(stream, &mut b).map(|()| {
                propvar
                    .add(8)
                    .cast::<u16>()
                    .write_unaligned(u16::from_le_bytes(b));
            })
        }
        VT_I4 | VT_R4 | VT_ERROR | VT_UI4 | VT_INT | VT_UINT => {
            let mut b = [0u8; 4];
            stream_read_exact(stream, &mut b).map(|()| {
                propvar
                    .add(8)
                    .cast::<u32>()
                    .write_unaligned(u32::from_le_bytes(b));
            })
        }
        VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 => {
            let mut b = [0u8; 8];
            stream_read_exact(stream, &mut b).map(|()| {
                propvar
                    .add(8)
                    .cast::<u64>()
                    .write_unaligned(u64::from_le_bytes(b));
            })
        }
        VT_BSTR => {
            let mut len_bytes = [0u8; 4];
            stream_read_exact(stream, &mut len_bytes).and_then(|()| {
                let cb = u32::from_le_bytes(len_bytes);
                if (cb & 1) != 0 {
                    return Err(MF_E_INVALIDFORMAT);
                }
                let size = cb as usize;
                if size > MAX_STREAM_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                let mut raw = Vec::new();
                raw.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
                raw.resize(size, 0);
                stream_read_exact(stream, &mut raw)?;
                let units: Vec<u16> = raw
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let bstr = if units.is_empty() {
                    SysAllocStringLen(null(), 0)
                } else {
                    SysAllocStringLen(units.as_ptr(), units.len() as u32)
                };
                if bstr.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                propvar.add(8).cast::<*mut u16>().write_unaligned(bstr);
                Ok(())
            })
        }
        VT_LPSTR => {
            let mut len_bytes = [0u8; 4];
            stream_read_exact(stream, &mut len_bytes).and_then(|()| {
                let cb = u32::from_le_bytes(len_bytes);
                if cb == 0 {
                    return Err(MF_E_INVALIDFORMAT);
                }
                let size = cb as usize;
                if size > MAX_STREAM_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                let buf = CoTaskMemAlloc(size).cast::<u8>();
                if buf.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                let slice = std::slice::from_raw_parts_mut(buf, size);
                if let Err(hr) = stream_read_exact(stream, slice) {
                    CoTaskMemFree(buf.cast());
                    return Err(hr);
                }
                slice[size - 1] = 0;
                propvar.add(8).cast::<*mut u8>().write_unaligned(buf);
                Ok(())
            })
        }
        VT_LPWSTR => {
            let mut len_bytes = [0u8; 4];
            stream_read_exact(stream, &mut len_bytes).and_then(|()| {
                let cb = u32::from_le_bytes(len_bytes);
                if cb < 2 || (cb & 1) != 0 {
                    return Err(MF_E_INVALIDFORMAT);
                }
                let size = cb as usize;
                if size > MAX_STREAM_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                let buf = CoTaskMemAlloc(size).cast::<u8>();
                if buf.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                let slice = std::slice::from_raw_parts_mut(buf, size);
                if let Err(hr) = stream_read_exact(stream, slice) {
                    CoTaskMemFree(buf.cast());
                    return Err(hr);
                }
                slice[size - 2] = 0;
                slice[size - 1] = 0;
                propvar.add(8).cast::<*mut u8>().write_unaligned(buf);
                Ok(())
            })
        }
        VT_BLOB | VT_VECTOR_UI1 => {
            let mut len_bytes = [0u8; 4];
            stream_read_exact(stream, &mut len_bytes).and_then(|()| {
                let cb = u32::from_le_bytes(len_bytes);
                let size = cb as usize;
                if size > MAX_STREAM_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                let buf = CoTaskMemAlloc(size).cast::<u8>();
                if buf.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                if size > 0 {
                    let slice = std::slice::from_raw_parts_mut(buf, size);
                    if let Err(hr) = stream_read_exact(stream, slice) {
                        CoTaskMemFree(buf.cast());
                        return Err(hr);
                    }
                }
                propvar.add(8).cast::<u32>().write_unaligned(cb);
                propvar.add(16).cast::<*mut u8>().write_unaligned(buf);
                Ok(())
            })
        }
        VT_CLSID => {
            let buf = CoTaskMemAlloc(16).cast::<u8>();
            if buf.is_null() {
                Err(E_OUTOFMEMORY)
            } else {
                let slice = std::slice::from_raw_parts_mut(buf, 16);
                if let Err(hr) = stream_read_exact(stream, slice) {
                    CoTaskMemFree(buf.cast());
                    Err(hr)
                } else {
                    propvar.add(8).cast::<*mut u8>().write_unaligned(buf);
                    Ok(())
                }
            }
        }
        _ => Err(HRESULT_UNSUPPORTED_TYPE),
    };
    result.err().unwrap_or(S_OK)
}

// ============================================================================
#[cfg(test)]
mod tests {
    use super::super::IID_IMFMediaType;
    use super::*;
    use crate::com::com_call_qi;
    use crate::com::com_call_slot_raw;
    use crate::misc::mfplat::{
        MFCreateAttributes, MFCreateCollection, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    };
    use crate::misc::oleaut32::SysFreeString;

    #[derive(Default)]
    struct PropVariantGuard([u8; PROPVARIANT_SIZE]);

    impl Drop for PropVariantGuard {
        fn drop(&mut self) {
            unsafe {
                crate::misc::ole32::PropVariantClear(self.0.as_mut_ptr());
            }
        }
    }
    use crate::misc::shlwapi::SHCreateMemStream;

    fn make_pcm_wfx(channels: u16, rate: u32, bits: u16) -> [u8; 18] {
        let mut buf = [0u8; 18];
        let align = channels * (bits / 8);
        let avg = rate * align as u32;
        buf[0..2].copy_from_slice(&WAVE_FORMAT_PCM.to_le_bytes());
        buf[2..4].copy_from_slice(&channels.to_le_bytes());
        buf[4..8].copy_from_slice(&rate.to_le_bytes());
        buf[8..12].copy_from_slice(&avg.to_le_bytes());
        buf[12..14].copy_from_slice(&align.to_le_bytes());
        buf[14..16].copy_from_slice(&bits.to_le_bytes());
        buf
    }

    fn make_extensible_wfx(
        channels: u16,
        rate: u32,
        bits: u16,
        valid_bits: u16,
        cb_size: u16,
        subformat: Guid,
    ) -> [u8; 40] {
        let mut buf = [0u8; 40];
        let align = channels * (bits / 8);
        let avg = rate * align as u32;
        buf[0..2].copy_from_slice(&WAVE_FORMAT_EXTENSIBLE.to_le_bytes());
        buf[2..4].copy_from_slice(&channels.to_le_bytes());
        buf[4..8].copy_from_slice(&rate.to_le_bytes());
        buf[8..12].copy_from_slice(&avg.to_le_bytes());
        buf[12..14].copy_from_slice(&align.to_le_bytes());
        buf[14..16].copy_from_slice(&bits.to_le_bytes());
        buf[16..18].copy_from_slice(&cb_size.to_le_bytes());
        buf[18..20].copy_from_slice(&valid_bits.to_le_bytes());
        buf[20..24].copy_from_slice(&3u32.to_le_bytes());
        buf[24..40].copy_from_slice(&subformat.to_bytes());
        buf
    }

    #[test]
    fn endianness_and_wave_format_helpers() {
        unsafe {
            assert_eq!(MFPlatformBigEndian(), 0);
            assert_eq!(MFPlatformLittleEndian(), 1);
            assert_eq!(FormatTagFromWfx(null()), 0);
            assert_eq!(ValidateWaveFormat(null_mut()), 0);

            let mut pcm = make_pcm_wfx(2, 48_000, 16);
            assert_eq!(FormatTagFromWfx(pcm.as_ptr()), WAVE_FORMAT_PCM);
            // Corrupt nBlockAlign & nAvgBytesPerSec; ValidateWaveFormat repairs them in place.
            pcm[8..12].copy_from_slice(&123u32.to_le_bytes());
            pcm[12..14].copy_from_slice(&99u16.to_le_bytes());
            assert_eq!(ValidateWaveFormat(pcm.as_mut_ptr()), 1);
            assert_eq!(u16::from_le_bytes([pcm[12], pcm[13]]), 4);
            assert_eq!(u32::from_le_bytes(pcm[8..12].try_into().unwrap()), 192_000);

            // Invalid PCM bit depth (12) and zero channels/rate are rejected.
            let mut bad_bits = make_pcm_wfx(2, 44_100, 12);
            assert_eq!(ValidateWaveFormat(bad_bits.as_mut_ptr()), 0);
            let mut zero_ch = make_pcm_wfx(0, 44_100, 16);
            assert_eq!(ValidateWaveFormat(zero_ch.as_mut_ptr()), 0);

            // IEEE float accepts 32 and 64 bits, rejects 16.
            let mut flt = make_pcm_wfx(2, 48_000, 32);
            flt[0..2].copy_from_slice(&WAVE_FORMAT_IEEE_FLOAT.to_le_bytes());
            assert_eq!(FormatTagFromWfx(flt.as_ptr()), WAVE_FORMAT_IEEE_FLOAT);
            assert_eq!(ValidateWaveFormat(flt.as_mut_ptr()), 1);
            flt[14..16].copy_from_slice(&16u16.to_le_bytes());
            assert_eq!(ValidateWaveFormat(flt.as_mut_ptr()), 0);

            // WAVE_FORMAT_EXTENSIBLE with KSDATAFORMAT_SUBTYPE_PCM & bad variants.
            let ks_pcm = guid("00000001-0000-0010-8000-00aa00389b71");
            let mut ext = make_extensible_wfx(2, 48_000, 24, 24, 22, ks_pcm);
            ext[12..14].copy_from_slice(&0u16.to_le_bytes());
            assert_eq!(FormatTagFromWfx(ext.as_ptr()), WAVE_FORMAT_PCM);
            assert_eq!(ValidateWaveFormat(ext.as_mut_ptr()), 1);
            assert_eq!(u16::from_le_bytes([ext[12], ext[13]]), 6);
            assert_eq!(u32::from_le_bytes(ext[8..12].try_into().unwrap()), 288_000);

            // valid_bits > bits fails IsValidExtensibleWfx.
            let mut bad_valid = make_extensible_wfx(2, 48_000, 16, 24, 22, ks_pcm);
            assert_eq!(ValidateWaveFormat(bad_valid.as_mut_ptr()), 0);
            // cbSize < 22 fails FormatTagFromWfx (0) and ValidateWaveFormat (0).
            let mut short_ext = make_extensible_wfx(2, 48_000, 16, 16, 20, ks_pcm);
            assert_eq!(FormatTagFromWfx(short_ext.as_ptr()), 0);
            assert_eq!(ValidateWaveFormat(short_ext.as_mut_ptr()), 0);
            // High 16 bits of SubFormat.Data1 non-zero -> 0.
            let hi_guid = guid("00010001-0000-0010-8000-00aa00389b71");
            let ext_hi = make_extensible_wfx(2, 48_000, 16, 16, 22, hi_guid);
            assert_eq!(FormatTagFromWfx(ext_hi.as_ptr()), 0);

            // Non-PCM/float non-extensible tag (e.g. AAC 0x1610) validates TRUE.
            let mut aac = [0u8; 18];
            aac[0..2].copy_from_slice(&0x1610u16.to_le_bytes());
            assert_eq!(FormatTagFromWfx(aac.as_ptr()), 0x1610);
            assert_eq!(ValidateWaveFormat(aac.as_mut_ptr()), 1);
        }
    }

    #[test]
    fn d3d_format_and_subtype_roundtrip() {
        unsafe {
            let mut out = Guid::new(1, 2, 3, [4; 8]);
            assert_eq!(
                GetAMSubtypeFromD3DFormat(&mut out, 0),
                &mut out as *mut Guid
            );
            assert_eq!(out, Guid::ZERO);
            assert_eq!(GetD3DFormatFromMFSubtype(&out), 0);
            assert_eq!(GetD3DFormatFromMFSubtype(null()), 0);

            // All mapped RGB/ARGB formats.
            for &(fmt, expected) in D3D_AM_SUBTYPE_MAP {
                let mut g = Guid::ZERO;
                assert_eq!(GetAMSubtypeFromD3DFormat(&mut g, fmt), &mut g as *mut Guid);
                assert_eq!(g, expected);
                let back = GetD3DFormatFromMFSubtype(&g);
                if fmt == 0x1e {
                    assert_eq!(back, 0x1a);
                } else {
                    assert_eq!(back, fmt);
                }
            }

            // FourCC / Base-template format (NV12) and D3DFMT_A16B16G16R16F (113).
            let nv12 = u32::from_le_bytes(*b"NV12");
            let mut g_nv12 = Guid::ZERO;
            GetAMSubtypeFromD3DFormat(&mut g_nv12, nv12);
            assert_eq!(g_nv12, make_mf_video_subtype(nv12));
            assert_eq!(GetD3DFormatFromMFSubtype(&g_nv12), nv12);

            let unknown = guid("11223344-5566-7788-99aa-bbccddeeff00");
            assert_eq!(GetD3DFormatFromMFSubtype(&unknown), 0);
        }
    }

    #[test]
    fn append_collection_copies_elements_and_handles_self_append() {
        unsafe {
            assert_eq!(MFAppendCollection(null_mut(), null_mut()), E_POINTER);
            let dst = receive_com(|p| MFCreateCollection(p)).unwrap();
            let src = receive_com(|p| MFCreateCollection(p)).unwrap();
            assert_eq!(MFAppendCollection(dst.as_ptr(), null_mut()), E_POINTER);
            assert_eq!(MFAppendCollection(null_mut(), src.as_ptr()), E_POINTER);

            let a = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
            let b = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
            let c = receive_com(|p| MFCreateAttributes(p, 1)).unwrap();
            assert_eq!(
                com_call_slot(dst.as_ptr(), 5, a.as_usize() as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(src.as_ptr(), 5, b.as_usize() as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(src.as_ptr(), 5, c.as_usize() as u64, 0, 0),
                S_OK
            );

            assert_eq!(MFAppendCollection(dst.as_ptr(), src.as_ptr()), S_OK);
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(dst.as_ptr(), 3, &mut count as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 3);

            // Self-append duplicates snapshot count once without infinite loop.
            assert_eq!(MFAppendCollection(src.as_ptr(), src.as_ptr()), S_OK);
            assert_eq!(
                com_call_slot(src.as_ptr(), 3, &mut count as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 4);
        }
    }

    #[test]
    fn memory_stream_borrowed_and_owned_behavior() {
        unsafe {
            assert_eq!(MFCreateMemoryStream(null(), 4, 0, null_mut()), E_POINTER);
            let mut out = null_mut();
            assert_eq!(MFCreateMemoryStream(null(), 4, 0, &mut out), E_POINTER);

            let mut src = *b"ABCDEFGH";
            let borrowed = receive_com(|p| MFCreateMemoryStream(src.as_ptr(), 8, 0, p)).unwrap();
            let owned = receive_com(|p| MFCreateMemoryStream(src.as_ptr(), 8, 1, p)).unwrap();

            // Mutating source affects borrowed only, not owned.
            src.as_mut_ptr().write_volatile(b'Z');

            // QI check.
            let mut qi = null_mut();
            assert_eq!(com_call_qi(borrowed.as_ptr(), &IID_IStream, &mut qi), S_OK);
            let _qi_guard = ComPtr::from_raw(qi).unwrap();
            assert_eq!(
                com_call_qi(borrowed.as_ptr(), &IID_IMFMediaType, &mut qi),
                E_NOINTERFACE
            );

            // Borrowed Read + Seek + Stat + Write(E_NOTIMPL).
            let mut buf = [0u8; 4];
            let mut got = 0u32;
            assert_eq!(
                com_call_slot(
                    borrowed.as_ptr(),
                    3,
                    buf.as_mut_ptr() as u64,
                    4,
                    &mut got as *mut u32 as u64
                ),
                S_OK
            );
            assert_eq!((got, &buf), (4, b"ZBCD"));
            assert_eq!(
                com_call_slot(borrowed.as_ptr(), 4, b"12".as_ptr() as u64, 2, 0),
                E_NOTIMPL
            );

            let mut pos = 0u64;
            assert_eq!(
                com_call_slot(
                    borrowed.as_ptr(),
                    5,
                    (-2i64) as u64,
                    2,
                    &mut pos as *mut u64 as u64
                ),
                S_OK
            );
            assert_eq!(pos, 6);
            assert_eq!(
                com_call_slot(borrowed.as_ptr(), 5, 99, 0, &mut pos as *mut u64 as u64),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(borrowed.as_ptr(), 8, 0, 0, 0), S_OK); // Commit
            assert_eq!(com_call_slot(borrowed.as_ptr(), 6, 16, 0, 0), E_NOTIMPL); // SetSize

            let mut stat = [0u8; STATSTG_SIZE];
            assert_eq!(
                com_call_slot(borrowed.as_ptr(), 12, stat.as_mut_ptr() as u64, 1, 0),
                S_OK
            );
            assert_eq!(u64::from_le_bytes(stat[0x10..0x18].try_into().unwrap()), 8);

            // Owned stream: Write overwrites at pos without advancing pos, fails on overflow.
            let mut wrote = 0u32;
            assert_eq!(
                com_call_slot(
                    owned.as_ptr(),
                    4,
                    b"XY".as_ptr() as u64,
                    2,
                    &mut wrote as *mut u32 as u64
                ),
                S_OK
            );
            assert_eq!(wrote, 2);
            assert_eq!(
                com_call_slot(
                    owned.as_ptr(),
                    4,
                    b"0123456789".as_ptr() as u64,
                    10,
                    &mut wrote as *mut u32 as u64
                ),
                STG_E_MEDIUMFULL
            );
            assert_eq!(wrote, 0);

            // CopyTo copies from current position (0) into a destination stream.
            let dst = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();
            let mut rd = 0u64;
            let mut wr = 0u64;
            let hr = com_call_slot_raw(
                owned.as_ptr(),
                7,
                &[
                    dst.as_usize() as u64,
                    5,
                    &mut rd as *mut u64 as u64,
                    &mut wr as *mut u64 as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!((rd, wr), (5, 5));
            assert_eq!(com_call_slot(dst.as_ptr(), 5, 0, 0, 0), S_OK);
            let mut copied = [0; 5];
            stream_read_exact(dst.as_ptr(), &mut copied).unwrap();
            assert_eq!(&copied, b"XYCDE");
        }
    }

    #[test]
    fn media_type_and_propvariant_stream_roundtrips() {
        unsafe {
            let stm = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();
            let mt = receive_com(|p| MFCreateMediaType(p)).unwrap();
            let major = guid("73646976-0000-0010-8000-00aa00389b71");
            let sub = make_mf_video_subtype(u32::from_le_bytes(*b"NV12"));
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    24,
                    &MF_MT_MAJOR_TYPE as *const Guid as u64,
                    &major as *const Guid as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    24,
                    &MF_MT_SUBTYPE as *const Guid as u64,
                    &sub as *const Guid as u64,
                    0
                ),
                S_OK
            );

            assert_eq!(
                MFSerializeMediaTypeToStream(mt.as_ptr(), stm.as_ptr()),
                S_OK
            );
            assert_eq!(MFSerializeMediaTypeToStream(null_mut(), stm.as_ptr()), S_OK);

            assert_eq!(com_call_slot(stm.as_ptr(), 5, 0, 0, 0), S_OK);
            let mt2 = receive_com(|p| MFDeserializeMediaTypeFromStream(p, stm.as_ptr())).unwrap();
            let mut got_sub = Guid::ZERO;
            assert_eq!(
                com_call_slot(
                    mt2.as_ptr(),
                    10,
                    &MF_MT_SUBTYPE as *const Guid as u64,
                    &mut got_sub as *mut Guid as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(got_sub, sub);

            let mut null_mt = 1usize as *mut c_void;
            assert_eq!(
                MFDeserializeMediaTypeFromStream(&mut null_mt, stm.as_ptr()),
                S_OK
            );
            assert!(null_mt.is_null());

            // PropVariantToStream / PropVariantFromStream: UI4, BSTR, LPSTR, LPWSTR, BLOB, CLSID, VT_EMPTY.
            let pstm = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();
            let mut empty_pv = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                PropVariantToStream(pstm.as_ptr(), empty_pv.as_ptr()),
                HRESULT_UNSUPPORTED_TYPE
            );

            let pstm2 = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();
            let mut pv_u32 = [0u8; PROPVARIANT_SIZE];
            pv_u32[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            pv_u32[8..12].copy_from_slice(&0xCAFE_BABEu32.to_le_bytes());
            assert_eq!(PropVariantToStream(pstm2.as_ptr(), pv_u32.as_ptr()), S_OK);

            let wide_src: [u16; 3] = [b'o' as u16, b'k' as u16, 0];
            let bstr = SysAllocStringLen(wide_src.as_ptr(), 2);
            let mut pv_bstr = [0u8; PROPVARIANT_SIZE];
            pv_bstr[0..2].copy_from_slice(&VT_BSTR.to_le_bytes());
            pv_bstr[8..16].copy_from_slice(&(bstr as usize as u64).to_le_bytes());
            assert_eq!(PropVariantToStream(pstm2.as_ptr(), pv_bstr.as_ptr()), S_OK);
            SysFreeString(bstr);

            let mut pv_guid = [0u8; PROPVARIANT_SIZE];
            pv_guid[0..2].copy_from_slice(&VT_CLSID.to_le_bytes());
            pv_guid[8..16].copy_from_slice(&(&sub as *const Guid as usize as u64).to_le_bytes());
            assert_eq!(PropVariantToStream(pstm2.as_ptr(), pv_guid.as_ptr()), S_OK);

            assert_eq!(com_call_slot(pstm2.as_ptr(), 5, 0, 0, 0), S_OK);
            let mut out1 = PropVariantGuard::default();
            let mut out2 = PropVariantGuard::default();
            let mut out3 = PropVariantGuard::default();
            assert_eq!(
                PropVariantFromStream(pstm2.as_ptr(), out1.0.as_mut_ptr()),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out1.0[0], out1.0[1]]), VT_UI4);
            assert_eq!(
                u32::from_le_bytes(out1.0[8..12].try_into().unwrap()),
                0xCAFE_BABE
            );

            assert_eq!(
                PropVariantFromStream(pstm2.as_ptr(), out2.0.as_mut_ptr()),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out2.0[0], out2.0[1]]), VT_BSTR);
            let got_bstr =
                u64::from_le_bytes(out2.0[8..16].try_into().unwrap()) as usize as *mut u16;
            assert_eq!(SysStringByteLen(got_bstr), 4);

            assert_eq!(
                PropVariantFromStream(pstm2.as_ptr(), out3.0.as_mut_ptr()),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out3.0[0], out3.0[1]]), VT_CLSID);
            let got_clsid_ptr =
                u64::from_le_bytes(out3.0[8..16].try_into().unwrap()) as usize as *const Guid;
            assert_eq!(read_guid(got_clsid_ptr), Some(sub));

            // Malformed odd byte count for VT_BSTR -> MF_E_INVALIDFORMAT.
            let mut bad_bytes = [0u8; 6];
            bad_bytes[0..2].copy_from_slice(&VT_BSTR.to_le_bytes());
            bad_bytes[2..6].copy_from_slice(&3u32.to_le_bytes());
            let bad_stm =
                receive_com(|p| MFCreateMemoryStream(bad_bytes.as_ptr(), 6, 0, p)).unwrap();
            assert_eq!(
                PropVariantFromStream(bad_stm.as_ptr(), empty_pv.as_mut_ptr()),
                MF_E_INVALIDFORMAT
            );
        }
    }
}
