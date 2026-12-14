//! Retail Windows 10/11 x64 `mscms.dll` display calibration refresh export
//! (`mscms::ramp196`):
//! - `InternalRefreshCalibration` (`ord #63`)
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! Corroborated across three retail Microsoft x64 `mscms.dll` images (static only):
//! - Windows 10 `10.0.17763.1075` (SHA-256
//!   `d0ffcbf8f52aa32b140462ae97d426c1d576d019a546b93583d157c7a84989fe`,
//!   `mscms.pdb` `0D367B5E368A5954EDA6A4F57B1C9F681`):
//!   `InternalRefreshCalibration` ord `#63`, RVA `0x8e20`; `vcgt` parser
//!   (`0x2ec25..0x2f255`); `ApplyCalibrationCurvesThroughGDI` (`0x520e..0x538c`,
//!   evaluating `clamp(curve(i / 255.0), 0.0, 1.0)`, `((y * 255.0 + 0.5) as u16) << 8`,
//!   and pushing to GDI `SetDeviceGammaRamp`).
//! - Windows 10 `10.0.19041.264` (SHA-256
//!   `72b1ee45b39de4927157d3ffcf0b943db43667bf911a7aea1598b7fcf7a898d5`,
//!   `mscms.pdb` `7F91B2DB8F87B5CB0B6134667F9475301`):
//!   `InternalRefreshCalibration` ord `#63`, RVA `0x9840`; monitor enum callback
//!   (`0x4510..0x4880`); `vcgt` parser (`0x3162c`).
//! - Windows 11 `10.0.26100.712` (SHA-256
//!   `3793e6240a299b54c724304fb0abd07f738ce206b5ee811810492873940075e7`,
//!   `mscms.pdb` `BBEBEA8CC6F387F0B6166F53AF84DDDA1`):
//!   `InternalRefreshCalibration` ord `#63`, RVA `0x1e440..0x1e761`;
//!   `CalibrationMonitorEnumCallback` (`0x469a0..0x46f00`);
//!   `InternalTranslateHMonitorToICMName` (`0xb70c..0xb82e`);
//!   `GetStandardCalibrationDataFromIccProfile` (`0x2bb38..0x2c280`);
//!   `GetDefaultCalibrationData` (`0x22cb8..0x22d50`);
//!   `ApplyAdapterConfiguration` (`0x1b9e0..0x1bccf`);
//!   `ApplyCalibrationCurvesThroughGDI` (`0xa9a0..0xad4d`);
//!   `ParameterizedCalibrationCurve::Evaluate` (`0x18ef0..0x18f82`);
//!   `UniformPointListCurve::Evaluate` (`0x19ec0..0x19f30`).
//!
//! # Verified x64 ABI & semantics
//! - Signature:
//!   `HRESULT WINAPI InternalRefreshCalibration(LPCWSTR pwszMonitorName, BOOL bIgnoreCalibrationState)`
//!   (`rcx`, `edx` -> `eax`).
//! - When `bIgnoreCalibrationState == FALSE`, queries `WcsGetCalibrationManagementState`.
//!   When `bIgnoreCalibrationState != FALSE`, calibration application is forced enabled.
//! - Rejects remote sessions (`GetSystemMetrics(SM_REMOTESESSION) != 0`) with `E_FAIL`.
//! - `pwszMonitorName`:
//!   - `NULL`: refreshes all active displays, returning the first failure `HRESULT` or `S_OK`.
//!   - Non-`NULL`: must be readable guest UTF-16 containing `{4D36E96E-E325-11CE-BFC1-08002BE10318}`
//!     (normalized from the GUID onward, case-insensitive) or equal to `"DISPLAY"` (case-insensitive,
//!     normalized to `"{4D36E96E-E325-11CE-BFC1-08002BE10318}\\0000"`). Otherwise returns
//!     `E_INVALIDARG` (`0x80070057`). If no active monitor matches, returns `E_INVALIDARG`.
//! - For each targeted active guest monitor:
//!   - Queries `WcsGetUsePerUserProfiles(icm_name, CLASS_MONITOR)` to pick `USER` vs `SYSTEM` scope,
//!     resolves the registered guest ICC profile via WCS associations/defaults, and parses its ICC
//!     `vcgt` tag:
//!     - Tag size `< 0x30` bytes, bad `'vcgt'` signature, unsupported type, `channels != 3`,
//!       `entries < 2`, `entry_size` not in `{1, 2}`, truncated table, or invalid formula bounds
//!       (`gamma <= 0`, `min`/`max` outside `[0, 1]`, `min >= max`) fail with
//!       `HRESULT_FROM_WIN32(ERROR_INVALID_PROFILE)` (`0x800707DB`) or `0x80070216` on overflow.
//!     - Table `vcgt` (type `0`): 1-byte (`v / 255.0`) or big-endian 2-byte (`v / 65535.0`)
//!       3-channel planar LUT evaluated via `UniformPointListCurve` linear interpolation.
//!     - Formula `vcgt` (type `1`): 9 big-endian `u16Fixed16` (`gamma`, `min`, `max` per channel)
//!       evaluated via Windows `ParameterizedCalibrationCurve`
//!       `((max - min) * x).powf(gamma * 2.2) + min`.
//!   - Quantizes each channel `0..256` at `x = i / 255.0` to `((clamp(y, 0, 1) * 255.0 + 0.5) as u16) << 8`
//!     and publishes the resulting guest-local LUT to `gdi32::set_display_calibration_gamma`
//!     (consumed by `gdi32::GetDeviceGammaRamp` and `win32u::NtGdiGetAppliedDeviceGammaRamp`),
//!     respecting KMT/DXGI exclusive display ownership (`E_ACCESSDENIED`) and never touching host
//!     display hardware.
//!   - When calibration management is disabled (`bIgnoreCalibrationState == FALSE` and
//!     `WcsGetCalibrationManagementState == FALSE`) or the registered ICC profile has no `vcgt`
//!     tag, clears the monitor's guest calibration sink back to linear identity (`S_OK`, or
//!     `E_ACCESSDENIED` if KMT exclusively owns the display).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::matrix::IccTags;
use super::*;
use crate::misc::gdi32;
use crate::user32::{guest, misc as user32_misc};

