//! Verified retail x64 `coml2.dll` ordinal-only exports (`pass42-coml2.map`):
//! - `#1`  `StgOpenAsyncDocfileOnIFillLockBytes` (RVA `0x58c70`)
//! - `#2`  `StgGetIFillLockBytesOnILockBytes`    (RVA `0x58b40`)
//! - `#3`  `StgGetIFillLockBytesOnFile`          (RVA `0x589a0`)
//! - `#4`  `StgConvertVariantToProperty`         (RVA `0x4d410`)
//! - `#5`  `StgConvertPropertyToVariant`         (RVA `0x4d290`)
//! - `#6`  `StgPropertyLengthAsVariant`          (RVA `0x4d6d0`)
//! - `#7`  `StgOpenStorageOnHandle`              (RVA `0x4cf50` -> `0x4caa8`)
//! - `#8`  `StgPropVariantChangeType`            (RVA `0x4fd10`)
//! - `#11` `DfGetClass`                          (RVA `0x45af0`)
//! - `#12` `GetDocumentBitStg`                   (RVA `0x5b920`)
//!
//! ABI and behavioral contracts verified statically via `xcrun llvm-objdump`
//! against Microsoft x64 `coml2.dll` 10.0.26100.1150 (SHA-256
//! `6f49a55e4b1fc7f893727e8d45c5fe223cd2eff59cac43e2cc6ed9e621ce0718`).
//!
//! Provider reuse policy (ABI-verified):
//! - `#1`, `#2`, `#3` delegate to `crate::misc::ole32` (`fill` / `fill::asynchronous`),
//!   sharing the same `IFillLockBytes` progress table for cross-DLL interop.
//! - `#4`, `#5` delegate to `crate::misc::ole32` (`property`), matching the 7-arg
//!   and 4-arg Win64 signatures and NTSTATUS exception contract.
//! - `#6` implements `StgPropertyLengthAsVariant` directly per `0x4d6d0` ->
//!   `0x281a8` -> `0x28390` -> `0x299a0`/`0x29b64` (returns 8-byte-aligned sum
//!   of auxiliary allocations excluding the top-level 24-byte `PROPVARIANT`,
//!   raising NTSTATUS/HRESULT via `raise_export_exception` on invalid input).
//! - `#7` implements `StgOpenStorageOnHandle` directly per `0x4cf50` ->
//!   `0x4caa8` -> `0x4c934` using a duplicated Win32 file `HANDLE` wrapped in a
//!   local `ILockBytes` opened through `super::StgOpenStorageOnILockBytes` and
//!   QI'd to `riid`.
//! - `#8` implements the 5-argument `StgPropVariantChangeType(dest, src, lcid,
//!   wFlags, vt)` per `0x4fd10` (routing OleAut pairs to
//!   `oleaut32::VariantChangeTypeEx`, matching `0x4d890` + `OLEAUT32!#147`, and
//!   handling `PROPVARIANT`-only types including `VT_BYREF`, `VT_BLOB`, `VT_CF`,
//!   `VT_CLSID`, `VT_LPSTR`/`VT_LPWSTR`/`VT_BSTR`, `VT_FILETIME`, `VT_I8`/`VT_UI8`,
//!   and `VT_VECTOR`).
//! - `#11` implements `DfGetClass(HANDLE, CLSID*)` directly per `0x45af0`:
//!   seeks to 0, validates the 512-byte CFB header (`0x15dd0`), reads the
//!   128-byte root directory entry (`STGTY_ROOT == 5`), and returns its CLSID.
//! - `#12` implements `GetDocumentBitStg(IStorage*)` directly per `0x5b920` ->
//!   `0x40154` -> `0x356d4`, testing bit `0x02` (`OBJFLAGS_DOCUMENT`) in the
//!   `\x01Ole` stream flags dword and propagating `OpenStream` errors rather
//!   than reusing `ole32::ole_storage::GetDocumentBitStg` (which tests bit
//!   `0x08` and maps `STG_E_FILENOTFOUND` to `S_FALSE`).
//!
//! Strictly guest-local: zero host network, identity, or policy access; all
//! guest pointers are validated with `inaccessible` and accessed unaligned; no
//! mutex is held across guest COM callbacks.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::file::{
    FlushFileBuffers, GetFileInformationByHandle, GetFileSizeEx, ReadFile, SetEndOfFile,
    SetFilePointerEx, WriteFile,
};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::process::GetCurrentProcess;
use crate::kernel32::string::{GetACP, MultiByteToWideChar, WideCharToMultiByte};
use crate::kernel32::threads::{CloseHandle, DuplicateHandle};
use crate::misc::combase;
use crate::misc::{oleaut32, propsys};
use crate::teb::last_error;
use crate::unwind::raise_export_exception;
use std::ptr::{copy_nonoverlapping, null, null_mut};

const STG_E_INVALIDHANDLE: HRESULT = 0x8003_0006u32 as i32;
const STG_E_INSUFFICIENTMEMORY: HRESULT = 0x8003_0008u32 as i32;
const STG_E_TOOMANYOPENFILES: HRESULT = 0x8003_0004u32 as i32;
const STG_E_SHAREVIOLATION: HRESULT = 0x8003_0020u32 as i32;
const STG_E_LOCKVIOLATION: HRESULT = 0x8003_0021u32 as i32;
const STG_E_DOCFILECORRUPT: HRESULT = 0x8003_0109u32 as i32;
const DISP_E_TYPEMISMATCH: HRESULT = 0x8002_0005u32 as i32;
const DISP_E_BADVARTYPE: HRESULT = 0x8002_0008u32 as i32;

const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;
const STATUS_NOT_SUPPORTED: u32 = 0xC000_00BB;
const HRESULT_ERROR_INVALID_DATA: u32 = 0x8007_000D;

const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
const FILE_BEGIN: u32 = 0;
const INVALID_HANDLE: usize = usize::MAX;
const OLE_DOCUMENT_BIT: u32 = 0x0000_0002;

const CP_UNICODE: u16 = 1200;
const CP_UTF8_U32: u32 = 65001;
const MAX_PROP_DEPTH: usize = 16;
const MAX_STR_BYTES: usize = 16 << 20;
const MAX_PROP_BYTES: usize = 64 << 20;

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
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
const VT_RECORD: u16 = 36;
const VT_FILETIME: u16 = 64;
const VT_BLOB: u16 = 65;
const VT_BLOB_OBJECT: u16 = 70;
const VT_CF: u16 = 71;
const VT_CLSID: u16 = 72;
const VT_VECTOR: u16 = 0x1000;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;

#[inline]
fn readable(ptr: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    !ptr.is_null()
        && (ptr as usize).checked_add(len).is_some()
        && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable(ptr: *mut u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    !ptr.is_null()
        && (ptr as usize).checked_add(len).is_some()
        && inaccessible(ptr as usize, len, true).is_none()
}

/// Maps Win32 error codes to `STG_E_*` / `HRESULT_FROM_WIN32`, matching
/// `coml2.dll` `0x22000` (`Win32ErrorToScode`).
#[inline]
fn win32_to_stg_hr(err: u32) -> HRESULT {
    match err {
        0 => E_FAIL,
        1 => STG_E_INVALIDFUNCTION,
        2 => STG_E_FILENOTFOUND,
        3 => STG_E_PATHNOTFOUND,
        4 => STG_E_TOOMANYOPENFILES,
        5 => STG_E_ACCESSDENIED,
        6 => STG_E_INVALIDHANDLE,
        8 => STG_E_INSUFFICIENTMEMORY,
        32 => STG_E_SHAREVIOLATION,
        33 => STG_E_LOCKVIOLATION,
        39 | 112 => STG_E_MEDIUMFULL,
        183 => STG_E_FILEALREADYEXISTS,
        other if (other as i32) < 0 => other as HRESULT,
        other => (0x8007_0000u32 | (other & 0xFFFF)) as HRESULT,
    }
}

#[inline]
fn hresult_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        E_FAIL
    } else if (err as i32) < 0 {
        err as HRESULT
    } else {
        (0x8007_0000u32 | (err & 0xFFFF)) as HRESULT
    }
}

// ===========================================================================
// Ordinals #1, #2, #3: Async Docfile & IFillLockBytes (ABI-verified reuse)
// ===========================================================================

/// Ordinal `#1` (`coml2.dll` RVA `0x58c70`): `StgOpenAsyncDocfileOnIFillLockBytes`.
pub unsafe extern "win64" fn StgOpenAsyncDocfileOnIFillLockBytes(
    pflb: *mut c_void,
    grf_mode: u32,
    async_flags: u32,
    ppstg_open: *mut *mut c_void,
) -> HRESULT {
    ole32::StgOpenAsyncDocfileOnIFillLockBytes(pflb, grf_mode, async_flags, ppstg_open)
}

/// Ordinal `#2` (`coml2.dll` RVA `0x58b40`): `StgGetIFillLockBytesOnILockBytes`.
pub unsafe extern "win64" fn StgGetIFillLockBytesOnILockBytes(
    pilb: *mut c_void,
    ppflb: *mut *mut c_void,
) -> HRESULT {
    ole32::StgGetIFillLockBytesOnILockBytes(pilb, ppflb)
}

/// Ordinal `#3` (`coml2.dll` RVA `0x589a0`): `StgGetIFillLockBytesOnFile`.
pub unsafe extern "win64" fn StgGetIFillLockBytesOnFile(
    pwcs_name: LPCWSTR,
    ppflb: *mut *mut c_void,
) -> HRESULT {
    ole32::StgGetIFillLockBytesOnFile(pwcs_name, ppflb)
}

// ===========================================================================
// Ordinals #4, #5: Serialized Property Conversion (ABI-verified reuse)
// ===========================================================================

/// Ordinal `#4` (`coml2.dll` RVA `0x4d410`): `StgConvertVariantToProperty`.
pub unsafe extern "win64" fn StgConvertVariantToProperty(
    pvar: *const u8,
    code_page: u16,
    pprop: *mut u8,
    pcb: *mut u32,
    pid: u32,
    f_reserved: u8,
    pc_indirect: *mut u32,
) -> *mut u8 {
    ole32::StgConvertVariantToProperty(pvar, code_page, pprop, pcb, pid, f_reserved, pc_indirect)
}

/// Ordinal `#5` (`coml2.dll` RVA `0x4d290`): `StgConvertPropertyToVariant`.
pub unsafe extern "win64" fn StgConvertPropertyToVariant(
    pprop: *const u8,
    code_page: u16,
    pvar: *mut u8,
    pma: *mut c_void,
) -> u8 {
    ole32::StgConvertPropertyToVariant(pprop, code_page, pvar, pma)
}

// ===========================================================================
// Ordinal #6: StgPropertyLengthAsVariant (RVA 0x4d6d0 -> 0x281a8 -> 0x28390)
// ===========================================================================

struct PropMeasure<'a> {
    buf: &'a [u8],
    pos: usize,
    code_page: u16,
    aux_bytes: u32,
}

