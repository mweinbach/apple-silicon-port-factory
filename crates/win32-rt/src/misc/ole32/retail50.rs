//! Retail x64 `ole32.dll` `DVTARGETDEVICE` 16/32-bit conversion helpers verified
//! statically via `xcrun llvm-objdump -p/-d` against Microsoft x64 `ole32.dll`
//! (SHA-256 `694bea2e6015f6756ca36245d39cca570ec543a49d02ac68de1a0aad430d129c`)
//! and public Windows SDK `objidl.h` / `wingdi.h` structure layouts.
//!
//! # Implemented guest-local exports (4)
//! - `UtGetDvtd16Info` (ordinal 1342, RVA `0xae760`):
//!   `HRESULT (const DVTARGETDEVICE *pdvtd16, DVTDINFO *pdvtdInfo)`
//!   Measures NUL-terminated ANSI driver/device/port strings (charging `2 * cch`
//!   bytes each for UTF-16 output) and, when `tdExtDevmodeOffset != 0`, 4-byte
//!   aligns the running size and adds `max(dmSize, 0x9c) + 0x40 + dmDriverExtra`.
//! - `UtGetDvtd32Info` (ordinal 1343, RVA `0xae8d0`):
//!   `HRESULT (const DVTARGETDEVICE *pdvtd32, DVTDINFO *pdvtdInfo)`
//!   Measures NUL-terminated UTF-16LE driver/device/port strings (charging `2 * cch`
//!   worst-case DBCS bytes each, per retail `lea r10d, [2*rcx + 0xc]`) and, when
//!   `tdExtDevmodeOffset != 0`, 4-byte aligns and adds
//!   `0x9c + dmSize.saturating_sub(0xdc) + dmDriverExtra`.
//! - `UtConvertDvtd16toDvtd32` (ordinal 1340, RVA `0xae1e0`):
//!   `HRESULT (const DVTARGETDEVICE *pdvtd16, const DVTDINFO *pdvtdInfo, DVTARGETDEVICE *pdvtd32)`
//!   Converts ANSI `DVTARGETDEVICE` + `DEVMODEA` to UTF-16LE `DVTARGETDEVICE` +
//!   `DEVMODEW`, consulting `AreFileApisANSI()` for device name, port name, and
//!   `DEVMODE.dmDeviceName` while always using `CP_ACP` for driver name and
//!   `DEVMODE.dmFormName`. Returns `E_UNEXPECTED` (`0x8000FFFF`) if
//!   `MultiByteToWideChar` fails.
//! - `UtConvertDvtd32toDvtd16` (ordinal 1341, RVA `0xae450`):
//!   `HRESULT (const DVTARGETDEVICE *pdvtd32, const DVTDINFO *pdvtdInfo, DVTARGETDEVICE *pdvtd16)`
//!   Converts UTF-16LE `DVTARGETDEVICE` + `DEVMODEW` to ANSI `DVTARGETDEVICE` +
//!   `DEVMODEA` using the same `AreFileApisANSI()`/`CP_ACP` codepage split,
//!   passing `2 * cch` byte capacity per string and retrying `dmDeviceName` /
//!   `dmFormName` with NUL-terminated length if the fixed 32-WCHAR conversion
//!   overflows 32 bytes (retail `0x1800ae5e7` / `0x1800ae691`).
//!
//! # Intentionally withheld export (1 — remains Wine 12 exception thunk)
//! - `CoQueryReleaseObject` (ordinal 945, RVA `0x3c9a0`):
//!   In retail x64 `ole32.dll`, `0x18003c9a0` is a 6-byte ICF-folded inert
//!   `mov eax, 1; ret` (`S_FALSE`) shared with `ComPs_NdrDllCanUnloadNow`,
//!   `IsValidIid`, `IsValidPtrIn`, and `IsValidPtrOut`, with no public SDK
//!   contract and no inspected arguments. Withheld to avoid inert success.
//!
//! # Safety & placement
//! Strictly guest-local: zero host network, filesystem, or policy access. All
//! guest buffers are validated via `inaccessible` and `combase::malloc::extent`
//! and read/written unaligned. Parent module `crates/win32-rt/src/misc/ole32.rs`
//! owns this `misc/ole32/` submodule directory directly.

use crate::kernel32::file::AreFileApisANSI;
use crate::kernel32::memory::inaccessible;
use crate::kernel32::string::{MultiByteToWideChar, WideCharToMultiByte};
use crate::misc::combase::malloc;
use crate::types::*;
use std::ptr::{copy_nonoverlapping, null, null_mut};

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;

const CP_ACP: u32 = 0;
const CP_OEMCP: u32 = 1;

const DVTD_HEADER_SIZE: usize = 0x0c;
const DVTDINFO_SIZE: usize = 0x10;
const CCH_DEVMODE_NAME: usize = 32;

const DEVMODEA_MIN_SIZE: usize = 0x28;
const DEVMODEA_FORM_OFFSET: usize = 0x46;
const DEVMODEA_POST_FORM_OFFSET: usize = 0x66;
const DEVMODEA_STD_SIZE: usize = 0x9c;

const DEVMODEW_MIN_SIZE: usize = 0x48;
const DEVMODEW_FORM_OFFSET: usize = 0x66;
const DEVMODEW_POST_FORM_OFFSET: usize = 0xa6;
const DEVMODEW_STD_SIZE: usize = 0xdc;

const DEVMODE_FIXED_MID_LEN: usize = 0x26;
const DEVMODE_WIDE_DELTA: usize = 0x40;