const S_OK: i32 = 0;
const E_FAIL: i32 = 0x8000_4005u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_ARITHMETIC_OVERFLOW: i32 = 0x8007_0216u32 as i32;
const HR_INVALID_PROFILE: i32 = 0x8007_07DBu32 as i32; // HRESULT_FROM_WIN32(ERROR_INVALID_PROFILE)

const SM_REMOTESESSION: i32 = 0x1000;
const SCOPE_SYSTEM: u32 = 0;
const SCOPE_USER: u32 = 1;
const CPT_ICC: u32 = 0;
const CPST_NONE: u32 = 4;

const MONITOR_CLASS_GUID_LOWER: &str = "{4d36e96e-e325-11ce-bfc1-08002be10318}";
const TAG_VCGT: u32 = u32::from_be_bytes(*b"vcgt");
const VCGT_MIN_BYTES: usize = 0x30;
const VCGT_TABLE_HEADER_BYTES: usize = 18;
const VCGT_TYPE_TABLE: u32 = 0;
const VCGT_TYPE_FORMULA: u32 = 1;
// Exact IEEE-754 __real@400ccccd multiplier from retail GetStandardCalibrationDataFromIccProfile
// (Win10 17763 RVA 0x2f1e3, Win11 26100 RVA 0x2c186).
const VCGT_FORMULA_GAMMA_SCALE: f32 = f32::from_bits(0x400c_cccd);

const MAX_ICC_BYTES: usize = 64 * 1024 * 1024;
const MAX_MONITOR_NAME_CHARS: usize = 1024;
const MAX_PROFILE_NAME_BYTES: u32 = 4096;

#[inline]
fn hresult_from_win32(code: u32) -> i32 {
    let signed = code as i32;
    if signed <= 0 {
        signed
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as i32
    }
}

#[inline]
fn read_be_u16_at(bytes: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*bytes.get(off)?, *bytes.get(off + 1)?]))
}

#[inline]
fn read_be_u32_at(bytes: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes([
        *bytes.get(off)?,
        *bytes.get(off + 1)?,
        *bytes.get(off + 2)?,
        *bytes.get(off + 3)?,
    ]))
}

#[inline]
fn decode_u16_fixed16(bytes: &[u8], off: usize) -> Option<f32> {
    let raw = read_be_u32_at(bytes, off)?;
    let hi = (raw >> 16) as f32;
    let lo = (raw & 0xFFFF) as f32;
    Some(hi + lo * (1.0f32 / 65536.0f32))
}

#[derive(Clone, Debug)]
enum VcgtCurves {
    /// Planar 3-channel uniform point list (`UniformPointListCurve`, >= 2 entries/channel).
    Table([Vec<f32>; 3]),
    /// Per-channel `(gamma_eff, a = max - min, c = min)` (`ParameterizedCalibrationCurve`).
    Formula([(f32, f32, f32); 3]),
}

impl VcgtCurves {
    fn evaluate(&self, channel: usize, x: f32) -> f32 {
        match self {
            VcgtCurves::Table(channels) => {
                // Matches UniformPointListCurve::Evaluate (Win11 26100 RVA 0x19ec0).
                let pts = &channels[channel];
                let n = pts.len();
                let scaled = x * ((n - 1) as f32);
                let (idx, frac) = if scaled <= 0.0 {
                    (0usize, 0.0f32)
                } else {
                    let i = scaled as usize;
                    if i >= n - 1 {
                        (n - 2, 1.0f32)
                    } else {
                        (i, scaled - (i as f32))
                    }
                };
                pts[idx] * (1.0 - frac) + pts[idx + 1] * frac
            }
            VcgtCurves::Formula(params) => {
                // Matches ParameterizedCalibrationCurve::Evaluate (Win11 26100 RVA 0x18ef0)
                // with parameters populated by GetStandardCalibrationDataFromIccProfile (0x2c186).
                let (gamma_eff, a, c) = params[channel];
                (a * x).powf(gamma_eff) + c
            }
        }
    }
}