impl<'a> PropMeasure<'a> {
    fn add_aux(&mut self, size: u32) -> Result<(), u32> {
        if size == 0 {
            return Ok(());
        }
        // Retail 0x299d2 / 0x29b64: align each auxiliary allocation up to 8 bytes.
        let aligned = size
            .checked_add(7)
            .map(|v| v & !7)
            .ok_or(HRESULT_ERROR_INVALID_DATA)?;
        self.aux_bytes = self
            .aux_bytes
            .checked_add(aligned)
            .ok_or(HRESULT_ERROR_INVALID_DATA)?;
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], u32> {
        let end = self.pos.checked_add(n).ok_or(HRESULT_ERROR_INVALID_DATA)?;
        if end > self.buf.len() {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn take_u32(&mut self) -> Result<u32, u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn align4(&mut self) -> Result<(), u32> {
        let pad = (4 - (self.pos & 3)) & 3;
        if pad != 0 {
            let _ = self.take(pad)?;
        }
        Ok(())
    }

    fn elem_variant_size(base: u16) -> Result<u32, u32> {
        // Retail 0x29a44: in-memory element size in a Win64 PROPVARIANT vector.
        match base {
            VT_I1 | VT_UI1 => Ok(1),
            VT_I2 | VT_UI2 | VT_BOOL => Ok(2),
            VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => Ok(4),
            VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 | VT_FILETIME | VT_BSTR | VT_LPSTR
            | VT_LPWSTR => Ok(8),
            VT_CLSID | VT_CF => Ok(16),
            VT_VARIANT => Ok(24),
            _ => Err(HRESULT_ERROR_INVALID_DATA),
        }
    }

    fn serialized_scalar_width(base: u16) -> Result<usize, u32> {
        match base {
            VT_EMPTY | VT_NULL => Ok(0),
            VT_I1 | VT_UI1 => Ok(1),
            VT_I2 | VT_UI2 | VT_BOOL => Ok(2),
            VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => Ok(4),
            VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 | VT_FILETIME => Ok(8),
            VT_DECIMAL | VT_CLSID => Ok(16),
            _ => Err(HRESULT_ERROR_INVALID_DATA),
        }
    }

    unsafe fn measure_ansi_to_utf16_bytes(&self, bytes: &[u8]) -> Result<u32, u32> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.code_page == CP_UNICODE {
            if (bytes.len() & 1) != 0 {
                return Err(HRESULT_ERROR_INVALID_DATA);
            }
            return u32::try_from(bytes.len()).map_err(|_| HRESULT_ERROR_INVALID_DATA);
        }
        let cp = if self.code_page == 0 {
            GetACP()
        } else {
            self.code_page as u32
        };
        let flags = if cp == CP_UTF8_U32 { 8 } else { 0 };
        let len_i32 = i32::try_from(bytes.len()).map_err(|_| HRESULT_ERROR_INVALID_DATA)?;
        let cch = MultiByteToWideChar(cp, flags, bytes.as_ptr(), len_i32, null_mut(), 0);
        if cch <= 0 {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        (cch as u32)
            .checked_mul(2)
            .ok_or(HRESULT_ERROR_INVALID_DATA)
    }

    unsafe fn measure_utf16_to_acp_bytes(&self, bytes: &[u8]) -> Result<u32, u32> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if (bytes.len() & 1) != 0 {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let len_i32 = i32::try_from(units.len()).map_err(|_| HRESULT_ERROR_INVALID_DATA)?;
        let cb = WideCharToMultiByte(
            GetACP(),
            0,
            units.as_ptr(),
            len_i32,
            null_mut(),
            0,
            null(),
            null_mut(),
        );
        if cb <= 0 {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        Ok(cb as u32)
    }

    unsafe fn measure_lpstr(&mut self) -> Result<(), u32> {
        let cb = self.take_u32()? as usize;
        if cb == 0 {
            return Ok(());
        }
        if cb > MAX_STR_BYTES {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        let raw = self.take(cb)?;
        if self.code_page == CP_UNICODE {
            // Retail 0x28864: UTF-16 codepage stores UTF-16 bytes; verify NUL u16 and measure ACP bytes.
            if (cb & 1) != 0 {
                return Err(HRESULT_ERROR_INVALID_DATA);
            }
            let has_nul = raw.chunks_exact(2).any(|c| c[0] == 0 && c[1] == 0);
            if !has_nul {
                return Err(HRESULT_ERROR_INVALID_DATA);
            }
            let acp_cb = self.measure_utf16_to_acp_bytes(raw)?;
            self.add_aux(acp_cb)?;
        } else {
            if !raw.contains(&0) {
                return Err(HRESULT_ERROR_INVALID_DATA);
            }
            self.add_aux(cb as u32)?;
        }
        Ok(())
    }

    unsafe fn measure_lpwstr(&mut self) -> Result<(), u32> {
        let cch = self.take_u32()? as usize;
        if cch == 0 {
            return Ok(());
        }
        let cb = cch.checked_mul(2).ok_or(HRESULT_ERROR_INVALID_DATA)?;
        if cb > MAX_STR_BYTES {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        let raw = self.take(cb)?;
        let has_nul = raw.chunks_exact(2).any(|c| c[0] == 0 && c[1] == 0);
        if !has_nul {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        self.add_aux(cb as u32)?;
        Ok(())
    }

    unsafe fn measure_bstr(&mut self) -> Result<(), u32> {
        let cb = self.take_u32()? as usize;
        if cb == 0 {
            return Ok(());
        }
        if cb > MAX_STR_BYTES {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        let raw = self.take(cb)?;
        let utf16_bytes = if self.code_page == CP_UNICODE {
            if (cb & 1) != 0 {
                return Err(HRESULT_ERROR_INVALID_DATA);
            }
            if raw[cb - 2] != 0 || raw[cb - 1] != 0 {
                return Err(HRESULT_ERROR_INVALID_DATA);
            }
            cb as u32
        } else {
            if raw[cb - 1] != 0 {
                return Err(HRESULT_ERROR_INVALID_DATA);
            }
            self.measure_ansi_to_utf16_bytes(raw)?
        };
        // Retail 0x29d0f: BSTR length prefix (4 bytes) + UTF-16 bytes including NUL.
        let total = utf16_bytes
            .checked_add(4)
            .ok_or(HRESULT_ERROR_INVALID_DATA)?;
        self.add_aux(total)?;
        Ok(())
    }

    fn measure_cf_payload(&mut self) -> Result<(), u32> {
        let cb = self.take_u32()?;
        if cb < 4 {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        let _ul_clip_fmt = self.take_u32()?;
        let data_len = cb - 4;
        if (data_len as usize) > MAX_PROP_BYTES {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        let _ = self.take(data_len as usize)?;
        self.add_aux(data_len)?;
        Ok(())
    }

    unsafe fn measure_value(&mut self, depth: usize) -> Result<(), u32> {
        if depth > MAX_PROP_DEPTH {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        let raw_vt = self.take_u32()?;
        if raw_vt > 0xFFFF {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        let vt = raw_vt as u16;
        if (vt & VT_BYREF) != 0 {
            return Err(HRESULT_ERROR_INVALID_DATA);
        }
        if (vt & VT_ARRAY) != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }
        if (vt & VT_VECTOR) != 0 {
            let base = vt & !VT_VECTOR;
            if matches!(base, VT_EMPTY | VT_NULL | VT_BLOB | VT_BLOB_OBJECT) {
                return Err(HRESULT_ERROR_INVALID_DATA);
            }
            let elem_sz = Self::elem_variant_size(base)?;
            let count = self.take_u32()?;
            let arr_bytes = count
                .checked_mul(elem_sz)
                .ok_or(HRESULT_ERROR_INVALID_DATA)?;
            if (arr_bytes as usize) > MAX_PROP_BYTES {
                return Err(HRESULT_ERROR_INVALID_DATA);
            }
            self.add_aux(arr_bytes)?;
            match base {
                VT_LPSTR => {
                    for _ in 0..count {
                        self.measure_lpstr()?;
                        self.align4()?;
                    }
                }
                VT_LPWSTR => {
                    for _ in 0..count {
                        self.measure_lpwstr()?;
                        self.align4()?;
                    }
                }
                VT_BSTR => {
                    for _ in 0..count {
                        self.measure_bstr()?;
                        self.align4()?;
                    }
                }
                VT_CF => {
                    for _ in 0..count {
                        self.measure_cf_payload()?;
                        self.align4()?;
                    }
                }
                VT_VARIANT => {
                    for _ in 0..count {
                        self.measure_value(depth + 1)?;
                        self.align4()?;
                    }
                }
                _ => {
                    let w = Self::serialized_scalar_width(base)?;
                    let total = (count as usize)
                        .checked_mul(w)
                        .ok_or(HRESULT_ERROR_INVALID_DATA)?;
                    let _ = self.take(total)?;
                }
            }
            return Ok(());
        }

        match vt {
            VT_EMPTY | VT_NULL => Ok(()),
            VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_BOOL | VT_I4 | VT_UI4 | VT_R4 | VT_ERROR
            | VT_INT | VT_UINT | VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 | VT_FILETIME
            | VT_DECIMAL => {
                let w = Self::serialized_scalar_width(vt)?;
                let _ = self.take(w)?;
                Ok(())
            }
            VT_CLSID => {
                // Retail 0x293fb: top-level VT_CLSID allocates 16-byte GUID buffer.
                self.add_aux(16)?;
                let _ = self.take(16)?;
                Ok(())
            }
            VT_BLOB | VT_BLOB_OBJECT => {
                let cb = self.take_u32()?;
                if (cb as usize) > MAX_PROP_BYTES {
                    return Err(HRESULT_ERROR_INVALID_DATA);
                }
                let _ = self.take(cb as usize)?;
                self.add_aux(cb)?;
                Ok(())
            }
            VT_CF => {
                // Retail 0x29419: top-level VT_CF allocates 16-byte CLIPDATA struct + payload.
                self.add_aux(16)?;
                self.measure_cf_payload()?;
                Ok(())
            }
            VT_LPSTR => self.measure_lpstr(),
            VT_LPWSTR => self.measure_lpwstr(),
            VT_BSTR => self.measure_bstr(),
            66 | 67 | 68 | 69 | 73 => Err(STATUS_NOT_SUPPORTED),
            _ => Err(HRESULT_ERROR_INVALID_DATA),
        }
    }
}

unsafe fn measure_property_length(
    pprop: *const u8,
    cb_prop: u32,
    code_page: u16,
) -> Result<u32, u32> {
    if pprop.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // Retail 0x283d2..0x283f4: cb_prop must be >= 4 and 4-byte aligned.
    if cb_prop < 4 || (cb_prop & 3) != 0 {
        return Err(HRESULT_ERROR_INVALID_DATA);
    }
    let len = cb_prop as usize;
    if len > MAX_PROP_BYTES {
        return Err(HRESULT_ERROR_INVALID_DATA);
    }
    if !readable(pprop, len) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut snapshot = vec![0u8; len];
    copy_nonoverlapping(pprop, snapshot.as_mut_ptr(), len);
    let mut m = PropMeasure {
        buf: &snapshot,
        pos: 0,
        code_page,
        aux_bytes: 0,
    };
    m.measure_value(0)?;
    Ok(m.aux_bytes)
}

/// Ordinal `#6` (`coml2.dll` RVA `0x4d6d0`): `StgPropertyLengthAsVariant`.
///
/// Examines a `SERIALIZEDPROPERTYVALUE` buffer of `cb_prop` bytes and returns
/// the 8-byte-aligned auxiliary memory size needed to deserialize it into a
/// `PROPVARIANT` (excluding the 24-byte `PROPVARIANT` header itself). Raises
/// an NTSTATUS/HRESULT exception on invalid or truncated input, matching
/// retail `0x4d70c` (`RtlRaiseStatus`).
pub unsafe extern "win64" fn StgPropertyLengthAsVariant(
    pprop: *const u8,
    cb_prop: u32,
    code_page: u16,
    _b_reserved: u8,
) -> u32 {
    match measure_property_length(pprop, cb_prop, code_page) {
        Ok(cb) => cb,
        Err(code) => {
            raise_export_exception(
                StgPropertyLengthAsVariant as *const () as usize,
                "coml2.dll",
                "StgPropertyLengthAsVariant",
                code,
                &[],
            );
            0
        }
    }
}

// ===========================================================================
// Ordinal #7: StgOpenStorageOnHandle (RVA 0x4cf50 -> 0x4caa8 -> 0x4c934)
// ===========================================================================

struct HandleLockBytesInner {
    file: Mutex<usize>,
    grf_mode: u32,
}

impl Drop for HandleLockBytesInner {
    fn drop(&mut self) {
        let h = *self.file.lock().unwrap_or_else(|e| e.into_inner());
        if h != 0 && h != INVALID_HANDLE {
            unsafe {
                let _ = CloseHandle(h as HANDLE);
            }
        }
    }
}

type PHandleLockBytes = *mut ComObj<HandleLockBytesInner>;

unsafe extern "win64" fn hlb_qi(
    this: PHandleLockBytes,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ILockBytes])
}

unsafe extern "win64" fn hlb_read_at(
    this: PHandleLockBytes,
    ul_offset: u64,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() {
        if !writable(pcb_read.cast(), 4) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_read.write_unaligned(0);
    }
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if cb == 0 {
        return S_OK;
    }
    if !writable(pv, cb as usize) {
        return STG_E_INVALIDPOINTER;
    }
    let Ok(off_i64) = i64::try_from(ul_offset) else {
        return STG_E_SEEKERROR;
    };
    let inner = ComObj::inner(this);
    let handle_guard = inner.file.lock().unwrap_or_else(|e| e.into_inner());
    let h = *handle_guard as HANDLE;
    let mut new_pos = 0i64;
    if SetFilePointerEx(h, off_i64, &mut new_pos, FILE_BEGIN) == FALSE {
        return win32_to_stg_hr(last_error());
    }
    let mut scratch = vec![0u8; cb as usize];
    let mut total = 0u32;
    while total < cb {
        let mut chunk_read = 0u32;
        if ReadFile(
            h,
            scratch.as_mut_ptr().add(total as usize).cast(),
            cb - total,
            &mut chunk_read,
            null_mut(),
        ) == FALSE
        {
            return win32_to_stg_hr(last_error());
        }
        if chunk_read == 0 {
            break;
        }
        total += chunk_read;
    }
    if total > 0 {
        copy_nonoverlapping(scratch.as_ptr(), pv, total as usize);
    }
    if !pcb_read.is_null() {
        pcb_read.write_unaligned(total);
    }
    S_OK
}

unsafe extern "win64" fn hlb_write_at(
    this: PHandleLockBytes,
    ul_offset: u64,
    pv: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        if !writable(pcb_written.cast(), 4) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_written.write_unaligned(0);
    }
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if cb == 0 {
        return S_OK;
    }
    if !readable(pv, cb as usize) {
        return STG_E_INVALIDPOINTER;
    }
    let Ok(off_i64) = i64::try_from(ul_offset) else {
        return STG_E_SEEKERROR;
    };
    let mut scratch = vec![0u8; cb as usize];
    copy_nonoverlapping(pv, scratch.as_mut_ptr(), cb as usize);
    let inner = ComObj::inner(this);
    let handle_guard = inner.file.lock().unwrap_or_else(|e| e.into_inner());
    let h = *handle_guard as HANDLE;
    let mut new_pos = 0i64;
    if SetFilePointerEx(h, off_i64, &mut new_pos, FILE_BEGIN) == FALSE {
        return win32_to_stg_hr(last_error());
    }
    let mut total = 0u32;
    while total < cb {
        let mut chunk_written = 0u32;
        if WriteFile(
            h,
            scratch.as_ptr().add(total as usize).cast(),
            cb - total,
            &mut chunk_written,
            null_mut(),
        ) == FALSE
        {
            return win32_to_stg_hr(last_error());
        }
        if chunk_written == 0 {
            return STG_E_WRITEFAULT;
        }
        total += chunk_written;
    }
    if !pcb_written.is_null() {
        pcb_written.write_unaligned(total);
    }
    S_OK
}

unsafe extern "win64" fn hlb_flush(this: PHandleLockBytes) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let handle_guard = inner.file.lock().unwrap_or_else(|e| e.into_inner());
    let h = *handle_guard as HANDLE;
    if FlushFileBuffers(h) == FALSE {
        win32_to_stg_hr(last_error())
    } else {
        S_OK
    }
}

unsafe extern "win64" fn hlb_set_size(this: PHandleLockBytes, cb: u64) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let Ok(size_i64) = i64::try_from(cb) else {
        return STG_E_MEDIUMFULL;
    };
    let inner = ComObj::inner(this);
    let handle_guard = inner.file.lock().unwrap_or_else(|e| e.into_inner());
    let h = *handle_guard as HANDLE;
    let mut new_pos = 0i64;
    if SetFilePointerEx(h, size_i64, &mut new_pos, FILE_BEGIN) == FALSE {
        return win32_to_stg_hr(last_error());
    }
    if SetEndOfFile(h) == FALSE {
        win32_to_stg_hr(last_error())
    } else {
        S_OK
    }
}

unsafe extern "win64" fn hlb_lock_region(
    this: PHandleLockBytes,
    _lib_offset: u64,
    _cb: u64,
    _dw_lock_type: u32,
) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    S_OK
}

unsafe extern "win64" fn hlb_unlock_region(
    this: PHandleLockBytes,
    _lib_offset: u64,
    _cb: u64,
    _dw_lock_type: u32,
) -> HRESULT {
    if this.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    S_OK
}

unsafe extern "win64" fn hlb_stat(
    this: PHandleLockBytes,
    pstatstg: *mut STATSTG,
    grf_stat_flag: u32,
) -> HRESULT {
    if this.is_null() || !writable(pstatstg.cast(), std::mem::size_of::<STATSTG>()) {
        return STG_E_INVALIDPOINTER;
    }
    if grf_stat_flag != STATFLAG_DEFAULT && grf_stat_flag != STATFLAG_NONAME {
        return STG_E_INVALIDFLAG;
    }
    let inner = ComObj::inner(this);
    let handle_guard = inner.file.lock().unwrap_or_else(|e| e.into_inner());
    let h = *handle_guard as HANDLE;
    let mut size = 0i64;
    if GetFileSizeEx(h, &mut size) == FALSE {
        return win32_to_stg_hr(last_error());
    }
    let mut info = [0u8; 52];
    let (ctime, atime, mtime) = if GetFileInformationByHandle(h, info.as_mut_ptr()) != FALSE {
        let c = u64::from_le_bytes(info[4..12].try_into().unwrap());
        let a = u64::from_le_bytes(info[12..20].try_into().unwrap());
        let m = u64::from_le_bytes(info[20..28].try_into().unwrap());
        (
            FILETIME::from_u64(c),
            FILETIME::from_u64(a),
            FILETIME::from_u64(m),
        )
    } else {
        (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        )
    };
    let stat = STATSTG {
        pwcs_name: null_mut(),
        ty: STGTY_LOCKBYTES,
        _pad0: 0,
        cb_size: size.max(0) as u64,
        mtime,
        ctime,
        atime,
        grf_mode: inner.grf_mode,
        grf_locks_supported: 0,
        clsid: Guid::ZERO,
        grf_state_bits: 0,
        reserved: 0,
    };
    pstatstg.write_unaligned(stat);
    S_OK
}

fn handle_lockbytes_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            hlb_qi as *const () as usize,
            com_add_ref::<HandleLockBytesInner> as *const () as usize,
            com_release::<HandleLockBytesInner> as *const () as usize,
            hlb_read_at as *const () as usize,
            hlb_write_at as *const () as usize,
            hlb_flush as *const () as usize,
            hlb_set_size as *const () as usize,
            hlb_lock_region as *const () as usize,
            hlb_unlock_region as *const () as usize,
            hlb_stat as *const () as usize,
        ]
    })
}