const MAX_DVTD_BYTES: usize = 16 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DvtdHeader {
    driver_off: u16,
    device_off: u16,
    port_off: u16,
    ext_devmode_off: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DvtdInfo {
    cb_convert_size: u32,
    cch_drv_name: u32,
    cch_dev_name: u32,
    cch_port_name: u32,
}

unsafe fn check_guest(ptr: *const u8, len: usize, write: bool) -> Result<(), HRESULT> {
    if len == 0 || len > MAX_DVTD_BYTES {
        return Err(E_INVALIDARG);
    }
    if ptr.is_null() || inaccessible(ptr as usize, len, write).is_some() {
        return Err(E_INVALIDARG);
    }
    if malloc::extent(ptr.cast_mut().cast()).is_some_and(|size| size < len) {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

fn rd_u16(buf: &[u8], off: usize) -> Result<u16, HRESULT> {
    let bytes: [u8; 2] = buf
        .get(off..off + 2)
        .ok_or(E_INVALIDARG)?
        .try_into()
        .map_err(|_| E_INVALIDARG)?;
    Ok(u16::from_le_bytes(bytes))
}

fn rd_u32(buf: &[u8], off: usize) -> Result<u32, HRESULT> {
    let bytes: [u8; 4] = buf
        .get(off..off + 4)
        .ok_or(E_INVALIDARG)?
        .try_into()
        .map_err(|_| E_INVALIDARG)?;
    Ok(u32::from_le_bytes(bytes))
}

fn wr_u16(buf: &mut [u8], off: usize, val: u16) -> Result<(), HRESULT> {
    let dst = buf.get_mut(off..off + 2).ok_or(E_INVALIDARG)?;
    dst.copy_from_slice(&val.to_le_bytes());
    Ok(())
}

fn wr_u32(buf: &mut [u8], off: usize, val: u32) -> Result<(), HRESULT> {
    let dst = buf.get_mut(off..off + 4).ok_or(E_INVALIDARG)?;
    dst.copy_from_slice(&val.to_le_bytes());
    Ok(())
}

fn align4_u32(v: u32) -> Result<u32, HRESULT> {
    v.checked_add(3).map(|n| n & !3).ok_or(E_INVALIDARG)
}

fn align4_usize(v: usize) -> Result<usize, HRESULT> {
    v.checked_add(3).map(|n| n & !3).ok_or(E_INVALIDARG)
}

unsafe fn read_dvtd(ptr: *const u8) -> Result<(DvtdHeader, Vec<u8>), HRESULT> {
    check_guest(ptr, DVTD_HEADER_SIZE, false)?;
    let mut hdr_bytes = [0u8; DVTD_HEADER_SIZE];
    copy_nonoverlapping(ptr, hdr_bytes.as_mut_ptr(), DVTD_HEADER_SIZE);
    let td_size = rd_u32(&hdr_bytes, 0)?;
    if (td_size as usize) < DVTD_HEADER_SIZE || (td_size as usize) > MAX_DVTD_BYTES {
        return Err(E_INVALIDARG);
    }
    check_guest(ptr, td_size as usize, false)?;
    let mut raw = vec![0u8; td_size as usize];
    copy_nonoverlapping(ptr, raw.as_mut_ptr(), td_size as usize);
    let hdr = DvtdHeader {
        driver_off: rd_u16(&raw, 0x04)?,
        device_off: rd_u16(&raw, 0x06)?,
        port_off: rd_u16(&raw, 0x08)?,
        ext_devmode_off: rd_u16(&raw, 0x0a)?,
    };
    Ok((hdr, raw))
}

unsafe fn read_dvtd_info(ptr: *const u8) -> Result<DvtdInfo, HRESULT> {
    check_guest(ptr, DVTDINFO_SIZE, false)?;
    let mut raw = [0u8; DVTDINFO_SIZE];
    copy_nonoverlapping(ptr, raw.as_mut_ptr(), DVTDINFO_SIZE);
    Ok(DvtdInfo {
        cb_convert_size: rd_u32(&raw, 0x00)?,
        cch_drv_name: rd_u32(&raw, 0x04)?,
        cch_dev_name: rd_u32(&raw, 0x08)?,
        cch_port_name: rd_u32(&raw, 0x0c)?,
    })
}

unsafe fn write_dvtd_info(ptr: *mut u8, info: DvtdInfo) -> Result<(), HRESULT> {
    check_guest(ptr.cast_const(), DVTDINFO_SIZE, true)?;
    let mut raw = [0u8; DVTDINFO_SIZE];
    wr_u32(&mut raw, 0x00, info.cb_convert_size)?;
    wr_u32(&mut raw, 0x04, info.cch_drv_name)?;
    wr_u32(&mut raw, 0x08, info.cch_dev_name)?;
    wr_u32(&mut raw, 0x0c, info.cch_port_name)?;
    copy_nonoverlapping(raw.as_ptr(), ptr, DVTDINFO_SIZE);
    Ok(())
}

fn measure_ansi_cch(buf: &[u8], off: u16) -> Result<u32, HRESULT> {
    if off == 0 {
        return Ok(0);
    }
    let start = off as usize;
    if start < DVTD_HEADER_SIZE || start >= buf.len() {
        return Err(E_INVALIDARG);
    }
    let rel = buf[start..]
        .iter()
        .position(|&b| b == 0)
        .ok_or(E_INVALIDARG)?;
    u32::try_from(rel + 1).map_err(|_| E_INVALIDARG)
}

fn measure_wide_cch(buf: &[u8], off: u16) -> Result<u32, HRESULT> {
    if off == 0 {
        return Ok(0);
    }
    let start = off as usize;
    if start < DVTD_HEADER_SIZE || start + 2 > buf.len() {
        return Err(E_INVALIDARG);
    }
    let idx = buf[start..]
        .chunks_exact(2)
        .position(|pair| pair == [0, 0])
        .ok_or(E_INVALIDARG)?;
    u32::try_from(idx + 1).map_err(|_| E_INVALIDARG)
}

fn validate_devmode_a(buf: &[u8], ext_off: u16) -> Result<(usize, usize, usize), HRESULT> {
    let off = ext_off as usize;
    if off < DVTD_HEADER_SIZE
        || off
            .checked_add(DEVMODEA_MIN_SIZE)
            .is_none_or(|e| e > buf.len())
    {
        return Err(E_INVALIDARG);
    }
    let dm_size = rd_u16(buf, off + 0x24)? as usize;
    let dm_extra = rd_u16(buf, off + 0x26)? as usize;
    if dm_size < DEVMODEA_MIN_SIZE {
        return Err(E_INVALIDARG);
    }
    if dm_size > DEVMODEA_FORM_OFFSET && dm_size < DEVMODEA_POST_FORM_OFFSET {
        return Err(E_INVALIDARG);
    }
    let end = off
        .checked_add(dm_size)
        .and_then(|n| n.checked_add(dm_extra))
        .ok_or(E_INVALIDARG)?;
    if end > buf.len() {
        return Err(E_INVALIDARG);
    }
    Ok((off, dm_size, dm_extra))
}

fn validate_devmode_w(buf: &[u8], ext_off: u16) -> Result<(usize, usize, usize), HRESULT> {
    let off = ext_off as usize;
    if off < DVTD_HEADER_SIZE
        || off
            .checked_add(DEVMODEW_MIN_SIZE)
            .is_none_or(|e| e > buf.len())
    {
        return Err(E_INVALIDARG);
    }
    let dm_size = rd_u16(buf, off + 0x44)? as usize;
    let dm_extra = rd_u16(buf, off + 0x46)? as usize;
    if dm_size < DEVMODEW_MIN_SIZE {
        return Err(E_INVALIDARG);
    }
    if dm_size > DEVMODEW_FORM_OFFSET && dm_size < DEVMODEW_POST_FORM_OFFSET {
        return Err(E_INVALIDARG);
    }
    let end = off
        .checked_add(dm_size)
        .and_then(|n| n.checked_add(dm_extra))
        .ok_or(E_INVALIDARG)?;
    if end > buf.len() {
        return Err(E_INVALIDARG);
    }
    Ok((off, dm_size, dm_extra))
}

unsafe fn file_api_codepage() -> u32 {
    if AreFileApisANSI() != 0 {
        CP_ACP
    } else {
        CP_OEMCP
    }
}

fn decode_wide_units(bytes: &[u8]) -> Result<Vec<u16>, HRESULT> {
    if bytes.len() % 2 != 0 {
        return Err(E_INVALIDARG);
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect())
}

fn write_wide_units(dst: &mut [u8], units: &[u16]) -> Result<(), HRESULT> {
    let need = units.len().checked_mul(2).ok_or(E_INVALIDARG)?;
    if dst.len() < need {
        return Err(E_INVALIDARG);
    }
    for (i, &u) in units.iter().enumerate() {
        dst[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
    }
    Ok(())
}

unsafe fn convert_devmode_name_a_to_w(
    cp: u32,
    src: &[u8],
) -> Result<[u16; CCH_DEVMODE_NAME], HRESULT> {
    if src.len() != CCH_DEVMODE_NAME {
        return Err(E_INVALIDARG);
    }
    let mut dst = [0u16; CCH_DEVMODE_NAME];
    let n = MultiByteToWideChar(
        cp,
        0,
        src.as_ptr(),
        CCH_DEVMODE_NAME as i32,
        dst.as_mut_ptr(),
        CCH_DEVMODE_NAME as i32,
    );
    if n <= 0 {
        return Err(E_UNEXPECTED);
    }
    Ok(dst)
}

unsafe fn convert_devmode_name_w_to_a(
    cp: u32,
    src_bytes: &[u8],
) -> Result<[u8; CCH_DEVMODE_NAME], HRESULT> {
    if src_bytes.len() != CCH_DEVMODE_NAME * 2 {
        return Err(E_INVALIDARG);
    }
    let mut src_w = [0u16; CCH_DEVMODE_NAME];
    for (i, pair) in src_bytes.chunks_exact(2).enumerate() {
        src_w[i] = u16::from_le_bytes([pair[0], pair[1]]);
    }
    let mut dst = [0u8; CCH_DEVMODE_NAME];
    let n = WideCharToMultiByte(
        cp,
        0,
        src_w.as_ptr(),
        CCH_DEVMODE_NAME as i32,
        dst.as_mut_ptr(),
        CCH_DEVMODE_NAME as i32,
        null(),
        null_mut(),
    );
    if n > 0 {
        return Ok(dst);
    }
    // Retail ole32!UtConvertDvtd32toDvtd16 (0x1800ae5e7 / 0x1800ae691) retries
    // with NUL-terminated length (-1) when the 32-WCHAR fixed-length conversion
    // overflows 32 ANSI/DBCS bytes. Bound the NUL scan strictly to the 32 WCHARs.
    let nul_idx = src_w.iter().position(|&c| c == 0).ok_or(E_UNEXPECTED)?;
    dst.fill(0);
    let n2 = WideCharToMultiByte(
        cp,
        0,
        src_w.as_ptr(),
        (nul_idx + 1) as i32,
        dst.as_mut_ptr(),
        CCH_DEVMODE_NAME as i32,
        null(),
        null_mut(),
    );
    if n2 <= 0 {
        return Err(E_UNEXPECTED);
    }
    Ok(dst)
}

unsafe fn get_dvtd16_info_impl(pdvtd16: *const u8, pdvtd_info: *mut u8) -> Result<(), HRESULT> {
    check_guest(pdvtd_info.cast_const(), DVTDINFO_SIZE, true)?;
    let (hdr, raw) = read_dvtd(pdvtd16)?;

    let mut cb = DVTD_HEADER_SIZE as u32;
    let cch_drv_name = measure_ansi_cch(&raw, hdr.driver_off)?;
    if cch_drv_name != 0 {
        cb = cb
            .checked_add(cch_drv_name.checked_mul(2).ok_or(E_INVALIDARG)?)
            .ok_or(E_INVALIDARG)?;
    }
    let cch_dev_name = measure_ansi_cch(&raw, hdr.device_off)?;
    if cch_dev_name != 0 {
        cb = cb
            .checked_add(cch_dev_name.checked_mul(2).ok_or(E_INVALIDARG)?)
            .ok_or(E_INVALIDARG)?;
    }
    let cch_port_name = measure_ansi_cch(&raw, hdr.port_off)?;
    if cch_port_name != 0 {
        cb = cb
            .checked_add(cch_port_name.checked_mul(2).ok_or(E_INVALIDARG)?)
            .ok_or(E_INVALIDARG)?;
    }

    if hdr.ext_devmode_off != 0 {
        let (_, dm_size, dm_extra) = validate_devmode_a(&raw, hdr.ext_devmode_off)?;
        cb = align4_u32(cb)?;
        cb = cb
            .checked_add(DEVMODEW_STD_SIZE as u32)
            .ok_or(E_INVALIDARG)?;
        if dm_size > DEVMODEA_STD_SIZE {
            cb = cb
                .checked_add((dm_size - DEVMODEA_STD_SIZE) as u32)
                .ok_or(E_INVALIDARG)?;
        }
        cb = cb.checked_add(dm_extra as u32).ok_or(E_INVALIDARG)?;
    }

    write_dvtd_info(
        pdvtd_info,
        DvtdInfo {
            cb_convert_size: cb,
            cch_drv_name,
            cch_dev_name,
            cch_port_name,
        },
    )
}

unsafe fn get_dvtd32_info_impl(pdvtd32: *const u8, pdvtd_info: *mut u8) -> Result<(), HRESULT> {
    check_guest(pdvtd_info.cast_const(), DVTDINFO_SIZE, true)?;
    let (hdr, raw) = read_dvtd(pdvtd32)?;

    let mut cb = DVTD_HEADER_SIZE as u32;
    let cch_drv_name = measure_wide_cch(&raw, hdr.driver_off)?;
    if cch_drv_name != 0 {
        cb = cb
            .checked_add(cch_drv_name.checked_mul(2).ok_or(E_INVALIDARG)?)
            .ok_or(E_INVALIDARG)?;
    }
    let cch_dev_name = measure_wide_cch(&raw, hdr.device_off)?;
    if cch_dev_name != 0 {
        cb = cb
            .checked_add(cch_dev_name.checked_mul(2).ok_or(E_INVALIDARG)?)
            .ok_or(E_INVALIDARG)?;
    }
    let cch_port_name = measure_wide_cch(&raw, hdr.port_off)?;
    if cch_port_name != 0 {
        cb = cb
            .checked_add(cch_port_name.checked_mul(2).ok_or(E_INVALIDARG)?)
            .ok_or(E_INVALIDARG)?;
    }

    if hdr.ext_devmode_off != 0 {
        let (_, dm_size, dm_extra) = validate_devmode_w(&raw, hdr.ext_devmode_off)?;
        cb = align4_u32(cb)?;
        cb = cb
            .checked_add(DEVMODEA_STD_SIZE as u32)
            .ok_or(E_INVALIDARG)?;
        if dm_size > DEVMODEW_STD_SIZE {
            cb = cb
                .checked_add((dm_size - DEVMODEW_STD_SIZE) as u32)
                .ok_or(E_INVALIDARG)?;
        }
        cb = cb.checked_add(dm_extra as u32).ok_or(E_INVALIDARG)?;
    }

    write_dvtd_info(
        pdvtd_info,
        DvtdInfo {
            cb_convert_size: cb,
            cch_drv_name,
            cch_dev_name,
            cch_port_name,
        },
    )
}

unsafe fn convert_16_to_32_impl(
    pdvtd16: *const u8,
    pdvtd_info: *const u8,
    pdvtd32: *mut u8,
) -> Result<(), HRESULT> {
    let (hdr, src) = read_dvtd(pdvtd16)?;
    let info = read_dvtd_info(pdvtd_info)?;
    let dst_len = info.cb_convert_size as usize;
    if dst_len < DVTD_HEADER_SIZE || dst_len > MAX_DVTD_BYTES {
        return Err(E_INVALIDARG);
    }
    check_guest(pdvtd32.cast_const(), dst_len, true)?;

    let file_cp = file_api_codepage();
    let mut out = vec![0u8; dst_len];
    let mut pos: usize = DVTD_HEADER_SIZE;

    let strings = [
        (info.cch_drv_name, hdr.driver_off, 0x04usize, CP_ACP),
        (info.cch_dev_name, hdr.device_off, 0x06usize, file_cp),
        (info.cch_port_name, hdr.port_off, 0x08usize, file_cp),
    ];
    for (cch_u32, src_off_u16, dst_off_field, cp) in strings {
        if cch_u32 == 0 {
            continue;
        }
        let cch = cch_u32 as usize;
        let src_off = src_off_u16 as usize;
        if src_off < DVTD_HEADER_SIZE
            || cch > i32::MAX as usize
            || src_off.checked_add(cch).is_none_or(|e| e > src.len())
        {
            return Err(E_INVALIDARG);
        }
        let pos_u16 = u16::try_from(pos).map_err(|_| E_INVALIDARG)?;
        wr_u16(&mut out, dst_off_field, pos_u16)?;

        let mut wide = vec![0u16; cch];
        let written = MultiByteToWideChar(
            cp,
            0,
            src[src_off..src_off + cch].as_ptr(),
            cch as i32,
            wide.as_mut_ptr(),
            cch as i32,
        );
        if written <= 0 {
            return Err(E_UNEXPECTED);
        }
        let byte_len = (written as usize).checked_mul(2).ok_or(E_INVALIDARG)?;
        let end = pos.checked_add(byte_len).ok_or(E_INVALIDARG)?;
        if end > out.len() {
            return Err(E_INVALIDARG);
        }
        write_wide_units(&mut out[pos..end], &wide[..written as usize])?;
        pos = end;
    }

    if hdr.ext_devmode_off != 0 {
        let (src_dm_off, src_dm_size, dm_extra) = validate_devmode_a(&src, hdr.ext_devmode_off)?;
        pos = align4_usize(pos)?;
        let pos_u16 = u16::try_from(pos).map_err(|_| E_INVALIDARG)?;
        wr_u16(&mut out, 0x0a, pos_u16)?;

        let dst_dm_size = if src_dm_size > DEVMODEA_STD_SIZE {
            src_dm_size
                .checked_add(DEVMODE_WIDE_DELTA)
                .ok_or(E_INVALIDARG)?
        } else {
            DEVMODEW_STD_SIZE
        };
        let dst_dm_size_u16 = u16::try_from(dst_dm_size).map_err(|_| E_INVALIDARG)?;
        let dm_total = dst_dm_size.checked_add(dm_extra).ok_or(E_INVALIDARG)?;
        let dm_end = pos.checked_add(dm_total).ok_or(E_INVALIDARG)?;
        if dm_end > out.len() {
            return Err(E_INVALIDARG);
        }

        let dev_name_w =
            convert_devmode_name_a_to_w(file_cp, &src[src_dm_off..src_dm_off + CCH_DEVMODE_NAME])?;
        write_wide_units(&mut out[pos..pos + 0x40], &dev_name_w)?;

        if src_dm_size <= DEVMODEA_FORM_OFFSET {
            let mid_len = src_dm_size - CCH_DEVMODE_NAME;
            out[pos + 0x40..pos + 0x40 + mid_len]
                .copy_from_slice(&src[src_dm_off + 0x20..src_dm_off + src_dm_size]);
        } else {
            out[pos + 0x40..pos + 0x40 + DEVMODE_FIXED_MID_LEN]
                .copy_from_slice(&src[src_dm_off + 0x20..src_dm_off + DEVMODEA_FORM_OFFSET]);
            let form_name_w = convert_devmode_name_a_to_w(
                CP_ACP,
                &src[src_dm_off + DEVMODEA_FORM_OFFSET..src_dm_off + DEVMODEA_POST_FORM_OFFSET],
            )?;
            write_wide_units(&mut out[pos + 0x66..pos + 0xa6], &form_name_w)?;
            if src_dm_size > DEVMODEA_POST_FORM_OFFSET {
                let tail_len = src_dm_size - DEVMODEA_POST_FORM_OFFSET;
                out[pos + 0xa6..pos + 0xa6 + tail_len].copy_from_slice(
                    &src[src_dm_off + DEVMODEA_POST_FORM_OFFSET..src_dm_off + src_dm_size],
                );
            }
        }

        wr_u16(&mut out, pos + 0x44, dst_dm_size_u16)?;
        if dm_extra > 0 {
            out[pos + dst_dm_size..pos + dst_dm_size + dm_extra].copy_from_slice(
                &src[src_dm_off + src_dm_size..src_dm_off + src_dm_size + dm_extra],
            );
        }
        pos = dm_end;
    }

    let final_size = u32::try_from(pos).map_err(|_| E_INVALIDARG)?;
    wr_u32(&mut out, 0x00, final_size)?;
    copy_nonoverlapping(out.as_ptr(), pdvtd32, dst_len);
    Ok(())
}

unsafe fn convert_32_to_16_impl(
    pdvtd32: *const u8,
    pdvtd_info: *const u8,
    pdvtd16: *mut u8,
) -> Result<(), HRESULT> {
    let (hdr, src) = read_dvtd(pdvtd32)?;
    let info = read_dvtd_info(pdvtd_info)?;
    let dst_len = info.cb_convert_size as usize;
    if dst_len < DVTD_HEADER_SIZE || dst_len > MAX_DVTD_BYTES {
        return Err(E_INVALIDARG);
    }
    check_guest(pdvtd16.cast_const(), dst_len, true)?;

    let file_cp = file_api_codepage();
    let mut out = vec![0u8; dst_len];
    let mut pos: usize = DVTD_HEADER_SIZE;

    let strings = [
        (info.cch_drv_name, hdr.driver_off, 0x04usize, CP_ACP),
        (info.cch_dev_name, hdr.device_off, 0x06usize, file_cp),
        (info.cch_port_name, hdr.port_off, 0x08usize, file_cp),
    ];
    for (cch_u32, src_off_u16, dst_off_field, cp) in strings {
        if cch_u32 == 0 {
            continue;
        }
        let cch = cch_u32 as usize;
        let cap = cch.checked_mul(2).ok_or(E_INVALIDARG)?;
        let src_off = src_off_u16 as usize;
        if src_off < DVTD_HEADER_SIZE
            || cap > i32::MAX as usize
            || src_off.checked_add(cap).is_none_or(|e| e > src.len())
        {
            return Err(E_INVALIDARG);
        }
        let pos_u16 = u16::try_from(pos).map_err(|_| E_INVALIDARG)?;
        wr_u16(&mut out, dst_off_field, pos_u16)?;

        let wide_in = decode_wide_units(&src[src_off..src_off + cap])?;
        let mut mb_out = vec![0u8; cap];
        let written = WideCharToMultiByte(
            cp,
            0,
            wide_in.as_ptr(),
            cch as i32,
            mb_out.as_mut_ptr(),
            cap as i32,
            null(),
            null_mut(),
        );
        if written <= 0 {
            return Err(E_UNEXPECTED);
        }
        let byte_len = written as usize;
        let end = pos.checked_add(byte_len).ok_or(E_INVALIDARG)?;
        if end > out.len() {
            return Err(E_INVALIDARG);
        }
        out[pos..end].copy_from_slice(&mb_out[..byte_len]);
        pos = end;
    }

    if hdr.ext_devmode_off != 0 {
        let (src_dm_off, src_dm_size, dm_extra) = validate_devmode_w(&src, hdr.ext_devmode_off)?;
        pos = align4_usize(pos)?;
        let pos_u16 = u16::try_from(pos).map_err(|_| E_INVALIDARG)?;
        wr_u16(&mut out, 0x0a, pos_u16)?;

        let dst_dm_size = if src_dm_size > DEVMODEW_STD_SIZE {
            src_dm_size - DEVMODE_WIDE_DELTA
        } else {
            DEVMODEA_STD_SIZE
        };
        let dst_dm_size_u16 = u16::try_from(dst_dm_size).map_err(|_| E_INVALIDARG)?;
        let dm_total = dst_dm_size.checked_add(dm_extra).ok_or(E_INVALIDARG)?;
        let dm_end = pos.checked_add(dm_total).ok_or(E_INVALIDARG)?;
        if dm_end > out.len() {
            return Err(E_INVALIDARG);
        }

        let dev_name_a = convert_devmode_name_w_to_a(file_cp, &src[src_dm_off..src_dm_off + 0x40])?;
        out[pos..pos + CCH_DEVMODE_NAME].copy_from_slice(&dev_name_a);

        if src_dm_size <= DEVMODEW_FORM_OFFSET {
            let mid_len = src_dm_size - 0x40;
            out[pos + 0x20..pos + 0x20 + mid_len]
                .copy_from_slice(&src[src_dm_off + 0x40..src_dm_off + src_dm_size]);
        } else {
            out[pos + 0x20..pos + 0x20 + DEVMODE_FIXED_MID_LEN]
                .copy_from_slice(&src[src_dm_off + 0x40..src_dm_off + DEVMODEW_FORM_OFFSET]);
            let form_name_a = convert_devmode_name_w_to_a(
                CP_ACP,
                &src[src_dm_off + DEVMODEW_FORM_OFFSET..src_dm_off + DEVMODEW_POST_FORM_OFFSET],
            )?;
            out[pos + DEVMODEA_FORM_OFFSET..pos + DEVMODEA_POST_FORM_OFFSET]
                .copy_from_slice(&form_name_a);
            if src_dm_size > DEVMODEW_POST_FORM_OFFSET {
                let tail_len = src_dm_size - DEVMODEW_POST_FORM_OFFSET;
                out[pos + DEVMODEA_POST_FORM_OFFSET..pos + DEVMODEA_POST_FORM_OFFSET + tail_len]
                    .copy_from_slice(
                        &src[src_dm_off + DEVMODEW_POST_FORM_OFFSET..src_dm_off + src_dm_size],
                    );
            }
        }

        wr_u16(&mut out, pos + 0x24, dst_dm_size_u16)?;
        if dm_extra > 0 {
            out[pos + dst_dm_size..pos + dst_dm_size + dm_extra].copy_from_slice(
                &src[src_dm_off + src_dm_size..src_dm_off + src_dm_size + dm_extra],
            );
        }
        pos = dm_end;
    }

    let final_size = u32::try_from(pos).map_err(|_| E_INVALIDARG)?;
    wr_u32(&mut out, 0x00, final_size)?;
    copy_nonoverlapping(out.as_ptr(), pdvtd16, dst_len);
    Ok(())
}

/// Retail `ole32.dll` RVA `0xae760`:
/// `HRESULT UtGetDvtd16Info(const DVTARGETDEVICE *pdvtd16, DVTDINFO *pdvtdInfo)`.
pub unsafe extern "win64" fn UtGetDvtd16Info(pdvtd16: *const u8, pdvtd_info: *mut u8) -> HRESULT {
    match get_dvtd16_info_impl(pdvtd16, pdvtd_info) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

/// Retail `ole32.dll` RVA `0xae8d0`:
/// `HRESULT UtGetDvtd32Info(const DVTARGETDEVICE *pdvtd32, DVTDINFO *pdvtdInfo)`.
pub unsafe extern "win64" fn UtGetDvtd32Info(pdvtd32: *const u8, pdvtd_info: *mut u8) -> HRESULT {
    match get_dvtd32_info_impl(pdvtd32, pdvtd_info) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

/// Retail `ole32.dll` RVA `0xae1e0`:
/// `HRESULT UtConvertDvtd16toDvtd32(const DVTARGETDEVICE *pdvtd16, const DVTDINFO *pdvtdInfo, DVTARGETDEVICE *pdvtd32)`.
pub unsafe extern "win64" fn UtConvertDvtd16toDvtd32(
    pdvtd16: *const u8,
    pdvtd_info: *const u8,
    pdvtd32: *mut u8,
) -> HRESULT {
    match convert_16_to_32_impl(pdvtd16, pdvtd_info, pdvtd32) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

/// Retail `ole32.dll` RVA `0xae450`:
/// `HRESULT UtConvertDvtd32toDvtd16(const DVTARGETDEVICE *pdvtd32, const DVTDINFO *pdvtdInfo, DVTARGETDEVICE *pdvtd16)`.
pub unsafe extern "win64" fn UtConvertDvtd32toDvtd16(
    pdvtd32: *const u8,
    pdvtd_info: *const u8,
    pdvtd16: *mut u8,
) -> HRESULT {
    match convert_32_to_16_impl(pdvtd32, pdvtd_info, pdvtd16) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{SetFileApisToANSI, SetFileApisToOEM};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_SIZE: usize = 0x1000;

    fn build_devmode_a(device: &[u8], form: Option<&[u8]>, dm_size: u16, extra: &[u8]) -> Vec<u8> {
        let mut dm = vec![0u8; dm_size as usize + extra.len()];
        let dev_len = device.len().min(CCH_DEVMODE_NAME);
        dm[..dev_len].copy_from_slice(&device[..dev_len]);
        dm[0x20..0x22].copy_from_slice(&0x0401u16.to_le_bytes()); // dmSpecVersion
        dm[0x22..0x24].copy_from_slice(&0x0502u16.to_le_bytes()); // dmDriverVersion
        dm[0x24..0x26].copy_from_slice(&dm_size.to_le_bytes());
        dm[0x26..0x28].copy_from_slice(&(extra.len() as u16).to_le_bytes());
        if dm_size as usize >= 0x46 {
            dm[0x28..0x2c].copy_from_slice(&0x0001_8013u32.to_le_bytes()); // dmFields
            dm[0x2c..0x2e].copy_from_slice(&2u16.to_le_bytes()); // dmOrientation
            dm[0x36..0x38].copy_from_slice(&3u16.to_le_bytes()); // dmCopies
            dm[0x44..0x46].copy_from_slice(&1u16.to_le_bytes()); // dmCollate
        }
        if let Some(form_bytes) = form {
            if dm_size as usize >= DEVMODEA_POST_FORM_OFFSET {
                let flen = form_bytes.len().min(CCH_DEVMODE_NAME);
                dm[DEVMODEA_FORM_OFFSET..DEVMODEA_FORM_OFFSET + flen]
                    .copy_from_slice(&form_bytes[..flen]);
            }
        }
        if dm_size as usize >= DEVMODEA_STD_SIZE {
            dm[0x66..0x68].copy_from_slice(&600u16.to_le_bytes()); // dmLogPixels
            dm[0x68..0x6c].copy_from_slice(&32u32.to_le_bytes()); // dmBitsPerPel
            dm[0x6c..0x70].copy_from_slice(&1920u32.to_le_bytes()); // dmPelsWidth
            dm[0x70..0x74].copy_from_slice(&1080u32.to_le_bytes()); // dmPelsHeight
            dm[0x98..0x9c].copy_from_slice(&0xCAFE_BABEu32.to_le_bytes());
        }
        if dm_size as usize > DEVMODEA_STD_SIZE {
            for (i, b) in dm[DEVMODEA_STD_SIZE..dm_size as usize]
                .iter_mut()
                .enumerate()
            {
                *b = 0x50u8.wrapping_add(i as u8);
            }
        }
        dm[dm_size as usize..].copy_from_slice(extra);
        dm
    }

    fn build_devmode_w(
        device: &[u16],
        form: Option<&[u16]>,
        dm_size: u16,
        extra: &[u8],
    ) -> Vec<u8> {
        let mut dm = vec![0u8; dm_size as usize + extra.len()];
        for (i, &u) in device.iter().take(CCH_DEVMODE_NAME).enumerate() {
            dm[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        dm[0x40..0x42].copy_from_slice(&0x0401u16.to_le_bytes());
        dm[0x42..0x44].copy_from_slice(&0x0502u16.to_le_bytes());
        dm[0x44..0x46].copy_from_slice(&dm_size.to_le_bytes());
        dm[0x46..0x48].copy_from_slice(&(extra.len() as u16).to_le_bytes());
        if dm_size as usize >= 0x66 {
            dm[0x48..0x4c].copy_from_slice(&0x0001_8013u32.to_le_bytes());
            dm[0x4c..0x4e].copy_from_slice(&2u16.to_le_bytes());
            dm[0x56..0x58].copy_from_slice(&3u16.to_le_bytes());
            dm[0x64..0x66].copy_from_slice(&1u16.to_le_bytes());
        }
        if let Some(form_units) = form {
            if dm_size as usize >= DEVMODEW_POST_FORM_OFFSET {
                for (i, &u) in form_units.iter().take(CCH_DEVMODE_NAME).enumerate() {
                    let at = DEVMODEW_FORM_OFFSET + i * 2;
                    dm[at..at + 2].copy_from_slice(&u.to_le_bytes());
                }
            }
        }
        if dm_size as usize >= DEVMODEW_STD_SIZE {
            dm[0xa6..0xa8].copy_from_slice(&600u16.to_le_bytes());
            dm[0xa8..0xac].copy_from_slice(&32u32.to_le_bytes());
            dm[0xac..0xb0].copy_from_slice(&1920u32.to_le_bytes());
            dm[0xb0..0xb4].copy_from_slice(&1080u32.to_le_bytes());
            dm[0xd8..0xdc].copy_from_slice(&0xCAFE_BABEu32.to_le_bytes());
        }
        if dm_size as usize > DEVMODEW_STD_SIZE {
            for (i, b) in dm[DEVMODEW_STD_SIZE..dm_size as usize]
                .iter_mut()
                .enumerate()
            {
                *b = 0x50u8.wrapping_add(i as u8);
            }
        }
        dm[dm_size as usize..].copy_from_slice(extra);
        dm
    }

    fn build_dvtd16(
        driver: Option<&[u8]>,
        device: Option<&[u8]>,
        port: Option<&[u8]>,
        devmode: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; DVTD_HEADER_SIZE];
        let mut drv_off = 0u16;
        let mut dev_off = 0u16;
        let mut port_off = 0u16;
        let mut dm_off = 0u16;

        if let Some(s) = driver {
            drv_off = buf.len() as u16;
            buf.extend_from_slice(s);
            buf.push(0);
        }
        if let Some(s) = device {
            dev_off = buf.len() as u16;
            buf.extend_from_slice(s);
            buf.push(0);
        }
        if let Some(s) = port {
            port_off = buf.len() as u16;
            buf.extend_from_slice(s);
            buf.push(0);
        }
        if let Some(dm) = devmode {
            while buf.len() % 4 != 0 {
                buf.push(0);
            }
            dm_off = buf.len() as u16;
            buf.extend_from_slice(dm);
        }
        let total = buf.len() as u32;
        buf[0..4].copy_from_slice(&total.to_le_bytes());
        buf[4..6].copy_from_slice(&drv_off.to_le_bytes());
        buf[6..8].copy_from_slice(&dev_off.to_le_bytes());
        buf[8..10].copy_from_slice(&port_off.to_le_bytes());
        buf[10..12].copy_from_slice(&dm_off.to_le_bytes());
        buf
    }

    fn build_dvtd32(
        driver: Option<&[u16]>,
        device: Option<&[u16]>,
        port: Option<&[u16]>,
        devmode: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; DVTD_HEADER_SIZE];
        let mut drv_off = 0u16;
        let mut dev_off = 0u16;
        let mut port_off = 0u16;
        let mut dm_off = 0u16;

        for (src, slot) in [
            (driver, &mut drv_off),
            (device, &mut dev_off),
            (port, &mut port_off),
        ] {
            if let Some(s) = src {
                *slot = buf.len() as u16;
                for &u in s {
                    buf.extend_from_slice(&u.to_le_bytes());
                }
                buf.extend_from_slice(&0u16.to_le_bytes());
            }
        }
        if let Some(dm) = devmode {
            while buf.len() % 4 != 0 {
                buf.push(0);
            }
            dm_off = buf.len() as u16;
            buf.extend_from_slice(dm);
        }
        let total = buf.len() as u32;
        buf[0..4].copy_from_slice(&total.to_le_bytes());
        buf[4..6].copy_from_slice(&drv_off.to_le_bytes());
        buf[6..8].copy_from_slice(&dev_off.to_le_bytes());
        buf[8..10].copy_from_slice(&port_off.to_le_bytes());
        buf[10..12].copy_from_slice(&dm_off.to_le_bytes());
        buf
    }

    fn encode_utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn read_wide_z(buf: &[u8], off: usize) -> Vec<u16> {
        let mut out = Vec::new();
        let mut at = off;
        while at + 2 <= buf.len() {
            let u = u16::from_le_bytes([buf[at], buf[at + 1]]);
            if u == 0 {
                break;
            }
            out.push(u);
            at += 2;
        }
        out
    }

    fn read_ansi_z(buf: &[u8], off: usize) -> Vec<u8> {
        let end = buf[off..]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(buf.len() - off);
        buf[off..off + end].to_vec()
    }

    #[test]
    fn retail50_ole32_exports_bind_and_co_query_release_object_stays_wine_stub() {
        let f16_info: unsafe extern "win64" fn(*const u8, *mut u8) -> HRESULT = UtGetDvtd16Info;
        let f32_info: unsafe extern "win64" fn(*const u8, *mut u8) -> HRESULT = UtGetDvtd32Info;
        let f16_to_32: unsafe extern "win64" fn(*const u8, *const u8, *mut u8) -> HRESULT =
            UtConvertDvtd16toDvtd32;
        let f32_to_16: unsafe extern "win64" fn(*const u8, *const u8, *mut u8) -> HRESULT =
            UtConvertDvtd32toDvtd16;

        for (name, expected) in [
            ("UtGetDvtd16Info", f16_info as *const ()),
            ("UtGetDvtd32Info", f32_info as *const ()),
            ("UtConvertDvtd16toDvtd32", f16_to_32 as *const ()),
            ("UtConvertDvtd32toDvtd16", f32_to_16 as *const ()),
        ] {
            let ptr = crate::lookup("ole32.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name} must bind to retail50");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be a wine stub");
        }

        let withheld = crate::lookup("ole32.dll", "CoQueryReleaseObject")
            .expect("CoQueryReleaseObject wine stub");
        assert!(
            crate::is_wine_stub(withheld),
            "CoQueryReleaseObject must remain a withheld wine stub"
        );
    }

    #[test]
    fn round_trip_standard_unaligned_and_oem_mode() {
        unsafe {
            let extra = [
                0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC,
            ];
            let dm_a = build_devmode_a(
                b"HP LaserJet",
                Some(b"Letter"),
                DEVMODEA_STD_SIZE as u16,
                &extra,
            );
            let src16 = build_dvtd16(
                Some(b"winspool"),
                Some(b"HP LaserJet"),
                Some(b"LPT1:"),
                Some(&dm_a),
            );

            // Place input, DVTDINFO, and output at odd byte addresses with 0xA5 guard sentinels.
            let mut in16_padded = vec![0xA5u8; src16.len() + 2];
            in16_padded[1..1 + src16.len()].copy_from_slice(&src16);

            let mut info16_padded = [0xA5u8; DVTDINFO_SIZE + 2];
            assert_eq!(
                UtGetDvtd16Info(
                    in16_padded.as_ptr().add(1),
                    info16_padded.as_mut_ptr().add(1)
                ),
                S_OK
            );
            assert_eq!(info16_padded[0], 0xA5);
            assert_eq!(info16_padded[DVTDINFO_SIZE + 1], 0xA5);
            let info16 = read_dvtd_info(info16_padded.as_ptr().add(1)).unwrap();
            assert_eq!(info16.cch_drv_name, 9);
            assert_eq!(info16.cch_dev_name, 12);
            assert_eq!(info16.cch_port_name, 6);
            assert_eq!(info16.cb_convert_size, 300);

            let mut out32_padded = vec![0x5Au8; info16.cb_convert_size as usize + 2];
            assert_eq!(
                UtConvertDvtd16toDvtd32(
                    in16_padded.as_ptr().add(1),
                    info16_padded.as_ptr().add(1),
                    out32_padded.as_mut_ptr().add(1),
                ),
                S_OK
            );
            assert_eq!(out32_padded[0], 0x5A);
            assert_eq!(out32_padded[info16.cb_convert_size as usize + 1], 0x5A);
            let out32 = &out32_padded[1..1 + info16.cb_convert_size as usize];
            assert_eq!(rd_u32(out32, 0).unwrap(), 300);
            assert_eq!(rd_u16(out32, 4).unwrap(), 12);
            assert_eq!(rd_u16(out32, 6).unwrap(), 30);
            assert_eq!(rd_u16(out32, 8).unwrap(), 54);
            assert_eq!(rd_u16(out32, 10).unwrap(), 68);
            assert_eq!(read_wide_z(out32, 12), encode_utf16("winspool"));
            assert_eq!(read_wide_z(out32, 30), encode_utf16("HP LaserJet"));
            assert_eq!(read_wide_z(out32, 54), encode_utf16("LPT1:"));
            let dm32 = &out32[68..];
            assert_eq!(read_wide_z(dm32, 0), encode_utf16("HP LaserJet"));
            assert_eq!(rd_u16(dm32, 0x44).unwrap(), DEVMODEW_STD_SIZE as u16);
            assert_eq!(rd_u16(dm32, 0x46).unwrap(), extra.len() as u16);
            assert_eq!(read_wide_z(dm32, 0x66), encode_utf16("Letter"));
            assert_eq!(rd_u32(dm32, 0xd8).unwrap(), 0xCAFE_BABE);
            assert_eq!(
                &dm32[DEVMODEW_STD_SIZE..DEVMODEW_STD_SIZE + extra.len()],
                &extra
            );

            // Convert back 32 -> 16 under OEM File API mode, then restore ANSI.
            SetFileApisToOEM();
            let mut info32_padded = [0xC3u8; DVTDINFO_SIZE + 2];
            let hr_info32 = UtGetDvtd32Info(
                out32_padded.as_ptr().add(1),
                info32_padded.as_mut_ptr().add(1),
            );
            assert_eq!(hr_info32, S_OK);
            let info32 = read_dvtd_info(info32_padded.as_ptr().add(1)).unwrap();
            assert_eq!(info32.cch_drv_name, 9);
            assert_eq!(info32.cch_dev_name, 12);
            assert_eq!(info32.cch_port_name, 6);
            // 12 + 2*(9+12+6) = 66 -> align4 = 68; 68 + 0x9c (156) + 12 = 236.
            assert_eq!(info32.cb_convert_size, 236);

            let mut out16_padded = vec![0x3Cu8; info32.cb_convert_size as usize + 2];
            let hr_back = UtConvertDvtd32toDvtd16(
                out32_padded.as_ptr().add(1),
                info32_padded.as_ptr().add(1),
                out16_padded.as_mut_ptr().add(1),
            );
            SetFileApisToANSI();
            assert_eq!(hr_back, S_OK);
            assert_eq!(out16_padded[0], 0x3C);
            assert_eq!(out16_padded[info32.cb_convert_size as usize + 1], 0x3C);
            let out16 = &out16_padded[1..1 + info32.cb_convert_size as usize];
            assert_eq!(rd_u32(out16, 0).unwrap(), 208);
            assert_eq!(rd_u16(out16, 4).unwrap(), 12);
            assert_eq!(rd_u16(out16, 6).unwrap(), 21);
            assert_eq!(rd_u16(out16, 8).unwrap(), 33);
            assert_eq!(rd_u16(out16, 10).unwrap(), 40);
            assert_eq!(read_ansi_z(out16, 12), b"winspool");
            assert_eq!(read_ansi_z(out16, 21), b"HP LaserJet");
            assert_eq!(read_ansi_z(out16, 33), b"LPT1:");
            assert_eq!(&out16[40..40 + dm_a.len()], &dm_a[..]);
        }
    }

    #[test]
    fn compact_extended_and_header_only_variants() {
        unsafe {
            // 1. Header-only (no strings, no DEVMODE).
            let empty = build_dvtd16(None, None, None, None);
            let mut info = [0u8; DVTDINFO_SIZE];
            assert_eq!(UtGetDvtd16Info(empty.as_ptr(), info.as_mut_ptr()), S_OK);
            let parsed = read_dvtd_info(info.as_ptr()).unwrap();
            assert_eq!(parsed.cb_convert_size, 12);
            assert_eq!(parsed.cch_drv_name, 0);
            assert_eq!(parsed.cch_dev_name, 0);
            assert_eq!(parsed.cch_port_name, 0);
            let mut out = [0xEEu8; 12];
            assert_eq!(
                UtConvertDvtd16toDvtd32(empty.as_ptr(), info.as_ptr(), out.as_mut_ptr()),
                S_OK
            );
            assert_eq!(rd_u32(&out, 0).unwrap(), 12);
            assert_eq!(rd_u16(&out, 4).unwrap(), 0);
            assert_eq!(rd_u16(&out, 10).unwrap(), 0);

            // 2. Compact Win3.0 DEVMODEA (dmSize == 0x46, no dmFormName) -> DEVMODEW (0xdc).
            let extra = [0xDEu8, 0xAD, 0xBE, 0xEF];
            let compact_a = build_devmode_a(b"Win3Prn", None, DEVMODEA_FORM_OFFSET as u16, &extra);
            let dvtd_compact_a = build_dvtd16(None, Some(b"Win3Prn"), None, Some(&compact_a));
            assert_eq!(
                UtGetDvtd16Info(dvtd_compact_a.as_ptr(), info.as_mut_ptr()),
                S_OK
            );
            let info_ca = read_dvtd_info(info.as_ptr()).unwrap();
            let mut out_w = vec![0u8; info_ca.cb_convert_size as usize];
            assert_eq!(
                UtConvertDvtd16toDvtd32(dvtd_compact_a.as_ptr(), info.as_ptr(), out_w.as_mut_ptr()),
                S_OK
            );
            let dm_off = rd_u16(&out_w, 10).unwrap() as usize;
            assert_eq!(
                rd_u16(&out_w, dm_off + 0x44).unwrap(),
                DEVMODEW_STD_SIZE as u16
            );
            assert_eq!(rd_u16(&out_w, dm_off + 0x46).unwrap(), 4);
            assert_eq!(rd_u32(&out_w, dm_off + 0x48).unwrap(), 0x0001_8013);
            assert_eq!(
                &out_w[dm_off + DEVMODEW_STD_SIZE..dm_off + DEVMODEW_STD_SIZE + 4],
                &extra
            );

            // 3. Compact DEVMODEW (dmSize == 0x66, no dmFormName) -> DEVMODEA (0x9c).
            let compact_w = build_devmode_w(
                &encode_utf16("MiniW"),
                None,
                DEVMODEW_FORM_OFFSET as u16,
                &extra,
            );
            let dvtd_compact_w =
                build_dvtd32(None, None, Some(&encode_utf16("COM1:")), Some(&compact_w));
            assert_eq!(
                UtGetDvtd32Info(dvtd_compact_w.as_ptr(), info.as_mut_ptr()),
                S_OK
            );
            let info_cw = read_dvtd_info(info.as_ptr()).unwrap();
            let mut out_a = vec![0u8; info_cw.cb_convert_size as usize];
            assert_eq!(
                UtConvertDvtd32toDvtd16(dvtd_compact_w.as_ptr(), info.as_ptr(), out_a.as_mut_ptr()),
                S_OK
            );
            let dm_off_a = rd_u16(&out_a, 10).unwrap() as usize;
            assert_eq!(
                rd_u16(&out_a, dm_off_a + 0x24).unwrap(),
                DEVMODEA_STD_SIZE as u16
            );
            assert_eq!(
                &out_a[dm_off_a + DEVMODEA_STD_SIZE..dm_off_a + DEVMODEA_STD_SIZE + 4],
                &extra
            );

            // 4. Extended DEVMODEA (0xac) <-> DEVMODEW (0xec) round-trip.
            let ext_a = build_devmode_a(b"ExtPrn", Some(b"Legal"), 0x00ac, &extra);
            let dvtd_ext_a =
                build_dvtd16(Some(b"drv"), Some(b"ExtPrn"), Some(b"USB001"), Some(&ext_a));
            assert_eq!(
                UtGetDvtd16Info(dvtd_ext_a.as_ptr(), info.as_mut_ptr()),
                S_OK
            );
            let info_ea = read_dvtd_info(info.as_ptr()).unwrap();
            let mut out_ext_w = vec![0u8; info_ea.cb_convert_size as usize];
            assert_eq!(
                UtConvertDvtd16toDvtd32(dvtd_ext_a.as_ptr(), info.as_ptr(), out_ext_w.as_mut_ptr()),
                S_OK
            );
            let off_ew = rd_u16(&out_ext_w, 10).unwrap() as usize;
            assert_eq!(rd_u16(&out_ext_w, off_ew + 0x44).unwrap(), 0x00ec);
            assert_eq!(
                &out_ext_w[off_ew + DEVMODEW_STD_SIZE..off_ew + 0xec],
                &ext_a[DEVMODEA_STD_SIZE..0xac]
            );
            assert_eq!(&out_ext_w[off_ew + 0xec..off_ew + 0xec + 4], &extra);

            assert_eq!(UtGetDvtd32Info(out_ext_w.as_ptr(), info.as_mut_ptr()), S_OK);
            let info_ew = read_dvtd_info(info.as_ptr()).unwrap();
            let mut out_ext_a = vec![0u8; info_ew.cb_convert_size as usize];
            assert_eq!(
                UtConvertDvtd32toDvtd16(out_ext_w.as_ptr(), info.as_ptr(), out_ext_a.as_mut_ptr()),
                S_OK
            );
            let off_ea = rd_u16(&out_ext_a, 10).unwrap() as usize;
            assert_eq!(&out_ext_a[off_ea..off_ea + ext_a.len()], &ext_a[..]);
        }
    }

    #[test]
    fn utf8_devmode_retry_and_overflow_returns_e_unexpected() {
        unsafe {
            // Non-ASCII dmDeviceName & dmFormName expand to 33+ bytes over 32 WCHARs,
            // exercising the retail NUL-terminated retry path (0x1800ae5e7 / 0x1800ae691).
            let dev_w = encode_utf16("Pr\u{00e9}nt");
            let form_w = encode_utf16("A4-\u{00e9}");
            let dm_w = build_devmode_w(&dev_w, Some(&form_w), DEVMODEW_STD_SIZE as u16, &[]);
            let dvtd_w = build_dvtd32(Some(&encode_utf16("drv")), Some(&dev_w), None, Some(&dm_w));
            let mut info = [0u8; DVTDINFO_SIZE];
            assert_eq!(UtGetDvtd32Info(dvtd_w.as_ptr(), info.as_mut_ptr()), S_OK);
            let parsed = read_dvtd_info(info.as_ptr()).unwrap();
            let mut out_a = vec![0u8; parsed.cb_convert_size as usize];
            assert_eq!(
                UtConvertDvtd32toDvtd16(dvtd_w.as_ptr(), info.as_ptr(), out_a.as_mut_ptr()),
                S_OK
            );
            let dm_off = rd_u16(&out_a, 10).unwrap() as usize;
            assert_eq!(read_ansi_z(&out_a, dm_off), "Pr\u{00e9}nt".as_bytes());
            assert!(out_a[dm_off + 7..dm_off + 32].iter().all(|&b| b == 0));
            assert_eq!(
                read_ansi_z(&out_a, dm_off + DEVMODEA_FORM_OFFSET),
                "A4-\u{00e9}".as_bytes()
            );
            assert!(
                out_a[dm_off + DEVMODEA_FORM_OFFSET + 6..dm_off + DEVMODEA_POST_FORM_OFFSET]
                    .iter()
                    .all(|&b| b == 0)
            );

            // 20x U+00E9 (41 UTF-8 bytes > 32) overflows even after retry -> E_UNEXPECTED.
            let too_long: Vec<u16> = vec![0x00e9u16; 20];
            let dm_bad = build_devmode_w(&too_long, None, DEVMODEW_STD_SIZE as u16, &[]);
            let dvtd_bad = build_dvtd32(None, None, None, Some(&dm_bad));
            assert_eq!(UtGetDvtd32Info(dvtd_bad.as_ptr(), info.as_mut_ptr()), S_OK);
            let parsed_bad = read_dvtd_info(info.as_ptr()).unwrap();
            let mut sentinel_out = vec![0x77u8; parsed_bad.cb_convert_size as usize];
            assert_eq!(
                UtConvertDvtd32toDvtd16(
                    dvtd_bad.as_ptr(),
                    info.as_ptr(),
                    sentinel_out.as_mut_ptr()
                ),
                E_UNEXPECTED
            );
            assert!(sentinel_out.iter().all(|&b| b == 0x77));

            // Two 3-byte UTF-8 chars ("€€" + NUL = 7 bytes > 2*3 = 6 bytes) -> E_UNEXPECTED.
            let euro_w = encode_utf16("\u{20ac}\u{20ac}");
            let dvtd_euro = build_dvtd32(Some(&euro_w), None, None, None);
            assert_eq!(UtGetDvtd32Info(dvtd_euro.as_ptr(), info.as_mut_ptr()), S_OK);
            let parsed_euro = read_dvtd_info(info.as_ptr()).unwrap();
            let mut out_euro = vec![0x66u8; parsed_euro.cb_convert_size as usize];
            assert_eq!(
                UtConvertDvtd32toDvtd16(dvtd_euro.as_ptr(), info.as_ptr(), out_euro.as_mut_ptr()),
                E_UNEXPECTED
            );
            assert!(out_euro.iter().all(|&b| b == 0x66));
        }
    }

    #[test]
    fn rejects_invalid_pointers_readonly_pages_undersized_heap_and_corrupt_inputs() {
        unsafe {
            let valid16 = build_dvtd16(Some(b"drv"), Some(b"dev"), Some(b"LPT1:"), None);
            let valid32 = build_dvtd32(Some(&encode_utf16("drv")), None, None, None);
            let mut info = [0xA5u8; DVTDINFO_SIZE];

            // Null / bogus pointers.
            assert_eq!(UtGetDvtd16Info(null(), info.as_mut_ptr()), E_INVALIDARG);
            assert_eq!(UtGetDvtd16Info(valid16.as_ptr(), null_mut()), E_INVALIDARG);
            assert_eq!(
                UtGetDvtd16Info(0x1000usize as *const u8, info.as_mut_ptr()),
                E_INVALIDARG
            );
            assert_eq!(UtGetDvtd32Info(null(), info.as_mut_ptr()), E_INVALIDARG);
            assert_eq!(
                UtGetDvtd32Info(valid32.as_ptr(), 0x1000usize as *mut u8),
                E_INVALIDARG
            );
            assert!(info.iter().all(|&b| b == 0xA5));

            // Read-only output page must fail cleanly.
            let ro = VirtualAlloc(null_mut(), PAGE_SIZE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(ro, PAGE_SIZE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(UtGetDvtd16Info(valid16.as_ptr(), ro.cast()), E_INVALIDARG);
            assert_eq!(UtGetDvtd32Info(valid32.as_ptr(), ro.cast()), E_INVALIDARG);
            assert_eq!(UtGetDvtd16Info(valid16.as_ptr(), info.as_mut_ptr()), S_OK);
            assert_eq!(
                UtConvertDvtd16toDvtd32(valid16.as_ptr(), info.as_ptr(), ro.cast()),
                E_INVALIDARG
            );
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);

            // Undersized heap output rejected via combase::malloc::extent.
            let small_heap = CoTaskMemAlloc(12);
            assert!(!small_heap.is_null());
            assert_eq!(
                UtConvertDvtd16toDvtd32(valid16.as_ptr(), info.as_ptr(), small_heap.cast()),
                E_INVALIDARG
            );
            CoTaskMemFree(small_heap);

            // tdSize < 12, bad offsets (< 12 or >= tdSize), unterminated strings.
            let mut bad = valid16.clone();
            bad[0..4].copy_from_slice(&8u32.to_le_bytes());
            assert_eq!(
                UtGetDvtd16Info(bad.as_ptr(), info.as_mut_ptr()),
                E_INVALIDARG
            );

            let mut bad_off_low = valid16.clone();
            bad_off_low[4..6].copy_from_slice(&4u16.to_le_bytes());
            assert_eq!(
                UtGetDvtd16Info(bad_off_low.as_ptr(), info.as_mut_ptr()),
                E_INVALIDARG
            );

            let mut bad_off_hi = valid16.clone();
            bad_off_hi[4..6].copy_from_slice(&(valid16.len() as u16).to_le_bytes());
            assert_eq!(
                UtGetDvtd16Info(bad_off_hi.as_ptr(), info.as_mut_ptr()),
                E_INVALIDARG
            );

            let mut unterm = vec![0u8; 16];
            unterm[0..4].copy_from_slice(&16u32.to_le_bytes());
            unterm[4..6].copy_from_slice(&12u16.to_le_bytes());
            unterm[12..16].copy_from_slice(b"ABCD");
            assert_eq!(
                UtGetDvtd16Info(unterm.as_ptr(), info.as_mut_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                UtGetDvtd32Info(unterm.as_ptr(), info.as_mut_ptr()),
                E_INVALIDARG
            );

            // Truncated half-dmFormName DEVMODEA (dmSize == 0x50) rejected.
            let mut bad_dm = vec![0u8; 12 + 0x50];
            bad_dm[0..4].copy_from_slice(&((12 + 0x50) as u32).to_le_bytes());
            bad_dm[10..12].copy_from_slice(&12u16.to_le_bytes());
            bad_dm[12 + 0x24..12 + 0x26].copy_from_slice(&0x50u16.to_le_bytes());
            assert_eq!(
                UtGetDvtd16Info(bad_dm.as_ptr(), info.as_mut_ptr()),
                E_INVALIDARG
            );

            // Undersized cbConvertSize in DVTDINFO rejected without clobbering output.
            assert_eq!(UtGetDvtd16Info(valid16.as_ptr(), info.as_mut_ptr()), S_OK);
            let mut bad_info = info;
            bad_info[0..4].copy_from_slice(&16u32.to_le_bytes());
            let mut out = [0x99u8; 64];
            assert_eq!(
                UtConvertDvtd16toDvtd32(valid16.as_ptr(), bad_info.as_ptr(), out.as_mut_ptr()),
                E_INVALIDARG
            );
            assert!(out.iter().all(|&b| b == 0x99));
        }
    }
}