fn parse_vcgt_tag(tag: &[u8]) -> Result<VcgtCurves, i32> {
    if tag.len() < VCGT_MIN_BYTES {
        return Err(HR_INVALID_PROFILE);
    }
    if read_be_u32_at(tag, 0) != Some(TAG_VCGT) {
        return Err(HR_INVALID_PROFILE);
    }
    let gamma_type = read_be_u32_at(tag, 8).ok_or(HR_INVALID_PROFILE)?;
    match gamma_type {
        VCGT_TYPE_TABLE => {
            let channels = read_be_u16_at(tag, 12).ok_or(HR_INVALID_PROFILE)?;
            let entries = read_be_u16_at(tag, 14).ok_or(HR_INVALID_PROFILE)? as usize;
            let entry_size = read_be_u16_at(tag, 16).ok_or(HR_INVALID_PROFILE)?;
            if channels != 3 || entries < 2 || !matches!(entry_size, 1 | 2) {
                return Err(HR_INVALID_PROFILE);
            }
            let payload_u64 = u64::from(channels)
                .checked_mul(entries as u64)
                .and_then(|n| n.checked_mul(u64::from(entry_size)))
                .ok_or(E_ARITHMETIC_OVERFLOW)?;
            if payload_u64 > u64::from(u32::MAX) {
                return Err(E_ARITHMETIC_OVERFLOW);
            }
            let payload_bytes = payload_u64 as usize;
            let end = VCGT_TABLE_HEADER_BYTES
                .checked_add(payload_bytes)
                .ok_or(HR_INVALID_PROFILE)?;
            if end > tag.len() {
                return Err(HR_INVALID_PROFILE);
            }

            let mut tables = [
                Vec::with_capacity(entries),
                Vec::with_capacity(entries),
                Vec::with_capacity(entries),
            ];
            let mut pos = VCGT_TABLE_HEADER_BYTES;
            for ch in &mut tables {
                if entry_size == 1 {
                    for _ in 0..entries {
                        ch.push(f32::from(tag[pos]) / 255.0f32);
                        pos += 1;
                    }
                } else {
                    for _ in 0..entries {
                        let w = u16::from_be_bytes([tag[pos], tag[pos + 1]]);
                        ch.push(f32::from(w) / 65535.0f32);
                        pos += 2;
                    }
                }
            }
            Ok(VcgtCurves::Table(tables))
        }
        VCGT_TYPE_FORMULA => {
            let mut params = [(0.0f32, 0.0f32, 0.0f32); 3];
            for (ch, slot) in params.iter_mut().enumerate() {
                let base = 12 + ch * 12;
                let gamma = decode_u16_fixed16(tag, base).ok_or(HR_INVALID_PROFILE)?;
                let min = decode_u16_fixed16(tag, base + 4).ok_or(HR_INVALID_PROFILE)?;
                let max = decode_u16_fixed16(tag, base + 8).ok_or(HR_INVALID_PROFILE)?;
                if !gamma.is_finite()
                    || !min.is_finite()
                    || !max.is_finite()
                    || gamma <= 0.0
                    || !(0.0..=1.0).contains(&min)
                    || !(0.0..=1.0).contains(&max)
                    || min >= max
                {
                    return Err(HR_INVALID_PROFILE);
                }
                *slot = (gamma * VCGT_FORMULA_GAMMA_SCALE, max - min, min);
            }
            Ok(VcgtCurves::Formula(params))
        }
        _ => Err(HR_INVALID_PROFILE),
    }
}

fn evaluate_vcgt_ramp(curves: &VcgtCurves) -> [u16; 768] {
    let mut ramp = [0u16; 768];
    for ch in 0..3usize {
        let base = ch * 256;
        for i in 0..256usize {
            let x = (i as f32) / 255.0f32;
            let y = curves.evaluate(ch, x);
            let clamped = if y.is_finite() {
                y.clamp(0.0f32, 1.0f32)
            } else {
                0.0f32
            };
            let byte = ((clamped * 255.0f32 + 0.5f32) as u16).min(255);
            ramp[base + i] = byte << 8;
        }
    }
    ramp
}

unsafe fn normalize_monitor_target(pwsz_monitor_name: LPCWSTR) -> Result<Option<String>, i32> {
    if pwsz_monitor_name.is_null() {
        return Ok(None);
    }
    let Some(raw) = guest::text(pwsz_monitor_name.cast(), false, MAX_MONITOR_NAME_CHARS) else {
        return Err(E_INVALIDARG);
    };
    let lower = raw.to_ascii_lowercase();
    if let Some(pos) = lower.find(MONITOR_CLASS_GUID_LOWER) {
        return Ok(Some(lower[pos..].to_string()));
    }
    if lower == "display" {
        return Ok(Some(format!("{MONITOR_CLASS_GUID_LOWER}\\0000")));
    }
    Err(E_INVALIDARG)
}

unsafe fn device_has_explicit_profile(scope: u32, key_lower: &str, dev_w: &[u16]) -> bool {
    let has_in_state = {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        let sys = g
            .device_associations
            .get(key_lower)
            .is_some_and(|list| !list.is_empty());
        if scope == SCOPE_USER {
            !g.settings.user_profiles(key_lower).is_empty() || sys
        } else {
            sys
        }
    };
    if has_in_state {
        return true;
    }
    let mut rec: ENUMTYPEW = std::mem::zeroed();
    rec.dw_size = std::mem::size_of::<ENUMTYPEW>() as u32;
    rec.dw_version = ENUM_TYPE_VERSION;
    rec.dw_fields = ET_DEVICENAME;
    rec.p_device_name = dev_w.as_ptr();
    let mut bytes: u32 = 0;
    if WcsEnumColorProfilesSize(scope, &rec, &mut bytes) != FALSE && bytes > 4 {
        return true;
    }
    scope == SCOPE_USER
        && WcsEnumColorProfilesSize(SCOPE_SYSTEM, &rec, &mut bytes) != FALSE
        && bytes > 4
}

unsafe fn query_wcs_default_profile(scope: u32, dev_w: &[u16]) -> Result<Option<String>, i32> {
    let mut cb: u32 = 0;
    if WcsGetDefaultColorProfileSize(scope, dev_w.as_ptr(), CPT_ICC, CPST_NONE, 0, &mut cb) == FALSE
    {
        let err = crate::teb::last_error();
        if err == 2016 {
            // ERROR_PROFILE_NOT_FOUND
            return Ok(None);
        }
        return Err(hresult_from_win32(err));
    }
    if cb < 2 || cb > MAX_PROFILE_NAME_BYTES || (cb & 1) != 0 {
        return Err(E_FAIL);
    }
    let mut buf = vec![0u16; (cb / 2) as usize];
    if WcsGetDefaultColorProfile(
        scope,
        dev_w.as_ptr(),
        CPT_ICC,
        CPST_NONE,
        0,
        cb,
        buf.as_mut_ptr(),
    ) == FALSE
    {
        return Err(hresult_from_win32(crate::teb::last_error()));
    }
    let name = strings::read_wide_z(buf.as_ptr(), buf.len());
    Ok((!name.is_empty()).then_some(name))
}