/// Validates `grfMode` per `coml2.dll` `0x164e0` (`VerifyPerms`).
fn validate_open_handle_mode(grf_mode: u32) -> HRESULT {
    let access = grf_mode & 0x3;
    if access == 3 {
        return STG_E_INVALIDFLAG;
    }
    let share = grf_mode & 0x70;
    if share > 0x40 {
        return STG_E_INVALIDFLAG;
    }
    if (grf_mode & 0xF388_EF8C) != 0 {
        return STG_E_INVALIDFLAG;
    }
    // Retail 0x1650f: STGM_CREATE (0x1000) and STGM_CONVERT (0x20000) cannot be combined.
    if (grf_mode & 0x2_1000) == 0x2_1000 {
        return STG_E_INVALIDFLAG;
    }
    S_OK
}

/// Ordinal `#7` (`coml2.dll` RVA `0x4cf50` -> `0x4caa8`): `StgOpenStorageOnHandle`.
///
/// Duplicates `h_stream` with `DUPLICATE_SAME_ACCESS`, verifies the compound
/// file header at offset 0, opens an `IStorage` backed by the duplicated
/// handle via `StgOpenStorageOnILockBytes`, and queries for `riid` (e.g.
/// `IID_IStorage`, `IID_IPropertySetStorage`, `IID_IUnknown`).
///
/// Limitation: NTFS alternate-stream property-set storage (`CNtfsStorage` on
/// non-CFB files or directories) is not supported on non-NTFS hosts and returns
/// `STG_E_INVALIDHEADER` honestly.
pub unsafe extern "win64" fn StgOpenStorageOnHandle(
    h_stream: HANDLE,
    grf_mode: u32,
    _reserved1: *mut c_void,
    _reserved2: *mut c_void,
    riid: *const Guid,
    pp_object_open: *mut *mut c_void,
) -> HRESULT {
    if !writable(pp_object_open.cast(), std::mem::size_of::<*mut c_void>()) {
        return STG_E_INVALIDPOINTER;
    }
    pp_object_open.write_unaligned(null_mut());
    if !readable(riid.cast(), 16) {
        return STG_E_INVALIDPOINTER;
    }
    let iid = riid.read_unaligned();

    let mode_hr = validate_open_handle_mode(grf_mode);
    if mode_hr < 0 {
        return mode_hr;
    }

    let cur = GetCurrentProcess();
    let mut dup: HANDLE = INVALID_HANDLE as HANDLE;
    if DuplicateHandle(
        cur,
        h_stream,
        cur,
        &mut dup,
        0,
        FALSE,
        DUPLICATE_SAME_ACCESS,
    ) == FALSE
    {
        return hresult_from_win32(last_error());
    }

    // Probe compound file magic at offset 0 (matching retail 0x324f4).
    let mut new_pos = 0i64;
    if SetFilePointerEx(dup, 0, &mut new_pos, FILE_BEGIN) == FALSE {
        let hr = hresult_from_win32(last_error());
        let _ = CloseHandle(dup);
        return hr;
    }
    let mut sig = [0u8; 8];
    let mut cb_read = 0u32;
    if ReadFile(dup, sig.as_mut_ptr().cast(), 8, &mut cb_read, null_mut()) == FALSE {
        let hr = hresult_from_win32(last_error());
        let _ = CloseHandle(dup);
        return hr;
    }
    if cb_read < 8 || sig != STORAGE_MAGIC {
        let _ = CloseHandle(dup);
        return STG_E_INVALIDHEADER;
    }

    let lkbyt = ComObj::new(
        handle_lockbytes_vtbl(),
        HandleLockBytesInner {
            file: Mutex::new(dup as usize),
            grf_mode,
        },
    ) as *mut c_void;

    let mut stg: *mut c_void = null_mut();
    let hr = StgOpenStorageOnILockBytes(lkbyt, null_mut(), grf_mode, null(), 0, &mut stg);
    com_call_release(lkbyt);
    if hr == STG_E_FILEALREADYEXISTS {
        return STG_E_INVALIDHEADER;
    }
    if hr < 0 {
        return hr;
    }

    let mut out_obj: *mut c_void = null_mut();
    let qhr = com_call_qi(stg, &iid, &mut out_obj);
    com_call_release(stg);
    if qhr < 0 {
        return qhr;
    }
    pp_object_open.write_unaligned(out_obj);
    S_OK
}