/// Resolves the registered guest ICC profile name for active display `source`
/// (`0`-based monitor index), checking the canonical ICM device name
/// (`{4d36e96e-e325-11ce-bfc1-08002be10318}\XXXX`) first and the full
/// `EnumDisplayDevicesW` `DeviceID` (`monitor\appl0001\{...}\XXXX`) second.
unsafe fn resolve_monitor_profile(source: u32) -> Result<Option<String>, i32> {
    let icm_name = format!("{MONITOR_CLASS_GUID_LOWER}\\{source:04}");
    let full_id = format!("monitor\\appl0001\\{icm_name}");

    for candidate in [&icm_name, &full_id] {
        let dev_w = strings::to_wide_z(candidate);
        let mut use_per_user: BOOL = FALSE;
        if WcsGetUsePerUserProfiles(dev_w.as_ptr(), CLASS_MONITOR, &mut use_per_user) == FALSE {
            return Err(hresult_from_win32(crate::teb::last_error()));
        }
        let scope = if use_per_user != FALSE {
            SCOPE_USER
        } else {
            SCOPE_SYSTEM
        };
        if device_has_explicit_profile(scope, candidate, &dev_w) {
            return query_wcs_default_profile(scope, &dev_w);
        }
    }
    Ok(None)
}

fn load_monitor_vcgt(profile_name: &str) -> Result<Option<VcgtCurves>, i32> {
    let Some((bytes, _)) = load_profile_bytes_from_path(profile_name) else {
        return Err(hresult_from_win32(ERROR_FILE_NOT_FOUND));
    };
    if bytes.len() > MAX_ICC_BYTES || !is_valid_icc_profile(&bytes) {
        return Err(HR_INVALID_PROFILE);
    }
    let tags = IccTags::parse(&bytes).ok_or(HR_INVALID_PROFILE)?;
    let Some(vcgt_raw) = tags.tag(TAG_VCGT) else {
        return Ok(None);
    };
    parse_vcgt_tag(vcgt_raw).map(Some)
}

unsafe fn refresh_one_monitor(source: u32, calibration_enabled: bool) -> i32 {
    let vcgt = match resolve_monitor_profile(source) {
        Ok(Some(profile_name)) => match load_monitor_vcgt(&profile_name) {
            Ok(curves) => curves,
            Err(hr) => return hr,
        },
        Ok(None) => None,
        Err(hr) => return hr,
    };

    let target_ramp = if calibration_enabled {
        vcgt.as_ref().map(evaluate_vcgt_ramp)
    } else {
        None
    };

    match gdi32::set_display_calibration_gamma(source, target_ramp) {
        Ok(()) => S_OK,
        Err(win32) => hresult_from_win32(win32),
    }
}