// ===========================================================================
// Ordinal #8: StgPropVariantChangeType (RVA 0x4fd10)
// ===========================================================================

/// Exact OleAut VARTYPE classification verified at `coml2.dll` `0x4d890`.
fn is_oleaut_type(vt: u16) -> bool {
    let base = vt & 0x9FFF;
    matches!(
        base,
        VT_EMPTY
            | VT_NULL
            | VT_I2
            | VT_I4
            | VT_R4
            | VT_R8
            | VT_CY
            | VT_DATE
            | VT_BSTR
            | VT_DISPATCH
            | VT_ERROR
            | VT_BOOL
            | VT_VARIANT
            | VT_UNKNOWN
            | VT_DECIMAL
            | VT_I1
            | VT_UI1
            | VT_UI2
            | VT_UI4
            | VT_INT
            | VT_UINT
            | VT_RECORD
    )
}

/// Dereferences a `VT_BYREF` source `PROPVARIANT` per `coml2.dll` `0x4e8dc`.
unsafe fn deref_byref_propvar(src: &[u8; 24]) -> Result<[u8; 24], HRESULT> {
    let raw_vt = u16::from_le_bytes([src[0], src[1]]);
    let base = raw_vt & !VT_BYREF;
    let ptr = usize::from_le_bytes(src[8..16].try_into().unwrap()) as *const u8;
    let mut out = [0u8; 24];
    out[0..2].copy_from_slice(&base.to_le_bytes());

    match base {
        VT_I1 | VT_UI1 => {
            if !readable(ptr, 1) {
                return Err(E_INVALIDARG);
            }
            out[8] = ptr.read_unaligned();
            Ok(out)
        }
        VT_I2 | VT_UI2 | VT_BOOL => {
            if !readable(ptr, 2) {
                return Err(E_INVALIDARG);
            }
            copy_nonoverlapping(ptr, out.as_mut_ptr().add(8), 2);
            Ok(out)
        }
        VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => {
            if !readable(ptr, 4) {
                return Err(E_INVALIDARG);
            }
            copy_nonoverlapping(ptr, out.as_mut_ptr().add(8), 4);
            Ok(out)
        }
        VT_R8 | VT_CY | VT_DATE | VT_BSTR | VT_DISPATCH | VT_UNKNOWN => {
            if !readable(ptr, 8) {
                return Err(E_INVALIDARG);
            }
            copy_nonoverlapping(ptr, out.as_mut_ptr().add(8), 8);
            Ok(out)
        }
        VT_DECIMAL => {
            if !readable(ptr, 16) {
                return Err(E_INVALIDARG);
            }
            copy_nonoverlapping(ptr, out.as_mut_ptr(), 16);
            out[0..2].copy_from_slice(&VT_DECIMAL.to_le_bytes());
            Ok(out)
        }
        _ => Err(DISP_E_TYPEMISMATCH),
    }
}

unsafe fn read_bounded_ansi(ptr: *const u8) -> Result<Vec<u8>, HRESULT> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for i in 0..MAX_STR_BYTES {
        let p = ptr.wrapping_add(i);
        if !readable(p, 1) {
            return Err(E_INVALIDARG);
        }
        let b = p.read_unaligned();
        if b == 0 {
            return Ok(out);
        }
        out.push(b);
    }
    Err(E_INVALIDARG)
}

unsafe fn read_bounded_wide_units(ptr: *const u16) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let max_u16 = MAX_STR_BYTES / 2;
    for i in 0..max_u16 {
        let p = ptr.cast::<u8>().wrapping_add(i * 2);
        if !readable(p, 2) {
            return Err(E_INVALIDARG);
        }
        let u = p.cast::<u16>().read_unaligned();
        if u == 0 {
            return Ok(out);
        }
        out.push(u);
    }
    Err(E_INVALIDARG)
}

unsafe fn alloc_cotask_ansi_from_bytes(bytes: &[u8]) -> Result<*mut u8, HRESULT> {
    let mem = ole32::CoTaskMemAlloc(bytes.len() + 1) as *mut u8;
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !bytes.is_empty() {
        copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    }
    mem.add(bytes.len()).write_unaligned(0);
    Ok(mem)
}

unsafe fn alloc_cotask_wide_from_units(units: &[u16]) -> Result<*mut u16, HRESULT> {
    let mem = ole32::CoTaskMemAlloc((units.len() + 1) * 2) as *mut u16;
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (i, &u) in units.iter().enumerate() {
        mem.add(i).write_unaligned(u);
    }
    mem.add(units.len()).write_unaligned(0);
    Ok(mem)
}

unsafe fn ansi_to_wide_units(bytes: &[u8]) -> Result<Vec<u16>, HRESULT> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let n = i32::try_from(bytes.len()).map_err(|_| E_INVALIDARG)?;
    let cp = GetACP();
    let count = MultiByteToWideChar(cp, 0, bytes.as_ptr(), n, null_mut(), 0);
    if count <= 0 {
        return Err(E_FAIL);
    }
    let mut units = vec![0u16; count as usize];
    if MultiByteToWideChar(cp, 0, bytes.as_ptr(), n, units.as_mut_ptr(), count) != count {
        return Err(E_FAIL);
    }
    Ok(units)
}

unsafe fn wide_units_to_ansi(units: &[u16]) -> Result<Vec<u8>, HRESULT> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let n = i32::try_from(units.len()).map_err(|_| E_INVALIDARG)?;
    let cp = GetACP();
    let count = WideCharToMultiByte(cp, 0, units.as_ptr(), n, null_mut(), 0, null(), null_mut());
    if count <= 0 {
        return Err(E_FAIL);
    }
    let mut bytes = vec![0u8; count as usize];
    if WideCharToMultiByte(
        cp,
        0,
        units.as_ptr(),
        n,
        bytes.as_mut_ptr(),
        count,
        null(),
        null_mut(),
    ) != count
    {
        return Err(E_FAIL);
    }
    Ok(bytes)
}

fn format_guid_braced(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7],
    )
}

unsafe fn make_byte_safearray(data: &[u8]) -> Result<*mut u8, HRESULT> {
    let cb = u32::try_from(data.len()).map_err(|_| E_OUTOFMEMORY)?;
    let psa = oleaut32::SafeArrayCreateVector(VT_UI1, 0, cb);
    if psa.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !data.is_empty() {
        let mut raw_ptr: *mut c_void = null_mut();
        let hr = oleaut32::SafeArrayAccessData(psa, &mut raw_ptr);
        if hr < 0 {
            let _ = oleaut32::SafeArrayDestroy(psa);
            return Err(hr);
        }
        if !raw_ptr.is_null() {
            copy_nonoverlapping(data.as_ptr(), raw_ptr.cast(), data.len());
        }
        let _ = oleaut32::SafeArrayUnaccessData(psa);
    }
    Ok(psa)
}

unsafe fn convert_non_oleaut_propvar(src: &[u8; 24], dst_vt: u16) -> Result<[u8; 24], HRESULT> {
    let src_vt = u16::from_le_bytes([src[0], src[1]]);
    let mut out = [0u8; 24];

    // Retail 0x4ecc8: VT_CLSID -> VT_BSTR / VT_LPSTR / VT_LPWSTR.
    if src_vt == VT_CLSID {
        let pguid = usize::from_le_bytes(src[8..16].try_into().unwrap()) as *const u8;
        if !readable(pguid, 16) {
            return Err(E_INVALIDARG);
        }
        let g = pguid.cast::<Guid>().read_unaligned();
        let text = format_guid_braced(&g);
        match dst_vt {
            VT_BSTR => {
                let units: Vec<u16> = text.encode_utf16().collect();
                let bstr = oleaut32::SysAllocStringLen(units.as_ptr(), units.len() as u32);
                if bstr.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                out[0..2].copy_from_slice(&VT_BSTR.to_le_bytes());
                out[8..16].copy_from_slice(&(bstr as usize).to_le_bytes());
                return Ok(out);
            }
            VT_LPWSTR => {
                let units: Vec<u16> = text.encode_utf16().collect();
                let wstr = alloc_cotask_wide_from_units(&units)?;
                out[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
                out[8..16].copy_from_slice(&(wstr as usize).to_le_bytes());
                return Ok(out);
            }
            VT_LPSTR => {
                let astr = alloc_cotask_ansi_from_bytes(text.as_bytes())?;
                out[0..2].copy_from_slice(&VT_LPSTR.to_le_bytes());
                out[8..16].copy_from_slice(&(astr as usize).to_le_bytes());
                return Ok(out);
            }
            _ => return Err(DISP_E_TYPEMISMATCH),
        }
    }

    // Retail 0x4ecf0: VT_CF -> VT_ARRAY | VT_UI1.
    if src_vt == VT_CF {
        if dst_vt != (VT_ARRAY | VT_UI1) {
            return Err(DISP_E_TYPEMISMATCH);
        }
        let pclip = usize::from_le_bytes(src[8..16].try_into().unwrap()) as *const u8;
        if !readable(pclip, 16) {
            return Err(E_INVALIDARG);
        }
        let cb_size = pclip.cast::<u32>().read_unaligned();
        if cb_size < 4 || (cb_size as usize) > MAX_PROP_BYTES {
            return Err(E_INVALIDARG);
        }
        let ul_clip_fmt = pclip.add(4).cast::<u32>().read_unaligned();
        let data_ptr = pclip.add(8).cast::<usize>().read_unaligned() as *const u8;
        let payload_len = (cb_size - 4) as usize;
        if payload_len > 0 && !readable(data_ptr, payload_len) {
            return Err(E_INVALIDARG);
        }
        let mut flat = Vec::with_capacity(cb_size as usize);
        flat.extend_from_slice(&ul_clip_fmt.to_le_bytes());
        if payload_len > 0 {
            let start = flat.len();
            flat.resize(start + payload_len, 0);
            copy_nonoverlapping(data_ptr, flat.as_mut_ptr().add(start), payload_len);
        }
        let psa = make_byte_safearray(&flat)?;
        out[0..2].copy_from_slice(&(VT_ARRAY | VT_UI1).to_le_bytes());
        out[8..16].copy_from_slice(&(psa as usize).to_le_bytes());
        return Ok(out);
    }

    // Retail 0x4ed12: VT_BLOB / VT_BLOB_OBJECT -> VT_ARRAY | VT_UI1 or VT_VECTOR | VT_UI1.
    if matches!(src_vt, VT_BLOB | VT_BLOB_OBJECT) {
        let cb = u32::from_le_bytes(src[8..12].try_into().unwrap()) as usize;
        let pdata = usize::from_le_bytes(src[16..24].try_into().unwrap()) as *const u8;
        if cb > MAX_PROP_BYTES || (cb > 0 && !readable(pdata, cb)) {
            return Err(E_INVALIDARG);
        }
        let mut bytes = vec![0u8; cb];
        if cb > 0 {
            copy_nonoverlapping(pdata, bytes.as_mut_ptr(), cb);
        }
        match dst_vt {
            v if v == (VT_ARRAY | VT_UI1) => {
                let psa = make_byte_safearray(&bytes)?;
                out[0..2].copy_from_slice(&(VT_ARRAY | VT_UI1).to_le_bytes());
                out[8..16].copy_from_slice(&(psa as usize).to_le_bytes());
                return Ok(out);
            }
            v if v == (VT_VECTOR | VT_UI1) => {
                let mem = if cb > 0 {
                    let m = ole32::CoTaskMemAlloc(cb) as *mut u8;
                    if m.is_null() {
                        return Err(E_OUTOFMEMORY);
                    }
                    copy_nonoverlapping(bytes.as_ptr(), m, cb);
                    m
                } else {
                    null_mut()
                };
                out[0..2].copy_from_slice(&(VT_VECTOR | VT_UI1).to_le_bytes());
                out[8..12].copy_from_slice(&(cb as u32).to_le_bytes());
                out[16..24].copy_from_slice(&(mem as usize).to_le_bytes());
                return Ok(out);
            }
            _ => return Err(DISP_E_TYPEMISMATCH),
        }
    }

    // String-to-string conversions (VT_LPSTR / VT_LPWSTR / VT_BSTR) handled directly.
    if matches!(src_vt, VT_LPSTR | VT_LPWSTR | VT_BSTR)
        && matches!(dst_vt, VT_LPSTR | VT_LPWSTR | VT_BSTR)
    {
        let p = usize::from_le_bytes(src[8..16].try_into().unwrap());
        let units = match src_vt {
            VT_LPSTR => {
                let bytes = read_bounded_ansi(p as *const u8)?;
                ansi_to_wide_units(&bytes)?
            }
            VT_LPWSTR | VT_BSTR => read_bounded_wide_units(p as *const u16)?,
            _ => unreachable!(),
        };
        match dst_vt {
            VT_LPSTR => {
                let bytes = wide_units_to_ansi(&units)?;
                let astr = alloc_cotask_ansi_from_bytes(&bytes)?;
                out[0..2].copy_from_slice(&VT_LPSTR.to_le_bytes());
                out[8..16].copy_from_slice(&(astr as usize).to_le_bytes());
            }
            VT_LPWSTR => {
                let wstr = alloc_cotask_wide_from_units(&units)?;
                out[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
                out[8..16].copy_from_slice(&(wstr as usize).to_le_bytes());
            }
            VT_BSTR => {
                let bstr = oleaut32::SysAllocStringLen(units.as_ptr(), units.len() as u32);
                if bstr.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                out[0..2].copy_from_slice(&VT_BSTR.to_le_bytes());
                out[8..16].copy_from_slice(&(bstr as usize).to_le_bytes());
            }
            _ => unreachable!(),
        }
        return Ok(out);
    }

    // Retail 0x4deac: VT_EMPTY -> zero-initialized PROPVARIANT scalar or empty string.
    if src_vt == VT_EMPTY {
        match dst_vt {
            VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_I4 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT
            | VT_UINT | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_BOOL | VT_FILETIME | VT_DECIMAL => {
                out[0..2].copy_from_slice(&dst_vt.to_le_bytes());
                return Ok(out);
            }
            VT_LPSTR => {
                let astr = alloc_cotask_ansi_from_bytes(&[])?;
                out[0..2].copy_from_slice(&VT_LPSTR.to_le_bytes());
                out[8..16].copy_from_slice(&(astr as usize).to_le_bytes());
                return Ok(out);
            }
            VT_LPWSTR => {
                let wstr = alloc_cotask_wide_from_units(&[])?;
                out[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
                out[8..16].copy_from_slice(&(wstr as usize).to_le_bytes());
                return Ok(out);
            }
            VT_BSTR => {
                let bstr = oleaut32::SysAllocStringLen([0u16].as_ptr(), 0);
                if bstr.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                out[0..2].copy_from_slice(&VT_BSTR.to_le_bytes());
                out[8..16].copy_from_slice(&(bstr as usize).to_le_bytes());
                return Ok(out);
            }
            _ => {}
        }
    }

    // Delegate remaining PROPVARIANT conversions (VT_I8/UI8, VT_FILETIME,
    // VT_LPSTR/LPWSTR <-> numerics/dates/CLSID, VT_VECTOR, etc.) to propsys.
    let hr = propsys::PropVariantChangeType(out.as_mut_ptr(), src.as_ptr(), 0, dst_vt);
    if hr < 0 {
        let _ = ole32::PropVariantClear(out.as_mut_ptr());
        return Err(if hr == E_INVALIDARG {
            DISP_E_TYPEMISMATCH
        } else {
            hr
        });
    }
    Ok(out)
}

/// Ordinal `#8` (`coml2.dll` RVA `0x4fd10`): `StgPropVariantChangeType`.
///
/// Verified 5-argument Win64 signature:
/// `(PROPVARIANT *pvarDest, const PROPVARIANT *pvarSrc, LCID lcid, USHORT wFlags, VARTYPE vt) -> HRESULT`.
///
/// Routes same-type conversions to `PropVariantCopy`, OleAut pairs to
/// `oleaut32::VariantChangeTypeEx`, and `PROPVARIANT`-specific types (`VT_I8`,
/// `VT_UI8`, `VT_LPSTR`, `VT_LPWSTR`, `VT_FILETIME`, `VT_CLSID`, `VT_BLOB`,
/// `VT_CF`, `VT_VECTOR`, and `VT_BYREF` sources) through verified guest-local
/// conversion logic. Safe when `pvar_dest == pvar_src` and on unaligned buffers.
pub unsafe extern "win64" fn StgPropVariantChangeType(
    pvar_dest: *mut u8,
    pvar_src: *const u8,
    lcid: u32,
    w_flags: u16,
    vt: u16,
) -> HRESULT {
    if !writable(pvar_dest, 24) || !readable(pvar_src, 24) {
        return E_INVALIDARG;
    }

    let mut src_copy = [0u8; 24];
    copy_nonoverlapping(pvar_src, src_copy.as_mut_ptr(), 24);
    if vt & VT_BYREF != 0 {
        return DISP_E_TYPEMISMATCH;
    }
    if u16::from_le_bytes([src_copy[0], src_copy[1]]) & VT_BYREF != 0 {
        src_copy = match deref_byref_propvar(&src_copy) {
            Ok(value) => value,
            Err(hr) => return hr,
        };
    }
    let src_vt = u16::from_le_bytes([src_copy[0], src_copy[1]]);
    // Do not pass arbitrary guest interface, vector, record or SAFEARRAY
    // pointers into the general-purpose OleAut copy/clear routines.
    let ptr = usize::from_le_bytes(src_copy[8..16].try_into().unwrap());
    match src_vt {
        VT_BSTR if ptr != 0 => {
            let Some(prefix) = ptr.checked_sub(4) else {
                return E_INVALIDARG;
            };
            if !readable(prefix as *const u8, 4) {
                return E_INVALIDARG;
            }
            let len = (prefix as *const u32).read_unaligned() as usize;
            if len > MAX_STR_BYTES
                || len % 2 != 0
                || !readable(ptr as *const u8, len + 2)
                || ((ptr + len) as *const u16).read_unaligned() != 0
            {
                return E_INVALIDARG;
            }
        }
        VT_LPSTR => {
            if read_bounded_ansi(ptr as *const u8).is_err() {
                return E_INVALIDARG;
            }
        }
        VT_LPWSTR => {
            if read_bounded_wide_units(ptr as *const u16).is_err() {
                return E_INVALIDARG;
            }
        }
        VT_CLSID => {
            if !readable(ptr as *const u8, 16) {
                return E_INVALIDARG;
            }
        }
        VT_CF | VT_BLOB | VT_BLOB_OBJECT if src_vt != vt => {}
        VT_EMPTY..=VT_BSTR | VT_ERROR | VT_BOOL | VT_DECIMAL | VT_I1..=VT_UINT | VT_FILETIME => {}
        _ => return DISP_E_TYPEMISMATCH,
    }

    // Retail 0x4fd4f..0x4fd61: identical VARTYPE copies directly.
    if src_vt == vt {
        if std::ptr::eq(pvar_dest, pvar_src) {
            return S_OK;
        }
        return ole32::PropVariantCopy(pvar_dest, src_copy.as_ptr());
    }

    // Retail 0x4fd66..0x4fd96: both OleAut types -> VariantChangeTypeEx(dest, src, lcid, wFlags, vt).
    if is_oleaut_type(src_vt) && is_oleaut_type(vt) {
        let mut aligned_dest = [0u8; 24];
        let hr = oleaut32::VariantChangeTypeEx(
            aligned_dest.as_mut_ptr(),
            src_copy.as_ptr(),
            lcid,
            w_flags,
            vt,
        );
        if hr >= 0 {
            if std::ptr::eq(pvar_dest, pvar_src) {
                let _ = ole32::PropVariantClear(pvar_dest);
            }
            copy_nonoverlapping(aligned_dest.as_ptr(), pvar_dest, 24);
        }
        return hr;
    }

    // Retail 0x4fd98..0x4fdf8: disallow VT_ARRAY source or VT_BYREF target on non-OleAut path.
    if (vt & VT_BYREF) != 0 {
        return DISP_E_TYPEMISMATCH;
    }
    if (src_vt & VT_ARRAY) != 0 {
        return DISP_E_TYPEMISMATCH;
    }
    if (vt & 0x0FFF) > 0x49 && vt != (VT_VECTOR | VT_VARIANT) {
        return DISP_E_BADVARTYPE;
    }

    let converted = match convert_non_oleaut_propvar(&src_copy, vt) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    if std::ptr::eq(pvar_dest, pvar_src) {
        let _ = ole32::PropVariantClear(pvar_dest);
    }
    copy_nonoverlapping(converted.as_ptr(), pvar_dest, 24);
    S_OK
}

// ===========================================================================
// Ordinal #11: DfGetClass (RVA 0x45af0)
// ===========================================================================

/// Validates the 512-byte MS-CFB header per `coml2.dll` `0x15dd0`
/// (`CMSFHeader::Validate`), returning `(sector_shift, first_dir_sector)`.
fn validate_cfb_header_for_class(hdr: &[u8; 512]) -> Result<(u16, u32), HRESULT> {
    if hdr[0..8] != STORAGE_MAGIC {
        return Err(STG_E_INVALIDHEADER);
    }
    let major_ver = u16::from_le_bytes([hdr[0x1A], hdr[0x1B]]);
    if !matches!(major_ver, 3 | 4) {
        return Err(STG_E_INVALIDHEADER);
    }
    let byte_order = u16::from_le_bytes([hdr[0x1C], hdr[0x1D]]);
    if byte_order != 0xFFFE {
        return Err(STG_E_INVALIDHEADER);
    }
    let sector_shift = u16::from_le_bytes([hdr[0x1E], hdr[0x1F]]);
    if !matches!((major_ver, sector_shift), (3, 9) | (4, 12)) {
        return Err(STG_E_INVALIDHEADER);
    }
    let mini_sector_shift = u16::from_le_bytes([hdr[0x20], hdr[0x21]]);
    if mini_sector_shift != 6 {
        return Err(STG_E_INVALIDHEADER);
    }
    let first_dir_sector = u32::from_le_bytes([hdr[0x30], hdr[0x31], hdr[0x32], hdr[0x33]]);
    if first_dir_sector >= CFB_DIFSECT {
        return Err(STG_E_DOCFILECORRUPT);
    }
    Ok((sector_shift, first_dir_sector))
}

/// Ordinal `#11` (`coml2.dll` RVA `0x45af0`): `DfGetClass`.
///
/// Reads the Root Storage `CLSID` directly from an open compound-file `HANDLE`
/// (supports both CFB v3 512-byte sectors and CFB v4 4096-byte sectors).
pub unsafe extern "win64" fn DfGetClass(h_file: HANDLE, pclsid: *mut Guid) -> HRESULT {
    if !writable(pclsid.cast(), 16) {
        return STG_E_INVALIDPOINTER;
    }
    if h_file.is_null() || h_file as usize == INVALID_HANDLE {
        return STG_E_INVALIDHANDLE;
    }

    let mut pos = 0i64;
    if SetFilePointerEx(h_file, 0, &mut pos, FILE_BEGIN) == FALSE {
        return win32_to_stg_hr(last_error());
    }

    let mut hdr = [0u8; 512];
    let mut cb_read = 0u32;
    if ReadFile(
        h_file,
        hdr.as_mut_ptr().cast(),
        512,
        &mut cb_read,
        null_mut(),
    ) == FALSE
    {
        return win32_to_stg_hr(last_error());
    }
    if cb_read != 512 {
        return STG_E_INVALIDHEADER;
    }

    let (sector_shift, first_dir_sector) = match validate_cfb_header_for_class(&hdr) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    // Retail 0x45c8e..0x45c90: dir_offset = (first_dir_sector + 1) << sector_shift.
    let Some(dir_offset_u64) = ((first_dir_sector as u64) + 1).checked_shl(sector_shift as u32)
    else {
        return STG_E_DOCFILECORRUPT;
    };
    let Ok(dir_offset) = i64::try_from(dir_offset_u64) else {
        return STG_E_DOCFILECORRUPT;
    };

    if SetFilePointerEx(h_file, dir_offset, &mut pos, FILE_BEGIN) == FALSE {
        return win32_to_stg_hr(last_error());
    }
    let mut entry = [0u8; 128];
    let mut entry_read = 0u32;
    if ReadFile(
        h_file,
        entry.as_mut_ptr().cast(),
        128,
        &mut entry_read,
        null_mut(),
    ) == FALSE
    {
        return win32_to_stg_hr(last_error());
    }
    if entry_read != 128 {
        return STG_E_READFAULT;
    }
    // Retail 0x45cc0: Root Storage entry must have Object Type == 5 (STGTY_ROOT).
    if entry[0x42] != 5 {
        return STG_E_DOCFILECORRUPT;
    }
    let clsid = Guid::from_bytes(entry[0x50..0x60].try_into().unwrap());
    write_guid(pclsid, clsid);
    S_OK
}

// ===========================================================================
// Ordinal #12: GetDocumentBitStg (RVA 0x5b920 -> 0x40154 -> 0x356d4)
// ===========================================================================

/// Ordinal `#12` (`coml2.dll` RVA `0x5b920`): `GetDocumentBitStg`.
///
/// Opens the `\x01Ole` stream in `pstg` with `STGM_SHARE_EXCLUSIVE`, seeks to
/// offset 4 (`dwFlags`), reads 4 bytes, and returns `S_OK` if bit `0x02`
/// (`OBJFLAGS_DOCUMENT`) is set or `S_FALSE` if clear. Propagates `OpenStream`
/// / `Seek` / `Read` failures (including `STG_E_FILENOTFOUND` when `\x01Ole`
/// is absent and `STG_E_READFAULT` when the stream is truncated).
pub unsafe extern "win64" fn GetDocumentBitStg(pstg: *mut c_void) -> HRESULT {
    if pstg.is_null() || combase::interface::method(pstg, 4).is_err() {
        return E_INVALIDARG;
    }
    let ole_name: [u16; 5] = [1, b'O' as u16, b'l' as u16, b'e' as u16, 0];
    let mut stream: *mut c_void = null_mut();
    let hr = com_call_slot_raw(
        pstg,
        4, // IStorage::OpenStream
        &[
            ole_name.as_ptr() as u64,
            0,
            STGM_SHARE_EXCLUSIVE as u64,
            0,
            &mut stream as *mut *mut c_void as u64,
        ],
    )
    .map(|v| v as HRESULT)
    .unwrap_or(E_FAIL);
    if hr < 0 {
        return hr;
    }
    if stream.is_null()
        || combase::interface::method(stream, 2).is_err()
        || combase::interface::method(stream, 3).is_err()
        || combase::interface::method(stream, 5).is_err()
    {
        if !stream.is_null() && combase::interface::method(stream, 2).is_ok() {
            com_call_release(stream);
        }
        return E_FAIL;
    }

    // Retail 0x401c0..0x401d4: IStream::Seek(4, STREAM_SEEK_SET, NULL).
    let seek_hr = com_call_slot(stream, 5, 4, STREAM_SEEK_SET as u64, 0);
    if combase::interface::method(stream, 2).is_err() {
        return E_FAIL;
    }
    if seek_hr < 0 || combase::interface::method(stream, 3).is_err() {
        com_call_release(stream);
        return if seek_hr < 0 { seek_hr } else { E_FAIL };
    }

    // Retail 0x401df..0x401eb -> 0x356d4 (StRead): read 4-byte dwFlags.
    let mut flags_buf = [0u8; 4];
    let mut cb_read = 0u32;
    let read_hr = com_call_slot(
        stream,
        3,
        flags_buf.as_mut_ptr() as u64,
        4,
        &mut cb_read as *mut u32 as u64,
    );
    if combase::interface::method(stream, 2).is_err() {
        return E_FAIL;
    }
    com_call_release(stream);
    if read_hr < 0 {
        return read_hr;
    }
    if cb_read != 4 {
        return STG_E_READFAULT;
    }
    let dw_flags = u32::from_le_bytes(flags_buf);
    if (dw_flags & OLE_DOCUMENT_BIT) != 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{CreateFileW, DeleteFileW};
    use crate::strings::to_wide_z;
    use std::sync::atomic::{AtomicU64, Ordering};

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ_WRITE: u32 = 0x3;
    const OPEN_EXISTING: u32 = 3;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const STGM_READ: u32 = 0;
    const STGM_SHARE_DENY_WRITE: u32 = 0x20;
    const STGM_SHARE_DENY_NONE: u32 = 0x40;

    fn unique_win_temp(tag: &str) -> String {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let win_path = format!("C:\\Windows\\Temp\\coml2_retail_{tag}_{pid}_{id}.stg");
        let host = resolve_storage_path(&win_path);
        if let Some(parent) = host.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        win_path
    }

    fn cleanup_win_path(win_path: &str) {
        let wide = to_wide_z(win_path);
        unsafe {
            let _ = DeleteFileW(wide.as_ptr());
        }
    }

    #[test]
    fn ordinal_exports_registered_and_noname_only() {
        let expected: [(u16, *const (), &str); 10] = [
            (
                1,
                StgOpenAsyncDocfileOnIFillLockBytes as *const (),
                "StgOpenAsyncDocfileOnIFillLockBytes",
            ),
            (
                2,
                StgGetIFillLockBytesOnILockBytes as *const (),
                "StgGetIFillLockBytesOnILockBytes",
            ),
            (
                3,
                StgGetIFillLockBytesOnFile as *const (),
                "StgGetIFillLockBytesOnFile",
            ),
            (
                4,
                StgConvertVariantToProperty as *const (),
                "StgConvertVariantToProperty",
            ),
            (
                5,
                StgConvertPropertyToVariant as *const (),
                "StgConvertPropertyToVariant",
            ),
            (
                6,
                StgPropertyLengthAsVariant as *const (),
                "StgPropertyLengthAsVariant",
            ),
            (
                7,
                StgOpenStorageOnHandle as *const (),
                "StgOpenStorageOnHandle",
            ),
            (
                8,
                StgPropVariantChangeType as *const (),
                "StgPropVariantChangeType",
            ),
            (11, DfGetClass as *const (), "DfGetClass"),
            (12, GetDocumentBitStg as *const (), "GetDocumentBitStg"),
        ];
        for (ord, func, sym_name) in expected {
            let resolved = crate::lookup_ordinal("coml2.dll", ord)
                .unwrap_or_else(|| panic!("coml2.dll!#{ord} missing"));
            assert_eq!(resolved, func, "ordinal #{ord} pointer mismatch");
            assert!(
                !crate::is_wine_stub(resolved),
                "coml2.dll!#{ord} must not be a wine stub"
            );
            assert!(
                crate::lookup("coml2.dll", sym_name).is_none(),
                "coml2.dll!{sym_name} must remain ordinal-only"
            );
        }
    }

    #[test]
    fn async_fill_lockbytes_roundtrip_on_ilockbytes_and_file() {
        let _drive = crate::path::tests::temp_mount(r"C:\Windows\Temp");
        unsafe {
            // Build a valid CFB in an HGLOBAL-backed ILockBytes.
            let mut src_lb: *mut c_void = null_mut();
            assert_eq!(
                CreateILockBytesOnHGlobal(null_mut(), TRUE, &mut src_lb),
                S_OK
            );
            let mut stg: *mut c_void = null_mut();
            assert_eq!(
                StgCreateDocfileOnILockBytes(
                    src_lb,
                    STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE,
                    0,
                    &mut stg,
                ),
                S_OK
            );
            let sname = to_wide_z("Payload");
            let mut stm: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg,
                    3,
                    &[
                        sname.as_ptr() as u64,
                        (STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE) as u64,
                        0,
                        0,
                        &mut stm as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let msg = b"async-docfile-data";
            let mut written = 0u32;
            assert_eq!(
                com_call_slot(
                    stm,
                    4,
                    msg.as_ptr() as u64,
                    msg.len() as u64,
                    &mut written as *mut u32 as u64,
                ),
                S_OK
            );
            assert_eq!(written as usize, msg.len());
            com_call_release(stm);
            assert_eq!(com_call_slot(stg, 9, 0, 0, 0), S_OK);
            com_call_release(stg);

            let cfb_bytes = read_all_lockbytes(src_lb).expect("read cfb");
            com_call_release(src_lb);

            // Ordinal #2 (StgGetIFillLockBytesOnILockBytes): FillAppend (slot 3) +
            // Terminate(FALSE) (slot 6), then read back via QI(IID_ILockBytes) and
            // StgOpenStorageOnILockBytes.
            let mut dst_lb: *mut c_void = null_mut();
            assert_eq!(
                CreateILockBytesOnHGlobal(null_mut(), TRUE, &mut dst_lb),
                S_OK
            );
            let mut flb: *mut c_void = null_mut();
            assert_eq!(StgGetIFillLockBytesOnILockBytes(dst_lb, &mut flb), S_OK);
            assert!(!flb.is_null());

            let mut filled = 0u32;
            assert_eq!(
                com_call_slot(
                    flb,
                    3, // IFillLockBytes::FillAppend
                    cfb_bytes.as_ptr() as u64,
                    cfb_bytes.len() as u64,
                    &mut filled as *mut u32 as u64,
                ),
                S_OK
            );
            assert_eq!(filled as usize, cfb_bytes.len());
            assert_eq!(com_call_slot(flb, 6, 0, 0, 0), S_OK); // IFillLockBytes::Terminate(FALSE)

            // Non-file IFillLockBytes is rejected by StgOpenAsyncDocfileOnIFillLockBytes (#1).
            let mut bad_async: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                StgOpenAsyncDocfileOnIFillLockBytes(
                    flb,
                    STGM_READ | STGM_SHARE_DENY_WRITE,
                    0,
                    &mut bad_async,
                ),
                E_INVALIDARG
            );
            assert!(bad_async.is_null());

            let mut lb_view: *mut c_void = null_mut();
            assert_eq!(com_call_qi(flb, &IID_ILockBytes, &mut lb_view), S_OK);
            let mut sync_stg: *mut c_void = null_mut();
            assert_eq!(
                StgOpenStorageOnILockBytes(
                    lb_view,
                    null_mut(),
                    STGM_READ | STGM_SHARE_EXCLUSIVE,
                    null(),
                    0,
                    &mut sync_stg,
                ),
                S_OK
            );
            let mut sync_stm: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    sync_stg,
                    4,
                    &[
                        sname.as_ptr() as u64,
                        0,
                        (STGM_READ | STGM_SHARE_EXCLUSIVE) as u64,
                        0,
                        &mut sync_stm as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut got = [0u8; 32];
            let mut nread = 0u32;
            assert_eq!(
                com_call_slot(
                    sync_stm,
                    3,
                    got.as_mut_ptr() as u64,
                    got.len() as u64,
                    &mut nread as *mut u32 as u64,
                ),
                S_FALSE // ISequentialStream::Read reached EOF before filling the buffer.
            );
            assert_eq!(&got[..nread as usize], msg);
            com_call_release(sync_stm);
            com_call_release(sync_stg);
            com_call_release(lb_view);
            com_call_release(flb);
            com_call_release(dst_lb);

            // Ordinal #3 (StgGetIFillLockBytesOnFile) + Ordinal #1 (StgOpenAsyncDocfileOnIFillLockBytes)
            // on an existing local temporary file.
            let win_path = unique_win_temp("fill");
            let wide_path = to_wide_z(&win_path);
            let h = CreateFileW(
                wide_path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ_WRITE,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h as usize, INVALID_HANDLE);
            let _ = CloseHandle(h);

            let mut flb_file: *mut c_void = null_mut();
            assert_eq!(
                StgGetIFillLockBytesOnFile(wide_path.as_ptr(), &mut flb_file),
                S_OK
            );
            assert!(!flb_file.is_null());

            let mut file_filled = 0u32;
            assert_eq!(
                com_call_slot(
                    flb_file,
                    3, // IFillLockBytes::FillAppend
                    cfb_bytes.as_ptr() as u64,
                    cfb_bytes.len() as u64,
                    &mut file_filled as *mut u32 as u64,
                ),
                S_OK
            );
            assert_eq!(file_filled as usize, cfb_bytes.len());
            assert_eq!(com_call_slot(flb_file, 6, 0, 0, 0), S_OK); // Terminate(FALSE)

            let mut async_stg: *mut c_void = null_mut();
            assert_eq!(
                StgOpenAsyncDocfileOnIFillLockBytes(
                    flb_file,
                    STGM_READ | STGM_SHARE_DENY_WRITE,
                    0,
                    &mut async_stg,
                ),
                S_OK
            );
            assert!(!async_stg.is_null());
            let mut read_stm: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    async_stg,
                    4,
                    &[
                        sname.as_ptr() as u64,
                        0,
                        (STGM_READ | STGM_SHARE_EXCLUSIVE) as u64,
                        0,
                        &mut read_stm as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            got.fill(0);
            nread = 0;
            assert_eq!(
                com_call_slot(
                    read_stm,
                    3,
                    got.as_mut_ptr() as u64,
                    got.len() as u64,
                    &mut nread as *mut u32 as u64,
                ),
                S_FALSE
            );
            assert_eq!(&got[..nread as usize], msg);
            com_call_release(read_stm);
            com_call_release(async_stg);
            com_call_release(flb_file);

            // UNC path is rejected honestly.
            let unc = to_wide_z("\\\\server\\share\\file.stg");
            let mut flb_bad: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                StgGetIFillLockBytesOnFile(unc.as_ptr(), &mut flb_bad),
                E_NOTIMPL
            );
            assert!(flb_bad.is_null());
            cleanup_win_path(&win_path);
        }
    }

    #[test]
    fn property_serialize_deserialize_and_length_as_variant() {
        unsafe {
            // VT_I4 -> 0 auxiliary bytes.
            let mut pv_i4 = [0u8; 24];
            pv_i4[0..2].copy_from_slice(&VT_I4.to_le_bytes());
            pv_i4[8..12].copy_from_slice(&42i32.to_le_bytes());
            let mut cb = 0u32;
            assert!(StgConvertVariantToProperty(
                pv_i4.as_ptr(),
                1200,
                null_mut(),
                &mut cb,
                0,
                0,
                null_mut(),
            )
            .is_null());
            assert_eq!(cb, 8);
            let mut buf_i4 = vec![0u8; cb as usize];
            assert_eq!(
                StgConvertVariantToProperty(
                    pv_i4.as_ptr(),
                    1200,
                    buf_i4.as_mut_ptr(),
                    &mut cb,
                    0,
                    0,
                    null_mut(),
                ),
                buf_i4.as_mut_ptr()
            );
            assert_eq!(StgPropertyLengthAsVariant(buf_i4.as_ptr(), cb, 1200, 0), 0);

            // VT_LPWSTR "hello" (6 u16 = 12 bytes -> align8(12) = 16).
            let wstr = to_wide_z("hello");
            let mut pv_wstr = [0u8; 24];
            pv_wstr[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
            pv_wstr[8..16].copy_from_slice(&(wstr.as_ptr() as usize).to_le_bytes());
            let mut cb_w = 0u32;
            assert!(StgConvertVariantToProperty(
                pv_wstr.as_ptr(),
                1200,
                null_mut(),
                &mut cb_w,
                0,
                0,
                null_mut(),
            )
            .is_null());
            let mut buf_w = vec![0u8; cb_w as usize];
            assert!(!StgConvertVariantToProperty(
                pv_wstr.as_ptr(),
                1200,
                buf_w.as_mut_ptr(),
                &mut cb_w,
                0,
                0,
                null_mut(),
            )
            .is_null());
            assert_eq!(
                StgPropertyLengthAsVariant(buf_w.as_ptr(), cb_w, 1200, 0),
                16
            );

            // VT_CLSID -> align8(16) = 16.
            let g = guid("11223344-5566-7788-99aa-bbccddeeff00");
            let mut pv_clsid = [0u8; 24];
            pv_clsid[0..2].copy_from_slice(&VT_CLSID.to_le_bytes());
            pv_clsid[8..16].copy_from_slice(&(&g as *const Guid as usize).to_le_bytes());
            let mut cb_g = 0u32;
            assert!(StgConvertVariantToProperty(
                pv_clsid.as_ptr(),
                1200,
                null_mut(),
                &mut cb_g,
                0,
                0,
                null_mut(),
            )
            .is_null());
            let mut buf_g = vec![0u8; cb_g as usize];
            assert!(!StgConvertVariantToProperty(
                pv_clsid.as_ptr(),
                1200,
                buf_g.as_mut_ptr(),
                &mut cb_g,
                0,
                0,
                null_mut(),
            )
            .is_null());
            assert_eq!(
                StgPropertyLengthAsVariant(buf_g.as_ptr(), cb_g, 1200, 0),
                16
            );

            // VT_BLOB (10 bytes -> align8(10) = 16).
            let blob_data = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10];
            let mut pv_blob = [0u8; 24];
            pv_blob[0..2].copy_from_slice(&VT_BLOB.to_le_bytes());
            pv_blob[8..12].copy_from_slice(&(blob_data.len() as u32).to_le_bytes());
            pv_blob[16..24].copy_from_slice(&(blob_data.as_ptr() as usize).to_le_bytes());
            let mut cb_b = 0u32;
            assert!(StgConvertVariantToProperty(
                pv_blob.as_ptr(),
                1200,
                null_mut(),
                &mut cb_b,
                0,
                0,
                null_mut(),
            )
            .is_null());
            let mut buf_b = vec![0u8; cb_b as usize];
            assert!(!StgConvertVariantToProperty(
                pv_blob.as_ptr(),
                1200,
                buf_b.as_mut_ptr(),
                &mut cb_b,
                0,
                0,
                null_mut(),
            )
            .is_null());
            assert_eq!(
                StgPropertyLengthAsVariant(buf_b.as_ptr(), cb_b, 1200, 0),
                16
            );

            // VT_VECTOR | VT_LPWSTR (2 elements "a", "b": array=16 + 8 + 8 = 32).
            let vec_packet: [u32; 7] = [
                (VT_VECTOR | VT_LPWSTR) as u32,
                2,
                2,
                b'a' as u32,
                2,
                b'b' as u32,
                0,
            ];
            assert_eq!(
                StgPropertyLengthAsVariant(vec_packet.as_ptr().cast(), 24, 1200, 0),
                32
            );

            // Validation errors return Err from measure_property_length.
            assert_eq!(
                measure_property_length(null(), 8, 1200),
                Err(STATUS_INVALID_PARAMETER)
            );
            assert_eq!(
                measure_property_length(buf_i4.as_ptr(), 3, 1200),
                Err(HRESULT_ERROR_INVALID_DATA)
            );
            assert_eq!(
                measure_property_length(buf_i4.as_ptr(), 6, 1200),
                Err(HRESULT_ERROR_INVALID_DATA)
            );
        }
    }

    #[test]
    fn open_storage_on_handle_and_df_get_class() {
        let _drive = crate::path::tests::temp_mount(r"C:\Windows\Temp");
        unsafe {
            let win_path = unique_win_temp("onhandle");
            let wide_path = to_wide_z(&win_path);
            let expected_clsid = guid("a1b2c3d4-e5f6-4708-89ab-cdef01234567");

            // Create a compound file on disk with a known CLSID and a stream.
            let mut stg: *mut c_void = null_mut();
            assert_eq!(
                StgCreateDocfile(
                    wide_path.as_ptr(),
                    STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE,
                    0,
                    &mut stg,
                ),
                S_OK
            );
            assert_eq!(WriteClassStg(stg, &expected_clsid), S_OK);
            let sname = to_wide_z("Hello");
            let mut stm: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg,
                    3,
                    &[
                        sname.as_ptr() as u64,
                        (STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE) as u64,
                        0,
                        0,
                        &mut stm as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut written = 0u32;
            assert_eq!(
                com_call_slot(
                    stm,
                    4,
                    b"handle-ok".as_ptr() as u64,
                    9,
                    &mut written as *mut u32 as u64
                ),
                S_OK
            );
            com_call_release(stm);
            assert_eq!(com_call_slot(stg, 9, 0, 0, 0), S_OK);
            com_call_release(stg);

            // Open raw file handle and test #11 DfGetClass and #7 StgOpenStorageOnHandle.
            let h = CreateFileW(
                wide_path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ_WRITE,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h as usize, INVALID_HANDLE);

            // Unaligned CLSID output buffer for #11 DfGetClass.
            let mut raw_guid = [0xCCu8; 20];
            let unaligned_guid = raw_guid.as_mut_ptr().add(1).cast::<Guid>();
            assert_eq!(DfGetClass(h, unaligned_guid), S_OK);
            assert_eq!(unaligned_guid.read_unaligned(), expected_clsid);
            assert_eq!(raw_guid[0], 0xCC);
            assert_eq!(raw_guid[17], 0xCC);

            // Open IStorage via #7 StgOpenStorageOnHandle into an unaligned output slot.
            let mut raw_out = [0xDDu8; 16];
            let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                StgOpenStorageOnHandle(
                    h,
                    STGM_READWRITE | STGM_SHARE_DENY_NONE,
                    null_mut(),
                    null_mut(),
                    &IID_IStorage,
                    unaligned_out,
                ),
                S_OK
            );
            let opened = unaligned_out.read_unaligned();
            assert!(!opened.is_null());
            assert_eq!(raw_out[0], 0xDD);
            assert_eq!(raw_out[9], 0xDD);

            // Verify stream content and mutate + commit through handle-backed storage.
            let mut rstm: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    opened,
                    4,
                    &[
                        sname.as_ptr() as u64,
                        0,
                        (STGM_READ | STGM_SHARE_EXCLUSIVE) as u64,
                        0,
                        &mut rstm as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut buf = [0u8; 16];
            let mut nread = 0u32;
            assert_eq!(
                com_call_slot(
                    rstm,
                    3,
                    buf.as_mut_ptr() as u64,
                    16,
                    &mut nread as *mut u32 as u64
                ),
                S_FALSE
            );
            assert_eq!(&buf[..nread as usize], b"handle-ok");
            com_call_release(rstm);

            let new_clsid = guid("01020304-0506-0708-090a-0b0c0d0e0f10");
            assert_eq!(WriteClassStg(opened, &new_clsid), S_OK);
            assert_eq!(com_call_slot(opened, 9, 0, 0, 0), S_OK);
            com_call_release(opened);

            // Confirm DfGetClass sees the committed CLSID update via the original handle.
            let mut got_new = Guid::ZERO;
            assert_eq!(DfGetClass(h, &mut got_new), S_OK);
            assert_eq!(got_new, new_clsid);

            // Also verify QI for IID_IPropertySetStorage succeeds and bogus IID returns E_NOINTERFACE.
            let mut pss: *mut c_void = null_mut();
            assert_eq!(
                StgOpenStorageOnHandle(
                    h,
                    STGM_READ | STGM_SHARE_DENY_NONE,
                    null_mut(),
                    null_mut(),
                    &IID_IPropertySetStorage,
                    &mut pss,
                ),
                S_OK
            );
            assert!(!pss.is_null());
            com_call_release(pss);

            let bogus_iid = guid("ffffffff-ffff-ffff-ffff-ffffffffffff");
            let mut bogus_out: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                StgOpenStorageOnHandle(
                    h,
                    STGM_READ | STGM_SHARE_DENY_NONE,
                    null_mut(),
                    null_mut(),
                    &bogus_iid,
                    &mut bogus_out,
                ),
                E_NOINTERFACE
            );
            assert!(bogus_out.is_null());

            // Negative checks.
            assert_eq!(DfGetClass(null_mut(), &mut got_new), STG_E_INVALIDHANDLE);
            assert_eq!(DfGetClass(h, null_mut()), STG_E_INVALIDPOINTER);
            assert_eq!(
                StgOpenStorageOnHandle(
                    h,
                    0x3,
                    null_mut(),
                    null_mut(),
                    &IID_IStorage,
                    &mut bogus_out
                ),
                STG_E_INVALIDFLAG
            );
            let _ = CloseHandle(h);

            // Non-CFB file returns STG_E_INVALIDHEADER for both #7 and #11.
            let bad_path = unique_win_temp("notcfb");
            let bad_wide = to_wide_z(&bad_path);
            let hbad = CreateFileW(
                bad_wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ_WRITE,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            let mut w = 0u32;
            let _ = WriteFile(
                hbad,
                b"not a docfile".as_ptr().cast(),
                13,
                &mut w,
                null_mut(),
            );
            assert_eq!(DfGetClass(hbad, &mut got_new), STG_E_INVALIDHEADER);
            assert_eq!(
                StgOpenStorageOnHandle(
                    hbad,
                    STGM_READ | STGM_SHARE_DENY_NONE,
                    null_mut(),
                    null_mut(),
                    &IID_IStorage,
                    &mut bogus_out,
                ),
                STG_E_INVALIDHEADER
            );
            let _ = CloseHandle(hbad);
            cleanup_win_path(&bad_path);
            cleanup_win_path(&win_path);
        }
    }

    #[test]
    fn stg_prop_variant_change_type_matrix() {
        unsafe {
            // OleAut pair: VT_I4 -> VT_BSTR -> VT_R8 via 5-arg ABI.
            let mut src = [0u8; 24];
            src[0..2].copy_from_slice(&VT_I4.to_le_bytes());
            src[8..12].copy_from_slice(&(-1234i32).to_le_bytes());
            let mut dst = [0u8; 24];
            assert_eq!(
                StgPropVariantChangeType(dst.as_mut_ptr(), src.as_ptr(), 0x0409, 0, VT_BSTR),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([dst[0], dst[1]]), VT_BSTR);
            let bstr = usize::from_le_bytes(dst[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(read_wide_z(bstr, 32), "-1234");
            // In-place conversion VT_BSTR -> VT_LPWSTR.
            assert_eq!(
                StgPropVariantChangeType(dst.as_mut_ptr(), dst.as_ptr(), 0x0409, 0, VT_LPWSTR),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([dst[0], dst[1]]), VT_LPWSTR);
            let lpwstr = usize::from_le_bytes(dst[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(read_wide_z(lpwstr, 32), "-1234");
            // VT_LPWSTR -> VT_I8.
            let mut pv_i8 = [0u8; 24];
            assert_eq!(
                StgPropVariantChangeType(pv_i8.as_mut_ptr(), dst.as_ptr(), 0x0409, 0, VT_I8),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([pv_i8[0], pv_i8[1]]), VT_I8);
            assert_eq!(i64::from_le_bytes(pv_i8[8..16].try_into().unwrap()), -1234);
            assert_eq!(ole32::PropVariantClear(dst.as_mut_ptr()), S_OK);

            // VT_CLSID -> VT_LPWSTR / VT_LPSTR / VT_BSTR, and unsupported VT_I4 -> DISP_E_TYPEMISMATCH.
            let g = guid("11223344-5566-7788-99aa-bbccddeeff00");
            let mut pv_g = [0u8; 24];
            pv_g[0..2].copy_from_slice(&VT_CLSID.to_le_bytes());
            pv_g[8..16].copy_from_slice(&(&g as *const Guid as usize).to_le_bytes());
            let mut pv_str = [0u8; 24];
            assert_eq!(
                StgPropVariantChangeType(pv_str.as_mut_ptr(), pv_g.as_ptr(), 0, 0, VT_LPWSTR),
                S_OK
            );
            let p = usize::from_le_bytes(pv_str[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(read_wide_z(p, 64), "{11223344-5566-7788-99AA-BBCCDDEEFF00}");
            assert_eq!(ole32::PropVariantClear(pv_str.as_mut_ptr()), S_OK);
            assert_eq!(
                StgPropVariantChangeType(pv_str.as_mut_ptr(), pv_g.as_ptr(), 0, 0, VT_I4),
                DISP_E_TYPEMISMATCH
            );

            // VT_BYREF | VT_I4 -> VT_I8 (dereferences byref source).
            let val: i32 = 9001;
            let mut pv_ref = [0u8; 24];
            pv_ref[0..2].copy_from_slice(&(VT_BYREF | VT_I4).to_le_bytes());
            pv_ref[8..16].copy_from_slice(&(&val as *const i32 as usize).to_le_bytes());
            let mut pv_out = [0u8; 24];
            assert_eq!(
                StgPropVariantChangeType(pv_out.as_mut_ptr(), pv_ref.as_ptr(), 0, 0, VT_I8),
                S_OK
            );
            assert_eq!(i64::from_le_bytes(pv_out[8..16].try_into().unwrap()), 9001);

            // VT_BLOB -> VT_ARRAY | VT_UI1.
            let blob = [0x10u8, 0x20, 0x30];
            let mut pv_blob = [0u8; 24];
            pv_blob[0..2].copy_from_slice(&VT_BLOB.to_le_bytes());
            pv_blob[8..12].copy_from_slice(&3u32.to_le_bytes());
            pv_blob[16..24].copy_from_slice(&(blob.as_ptr() as usize).to_le_bytes());
            let mut pv_arr = [0u8; 24];
            assert_eq!(
                StgPropVariantChangeType(
                    pv_arr.as_mut_ptr(),
                    pv_blob.as_ptr(),
                    0,
                    0,
                    VT_ARRAY | VT_UI1,
                ),
                S_OK
            );
            assert_eq!(
                u16::from_le_bytes([pv_arr[0], pv_arr[1]]),
                VT_ARRAY | VT_UI1
            );
            let psa = usize::from_le_bytes(pv_arr[8..16].try_into().unwrap()) as *mut u8;
            let mut data_ptr: *mut c_void = null_mut();
            assert_eq!(oleaut32::SafeArrayAccessData(psa, &mut data_ptr), S_OK);
            let slice = std::slice::from_raw_parts(data_ptr.cast::<u8>(), 3);
            assert_eq!(slice, &blob);
            assert_eq!(oleaut32::SafeArrayUnaccessData(psa), S_OK);
            assert_eq!(ole32::PropVariantClear(pv_arr.as_mut_ptr()), S_OK);

            // Negative checks: NULL pointers and VT_BYREF target.
            assert_eq!(
                StgPropVariantChangeType(null_mut(), src.as_ptr(), 0, 0, VT_I4),
                E_INVALIDARG
            );
            assert_eq!(
                StgPropVariantChangeType(dst.as_mut_ptr(), null(), 0, 0, VT_I4),
                E_INVALIDARG
            );
            assert_eq!(
                StgPropVariantChangeType(dst.as_mut_ptr(), pv_g.as_ptr(), 0, 0, VT_BYREF | VT_I4),
                DISP_E_TYPEMISMATCH
            );
        }
    }

    #[test]
    fn get_document_bit_stg_matches_retail_bit_0x02() {
        unsafe {
            assert_eq!(GetDocumentBitStg(null_mut()), E_INVALIDARG);

            let mut lb: *mut c_void = null_mut();
            assert_eq!(CreateILockBytesOnHGlobal(null_mut(), TRUE, &mut lb), S_OK);
            let mut stg: *mut c_void = null_mut();
            assert_eq!(
                StgCreateDocfileOnILockBytes(
                    lb,
                    STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE,
                    0,
                    &mut stg,
                ),
                S_OK
            );

            // Absent \x01Ole stream -> STG_E_FILENOTFOUND (retail 0x401ad + 0x5b933).
            assert_eq!(GetDocumentBitStg(stg), STG_E_FILENOTFOUND);

            // Create \x01Ole with bit 0x02 clear (only convert bit 0x04 set) -> S_FALSE.
            let ole_name: [u16; 5] = [1, b'O' as u16, b'l' as u16, b'e' as u16, 0];
            let mut stm: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg,
                    3,
                    &[
                        ole_name.as_ptr() as u64,
                        (STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE) as u64,
                        0,
                        0,
                        &mut stm as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut hdr = [0u8; 8];
            hdr[0..4].copy_from_slice(&OLE_STREAM_VERSION_MAGIC.to_le_bytes());
            hdr[4..8].copy_from_slice(&OLE_STREAM_CONVERT_FLAG.to_le_bytes());
            let mut written = 0u32;
            assert_eq!(
                com_call_slot(
                    stm,
                    4,
                    hdr.as_ptr() as u64,
                    8,
                    &mut written as *mut u32 as u64
                ),
                S_OK
            );
            com_call_release(stm);
            assert_eq!(GetDocumentBitStg(stg), S_FALSE);
            assert_eq!(GetConvertStg(stg), S_OK);

            // Set bit 0x02 (OBJFLAGS_DOCUMENT) -> S_OK.
            let mut stm2: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg,
                    3,
                    &[
                        ole_name.as_ptr() as u64,
                        (STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE) as u64,
                        0,
                        0,
                        &mut stm2 as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            hdr[4..8].copy_from_slice(&(OLE_DOCUMENT_BIT | OLE_STREAM_CONVERT_FLAG).to_le_bytes());
            assert_eq!(
                com_call_slot(
                    stm2,
                    4,
                    hdr.as_ptr() as u64,
                    8,
                    &mut written as *mut u32 as u64
                ),
                S_OK
            );
            com_call_release(stm2);
            assert_eq!(GetDocumentBitStg(stg), S_OK);
            assert_eq!(GetConvertStg(stg), S_OK);

            // Truncated \x01Ole stream (< 8 bytes) -> STG_E_READFAULT (retail 0x3572e).
            let mut stm3: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg,
                    3,
                    &[
                        ole_name.as_ptr() as u64,
                        (STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE) as u64,
                        0,
                        0,
                        &mut stm3 as *mut *mut c_void as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    stm3,
                    4,
                    hdr.as_ptr() as u64,
                    6,
                    &mut written as *mut u32 as u64
                ),
                S_OK
            );
            com_call_release(stm3);
            assert_eq!(GetDocumentBitStg(stg), STG_E_READFAULT);

            com_call_release(stg);
            com_call_release(lb);
        }
    }
}