/// Retail Windows 10/11 `mscms.dll!InternalRefreshCalibration` (`ord #63`).
///
/// Refreshes guest-local display calibration LUTs from registered guest ICC
/// `vcgt` profiles (table type `0` and formula type `1`) into `gdi32`'s shared
/// per-display calibration gamma sink, respecting `WcsGetCalibrationManagementState`,
/// `bIgnoreCalibrationState`, per-user vs system WCS scope, and KMT/DXGI
/// exclusive display ownership without touching host display hardware.
pub unsafe extern "win64" fn InternalRefreshCalibration(
    pwsz_monitor_name: LPCWSTR,
    b_ignore_calibration_state: BOOL,
) -> i32 {
    let calibration_enabled = if b_ignore_calibration_state != FALSE {
        true
    } else {
        let mut enabled: BOOL = FALSE;
        if WcsGetCalibrationManagementState(&mut enabled) == FALSE {
            return hresult_from_win32(crate::teb::last_error());
        }
        enabled != FALSE
    };

    if user32_misc::GetSystemMetrics(SM_REMOTESESSION) != 0 {
        return E_FAIL;
    }

    let target = match normalize_monitor_target(pwsz_monitor_name) {
        Ok(target) => target,
        Err(hr) => return hr,
    };

    let monitors = crate::macos::display::monitors();
    if let Some(target_icm) = target {
        for source in 0..monitors.len() {
            let icm_name = format!("{MONITOR_CLASS_GUID_LOWER}\\{source:04}");
            if icm_name == target_icm {
                return refresh_one_monitor(source as u32, calibration_enabled);
            }
        }
        return E_INVALIDARG;
    }

    let mut first_err: Option<i32> = None;
    for source in 0..monitors.len() {
        let hr = refresh_one_monitor(source as u32, calibration_enabled);
        if hr < 0 && first_err.is_none() {
            first_err = Some(hr);
        }
    }
    first_err.unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::win32u;
    use std::ptr::{null, null_mut};

    const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_GUARD: u32 = 0x100;
    const ARM64_PAGE_SIZE: usize = 0x4000;

    fn identity_ramp() -> [u16; 768] {
        std::array::from_fn(|i| ((i & 0xFF) as u16) << 8)
    }

    fn build_icc_with_vcgt(vcgt_tag: Option<&[u8]>) -> Vec<u8> {
        let desc = make_desc_tag("Ramp196 Test Monitor");
        let cprt = make_text_tag("Ramp196 Test");
        let wtpt = make_xyz_tag(0.9642, 1.0, 0.8249);
        let rxyz = make_xyz_tag(0.4361, 0.2225, 0.0139);
        let gxyz = make_xyz_tag(0.3851, 0.7169, 0.0971);
        let bxyz = make_xyz_tag(0.1431, 0.0606, 0.7141);
        let trc = make_gamma_curv_tag(2.2);

        let mut tags: Vec<(u32, Vec<u8>)> = vec![
            (TAG_DESC, desc),
            (TAG_CPRT, cprt),
            (TAG_WTPT, wtpt),
            (TAG_RXYZ, rxyz),
            (TAG_GXYZ, gxyz),
            (TAG_BXYZ, bxyz),
            (TAG_RTRC, trc.clone()),
            (TAG_GTRC, trc.clone()),
            (TAG_BTRC, trc),
        ];
        if let Some(vcgt) = vcgt_tag {
            tags.push((TAG_VCGT, vcgt.to_vec()));
        }

        let header_and_table = 132 + tags.len() * 12;
        let mut total = header_and_table;
        for (_, body) in &tags {
            total += (body.len() + 3) & !3;
        }
        let mut buf = vec![0u8; total];
        buf[0..4].copy_from_slice(&(total as u32).to_be_bytes());
        buf[4..8].copy_from_slice(b"MSFT");
        buf[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
        buf[12..16].copy_from_slice(&CLASS_MONITOR.to_be_bytes());
        buf[16..20].copy_from_slice(&SPACE_RGB.to_be_bytes());
        buf[20..24].copy_from_slice(&SPACE_XYZ.to_be_bytes());
        buf[36..40].copy_from_slice(&ICC_SIGNATURE.to_be_bytes());
        buf[40..44].copy_from_slice(b"MSFT");
        buf[68..72].copy_from_slice(&0x0000_F6D6u32.to_be_bytes());
        buf[72..76].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        buf[76..80].copy_from_slice(&0x0000_D32Du32.to_be_bytes());
        buf[128..132].copy_from_slice(&(tags.len() as u32).to_be_bytes());

        let mut cur = header_and_table;
        for (idx, (sig, body)) in tags.iter().enumerate() {
            let ent = 132 + idx * 12;
            buf[ent..ent + 4].copy_from_slice(&sig.to_be_bytes());
            buf[ent + 4..ent + 8].copy_from_slice(&(cur as u32).to_be_bytes());
            buf[ent + 8..ent + 12].copy_from_slice(&(body.len() as u32).to_be_bytes());
            buf[cur..cur + body.len()].copy_from_slice(body);
            cur += (body.len() + 3) & !3;
        }
        buf
    }

    fn make_vcgt_table16(r: &[u16], g: &[u16], b: &[u16]) -> Vec<u8> {
        assert_eq!(r.len(), g.len());
        assert_eq!(r.len(), b.len());
        let mut out = Vec::with_capacity(18 + r.len() * 6);
        out.extend_from_slice(b"vcgt");
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&VCGT_TYPE_TABLE.to_be_bytes());
        out.extend_from_slice(&3u16.to_be_bytes());
        out.extend_from_slice(&(r.len() as u16).to_be_bytes());
        out.extend_from_slice(&2u16.to_be_bytes());
        for ch in [r, g, b] {
            for &v in ch {
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
        if out.len() < VCGT_MIN_BYTES {
            out.resize(VCGT_MIN_BYTES, 0);
        }
        out
    }

    fn make_vcgt_table8(r: &[u8], g: &[u8], b: &[u8]) -> Vec<u8> {
        assert_eq!(r.len(), g.len());
        assert_eq!(r.len(), b.len());
        let mut out = Vec::with_capacity(18 + r.len() * 3);
        out.extend_from_slice(b"vcgt");
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&VCGT_TYPE_TABLE.to_be_bytes());
        out.extend_from_slice(&3u16.to_be_bytes());
        out.extend_from_slice(&(r.len() as u16).to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        for ch in [r, g, b] {
            out.extend_from_slice(ch);
        }
        if out.len() < VCGT_MIN_BYTES {
            out.resize(VCGT_MIN_BYTES, 0);
        }
        out
    }

    fn encode_u16_fixed16(v: f32) -> [u8; 4] {
        let fixed = (v * 65536.0f32).round() as u32;
        fixed.to_be_bytes()
    }

    fn make_vcgt_formula(params: [(f32, f32, f32); 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(VCGT_MIN_BYTES);
        out.extend_from_slice(b"vcgt");
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&VCGT_TYPE_FORMULA.to_be_bytes());
        for (gamma, min, max) in params {
            out.extend_from_slice(&encode_u16_fixed16(gamma));
            out.extend_from_slice(&encode_u16_fixed16(min));
            out.extend_from_slice(&encode_u16_fixed16(max));
        }
        out
    }

    fn compose_ramps(public_ramp: &[u16; 768], private_ramp: &[u16; 768]) -> [u16; 768] {
        let mut out = [0u16; 768];
        for ch in 0..3usize {
            let base = ch * 256;
            for i in 0..256usize {
                let idx = usize::from(public_ramp[base + i] >> 8);
                out[base + i] = private_ramp[base + idx];
            }
        }
        out
    }

    #[test]
    fn vcgt_parser_rejects_malformed_tags_with_invalid_profile() {
        assert_eq!(parse_vcgt_tag(&[0u8; 47]).unwrap_err(), HR_INVALID_PROFILE);

        let mut bad_sig = [0u8; 48];
        bad_sig[0..4].copy_from_slice(b"bad!");
        assert_eq!(parse_vcgt_tag(&bad_sig).unwrap_err(), HR_INVALID_PROFILE);

        let mut bad_type = [0u8; 48];
        bad_type[0..4].copy_from_slice(b"vcgt");
        bad_type[8..12].copy_from_slice(&2u32.to_be_bytes());
        assert_eq!(parse_vcgt_tag(&bad_type).unwrap_err(), HR_INVALID_PROFILE);

        // Table: channels != 3, entries < 2, entry_size == 3, truncated payload.
        let mut bad_tbl = make_vcgt_table16(&[0, 65535], &[0, 65535], &[0, 65535]);
        bad_tbl[13] = 2; // channels = 2
        assert_eq!(parse_vcgt_tag(&bad_tbl).unwrap_err(), HR_INVALID_PROFILE);
        bad_tbl[13] = 3;
        bad_tbl[15] = 1; // entries = 1
        assert_eq!(parse_vcgt_tag(&bad_tbl).unwrap_err(), HR_INVALID_PROFILE);
        bad_tbl[15] = 2;
        bad_tbl[17] = 3; // entry_size = 3
        assert_eq!(parse_vcgt_tag(&bad_tbl).unwrap_err(), HR_INVALID_PROFILE);
        bad_tbl[17] = 2;
        bad_tbl[14..16].copy_from_slice(&100u16.to_be_bytes()); // exceeds 48 bytes
        assert_eq!(parse_vcgt_tag(&bad_tbl).unwrap_err(), HR_INVALID_PROFILE);

        // Formula: gamma == 0, min >= max, max > 1.
        let zero_gamma = make_vcgt_formula([(0.0, 0.0, 1.0), (1.0, 0.0, 1.0), (1.0, 0.0, 1.0)]);
        assert_eq!(parse_vcgt_tag(&zero_gamma).unwrap_err(), HR_INVALID_PROFILE);
        let bad_range = make_vcgt_formula([(1.0, 0.5, 0.5), (1.0, 0.0, 1.0), (1.0, 0.0, 1.0)]);
        assert_eq!(parse_vcgt_tag(&bad_range).unwrap_err(), HR_INVALID_PROFILE);
        let over_one = make_vcgt_formula([(1.0, 0.0, 1.25), (1.0, 0.0, 1.0), (1.0, 0.0, 1.0)]);
        assert_eq!(parse_vcgt_tag(&over_one).unwrap_err(), HR_INVALID_PROFILE);
    }

    #[test]
    fn internal_refresh_calibration_table_formula_scopes_guards_and_kmt_ownership() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mount = crate::path::tests::temp_mount(DEFAULT_COLOR_DIR_WIN);

        unsafe {
            let mut saved_cal_state: BOOL = FALSE;
            assert_eq!(WcsGetCalibrationManagementState(&mut saved_cal_state), TRUE);

            let icm_name = format!("{MONITOR_CLASS_GUID_LOWER}\\0000");
            let icm_w = strings::to_wide_z(&icm_name);
            let full_id = format!("MONITOR\\APPL0001\\{icm_name}");
            let full_id_w = strings::to_wide_z(&full_id);
            let display_w = strings::to_wide_z("DISPLAY");
            let disp1_w = strings::to_wide_z(r"\\.\DISPLAY1");

            // 1. Negative argument validation + 0x4000 guard-page boundary checks.
            for bad in [
                "",
                "BOGUS_MONITOR",
                r"\\.\DISPLAY1",
                "{4D36E96E-E325-11CE-BFC1-08002BE10318}\\9999",
            ] {
                let w = strings::to_wide_z(bad);
                assert_eq!(InternalRefreshCalibration(w.as_ptr(), TRUE), E_INVALIDARG);
            }
            assert_eq!(
                InternalRefreshCalibration(1usize as LPCWSTR, TRUE),
                E_INVALIDARG
            );

            let pages = VirtualAlloc(
                null_mut(),
                ARM64_PAGE_SIZE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pages.is_null());
            let mut old_prot: u32 = 0;
            assert_eq!(
                VirtualProtect(
                    pages.add(ARM64_PAGE_SIZE).cast(),
                    ARM64_PAGE_SIZE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            // Unterminated "DISPLAY" right at the 0x4000 PAGE_NOACCESS boundary.
            let straddle = pages.add(ARM64_PAGE_SIZE - 14);
            let disp_no_nul: Vec<u16> = "DISPLAY".encode_utf16().collect();
            std::ptr::copy_nonoverlapping(
                disp_no_nul.as_ptr().cast::<u8>(),
                straddle,
                disp_no_nul.len() * 2,
            );
            assert_eq!(
                InternalRefreshCalibration(straddle.cast::<u16>(), TRUE),
                E_INVALIDARG
            );
            // Also verify PAGE_GUARD at 0x4000 boundary.
            assert_eq!(
                VirtualProtect(
                    pages.add(ARM64_PAGE_SIZE).cast(),
                    ARM64_PAGE_SIZE,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(
                InternalRefreshCalibration(straddle.cast::<u16>(), TRUE),
                E_INVALIDARG
            );
            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);

            // 2. Install real guest ICC vcgt profiles in isolated VFS mount.
            let vcgt16 = make_vcgt_table16(
                &[0x0000, 0x2000, 0x4000, 0x8000, 0xC000],
                &[0x1000, 0x3000, 0x6000, 0x9000, 0xD000],
                &[0x0000, 0x4000, 0x8000, 0xB000, 0xE000],
            );
            let expected16 = evaluate_vcgt_ramp(&parse_vcgt_tag(&vcgt16).unwrap());
            assert_ne!(expected16, identity_ramp());

            let vcgt8 = make_vcgt_table8(
                &[0, 64, 128, 192],
                &[16, 80, 144, 208],
                &[32, 96, 160, 224],
            );
            let expected8 = evaluate_vcgt_ramp(&parse_vcgt_tag(&vcgt8).unwrap());
            assert_ne!(expected8, expected16);

            let vcgt_formula =
                make_vcgt_formula([(0.5, 0.05, 0.90), (0.75, 0.0, 0.85), (1.0, 0.10, 0.95)]);
            let expected_formula = evaluate_vcgt_ramp(&parse_vcgt_tag(&vcgt_formula).unwrap());
            assert_ne!(expected_formula, identity_ramp());

            let mut corrupt_vcgt = make_vcgt_table16(&[0, 65535], &[0, 65535], &[0, 65535]);
            corrupt_vcgt[13] = 2; // invalid channel count != 3

            let f_tbl16 = "ramp196_tbl16.icc";
            let f_tbl8 = "ramp196_tbl8.icc";
            let f_form = "ramp196_form.icc";
            let f_bad = "ramp196_bad.icc";
            let f_novcgt = "ramp196_novcgt.icc";

            for (name, bytes) in [
                (f_tbl16, build_icc_with_vcgt(Some(&vcgt16))),
                (f_tbl8, build_icc_with_vcgt(Some(&vcgt8))),
                (f_form, build_icc_with_vcgt(Some(&vcgt_formula))),
                (f_bad, build_icc_with_vcgt(Some(&corrupt_vcgt))),
                (f_novcgt, build_icc_with_vcgt(None)),
            ] {
                std::fs::write(mount.root.join(name), &bytes).unwrap();
                let win_path = strings::to_wide_z(&format!("{DEFAULT_COLOR_DIR_WIN}\\{name}"));
                assert_eq!(InstallColorProfileW(null(), win_path.as_ptr()), TRUE);
            }

            let w_tbl16 = strings::to_wide_z(f_tbl16);
            let w_tbl8 = strings::to_wide_z(f_tbl8);
            let w_form = strings::to_wide_z(f_form);
            let w_bad = strings::to_wide_z(f_bad);
            let w_novcgt = strings::to_wide_z(f_novcgt);

            // 3. Positive 16-bit table vcgt -> observable via GetDeviceGammaRamp & font73.
            assert_eq!(WcsSetCalibrationManagementState(TRUE), TRUE);
            assert_eq!(WcsSetUsePerUserProfiles(icm_w.as_ptr(), CLASS_MONITOR, FALSE), TRUE);
            assert_eq!(
                WcsAssociateColorProfileWithDevice(SCOPE_SYSTEM, w_tbl16.as_ptr(), icm_w.as_ptr()),
                TRUE
            );
            assert_eq!(InternalRefreshCalibration(icm_w.as_ptr(), FALSE), S_OK);

            let dc_disp = gdi32::CreateDCW(display_w.as_ptr(), null(), null(), null());
            let dc_disp1 = gdi32::CreateDCW(disp1_w.as_ptr(), disp1_w.as_ptr(), null(), null());
            let dc_mem = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc_disp, 0);
            assert_ne!(dc_disp1, 0);
            assert_ne!(dc_mem, 0);

            let mut got = [0u16; 768];
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
            assert_eq!(got, expected16);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp1, got.as_mut_ptr()), TRUE);
            assert_eq!(got, expected16);
            assert_eq!(
                win32u::NtGdiGetAppliedDeviceGammaRamp(dc_disp1, got.as_mut_ptr()),
                TRUE
            );
            assert_eq!(got, expected16);

            // Compose with font73 private ramp: applied[c][i] = priv[c][calibrated[c][i] >> 8].
            let mut priv_ramp = [0u16; 768];
            for ch in 0..3usize {
                let delta = (ch as u16 + 1) * 0x0300;
                for i in 0..256usize {
                    priv_ramp[ch * 256 + i] = ((i as u16) << 8).saturating_add(delta);
                }
            }
            assert_eq!(
                win32u::NtGdiSetPrivateDeviceGammaRamp(dc_disp1, priv_ramp.as_ptr(), TRUE),
                TRUE
            );
            assert_eq!(
                win32u::NtGdiGetAppliedDeviceGammaRamp(dc_disp1, got.as_mut_ptr()),
                TRUE
            );
            assert_eq!(got, compose_ramps(&expected16, &priv_ramp));
            let ident = identity_ramp();
            assert_eq!(
                win32u::NtGdiSetPrivateDeviceGammaRamp(dc_disp1, ident.as_ptr(), TRUE),
                TRUE
            );

            // Memory DC remains unaffected (identity).
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_mem, got.as_mut_ptr()), TRUE);
            assert_eq!(got, ident);

            // 4. Calibration disabled + bIgnoreCalibrationState=FALSE resets to identity;
            //    bIgnoreCalibrationState=TRUE bypasses disabled state and applies vcgt.
            assert_eq!(WcsSetCalibrationManagementState(FALSE), TRUE);
            assert_eq!(InternalRefreshCalibration(full_id_w.as_ptr(), FALSE), S_OK);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
            assert_eq!(got, ident);

            assert_eq!(InternalRefreshCalibration(display_w.as_ptr(), TRUE), S_OK);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
            assert_eq!(got, expected16);

            // 5. Per-user scope selects 8-bit table vcgt; disabling per-user reverts to system.
            assert_eq!(WcsSetCalibrationManagementState(TRUE), TRUE);
            assert_eq!(WcsSetUsePerUserProfiles(icm_w.as_ptr(), CLASS_MONITOR, TRUE), TRUE);
            assert_eq!(
                WcsAssociateColorProfileWithDevice(SCOPE_USER, w_tbl8.as_ptr(), icm_w.as_ptr()),
                TRUE
            );
            assert_eq!(InternalRefreshCalibration(null(), FALSE), S_OK);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
            assert_eq!(got, expected8);

            assert_eq!(WcsSetUsePerUserProfiles(icm_w.as_ptr(), CLASS_MONITOR, FALSE), TRUE);
            assert_eq!(InternalRefreshCalibration(icm_w.as_ptr(), FALSE), S_OK);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
            assert_eq!(got, expected16);

            // 6. Formula vcgt via DISPLAY alias matches retail Windows formula math.
            assert_eq!(
                WcsAssociateColorProfileWithDevice(SCOPE_SYSTEM, w_form.as_ptr(), icm_w.as_ptr()),
                TRUE
            );
            assert_eq!(InternalRefreshCalibration(display_w.as_ptr(), FALSE), S_OK);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
            assert_eq!(got, expected_formula);

            // 7. Corrupt vcgt fails with HR_INVALID_PROFILE without clobbering applied ramp.
            assert_eq!(
                WcsAssociateColorProfileWithDevice(SCOPE_SYSTEM, w_bad.as_ptr(), icm_w.as_ptr()),
                TRUE
            );
            assert_eq!(
                InternalRefreshCalibration(icm_w.as_ptr(), FALSE),
                HR_INVALID_PROFILE
            );
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
            assert_eq!(got, expected_formula);

            // Restore valid formula profile as active default.
            assert_eq!(
                WcsDisassociateColorProfileFromDevice(SCOPE_SYSTEM, w_bad.as_ptr(), icm_w.as_ptr()),
                TRUE
            );
            assert_eq!(InternalRefreshCalibration(icm_w.as_ptr(), FALSE), S_OK);

            // 8. KMT exclusive ownership blocks calibration overwrite (E_ACCESSDENIED) and
            //    KMT gamma takes precedence until device teardown.
            let mut open_pkt = [0u8; 24];
            open_pkt[0..8].copy_from_slice(&(dc_disp as u64).to_le_bytes());
            if win32u::NtGdiDdDDIOpenAdapterFromHdc(open_pkt.as_mut_ptr()) == 0 {
                let adapter = u32::from_le_bytes([
                    open_pkt[8],
                    open_pkt[9],
                    open_pkt[10],
                    open_pkt[11],
                ]);
                let source = u32::from_le_bytes([
                    open_pkt[20],
                    open_pkt[21],
                    open_pkt[22],
                    open_pkt[23],
                ]);
                let mut dev_pkt = [0u8; 64];
                dev_pkt[0..4].copy_from_slice(&adapter.to_le_bytes());
                assert_eq!(win32u::kmt::NtGdiDdDDICreateDevice(dev_pkt.as_mut_ptr()), 0);
                let device = u32::from_le_bytes([
                    dev_pkt[12],
                    dev_pkt[13],
                    dev_pkt[14],
                    dev_pkt[15],
                ]);
                let mode: u32 = 2; // D3DKMT_VIDPNSOURCEOWNER_EXCLUSIVE
                let own_pkt = [
                    u64::from(device),
                    std::ptr::addr_of!(mode) as u64,
                    std::ptr::addr_of!(source) as u64,
                    1u64,
                ];
                assert_eq!(
                    win32u::kmt::NtGdiDdDDISetVidPnSourceOwner(own_pkt.as_ptr().cast()),
                    0
                );

                // Calibration refresh must respect exclusive ownership.
                assert_eq!(
                    InternalRefreshCalibration(icm_w.as_ptr(), TRUE),
                    E_ACCESSDENIED
                );

                // KMT gamma takes precedence over shared display calibration sink.
                let kmt_curve: [u16; 768] = std::array::from_fn(|i| ((i & 0xFF) as u16) * 129);
                let mut g_pkt = [0u8; 32];
                g_pkt[0..4].copy_from_slice(&device.to_le_bytes());
                g_pkt[4..8].copy_from_slice(&source.to_le_bytes());
                g_pkt[8..12].copy_from_slice(&2u32.to_le_bytes());
                g_pkt[16..24].copy_from_slice(&(kmt_curve.as_ptr() as u64).to_le_bytes());
                g_pkt[24..28].copy_from_slice(&1536u32.to_le_bytes());
                assert_eq!(win32u::kmt::NtGdiDdDDISetGammaRamp(g_pkt.as_ptr()), 0);

                assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
                assert_eq!(got, kmt_curve);
                assert_eq!(
                    win32u::NtGdiGetAppliedDeviceGammaRamp(dc_disp, got.as_mut_ptr()),
                    TRUE
                );
                assert_eq!(got, kmt_curve);

                // Teardown releases exclusive ownership -> calibration ramp becomes visible again.
                assert_eq!(
                    win32u::kmt::NtGdiDdDDIDestroyDevice((&device as *const u32).cast()),
                    0
                );
                assert_eq!(
                    win32u::NtGdiDdDDICloseAdapter((&adapter as *const u32).cast()),
                    0
                );
                assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
                assert_eq!(got, expected_formula);
            }

            // 9. Valid ICC profile without vcgt resets display back to linear identity.
            assert_eq!(
                WcsAssociateColorProfileWithDevice(
                    SCOPE_SYSTEM,
                    w_novcgt.as_ptr(),
                    icm_w.as_ptr()
                ),
                TRUE
            );
            assert_eq!(InternalRefreshCalibration(icm_w.as_ptr(), FALSE), S_OK);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc_disp, got.as_mut_ptr()), TRUE);
            assert_eq!(got, ident);

            // Cleanup all guest associations, profiles, calibration state, and DCs.
            for w in [&w_novcgt, &w_form, &w_tbl16] {
                let _ = WcsDisassociateColorProfileFromDevice(
                    SCOPE_SYSTEM,
                    w.as_ptr(),
                    icm_w.as_ptr(),
                );
            }
            let _ = WcsDisassociateColorProfileFromDevice(
                SCOPE_USER,
                w_tbl8.as_ptr(),
                icm_w.as_ptr(),
            );
            for w in [&w_tbl16, &w_tbl8, &w_form, &w_bad, &w_novcgt] {
                let _ = UninstallColorProfileW(null(), w.as_ptr(), TRUE);
            }
            assert_eq!(WcsSetCalibrationManagementState(saved_cal_state), TRUE);
            assert_eq!(gdi32::set_display_calibration_gamma(0, None), Ok(()));
            assert_eq!(gdi32::DeleteDC(dc_mem), TRUE);
            assert_eq!(gdi32::DeleteDC(dc_disp1), TRUE);
            assert_eq!(gdi32::DeleteDC(dc_disp), TRUE);
        }
    }
}
