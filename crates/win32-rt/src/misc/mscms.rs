// Ported from Wine 11.23 dlls/mscms/ (LGPL-2.1-or-later)
//! mscms.dll: Windows Color Management System (ICM / WCS) with a pure-Rust
//! ICC v2/v4 profile parser, built-in IEC 61966-2-1 sRGB ICC profile, and
//! matrix/TRC/LUT color transform engine (`TranslateColors`, `TranslateBitmapBits`).

use crate::kernel32::memory::GlobalAlloc;
use crate::path as vfs;
use crate::strings;
use crate::teb::set_last_error;
use crate::types::err::{
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
};
use crate::types::*;
use crate::user32::LPARAM;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

mod channels;
mod auth175;
mod colors187;
mod ramp196;
// @exports InternalRefreshCalibration
pub use ramp196::InternalRefreshCalibration;
// @exports InternalGetPS2PreviewCRD
pub use colors187::InternalGetPS2PreviewCRD;
pub use auth175::WcsGpCanInstallOrUninstallProfiles;
// @exports WcsGpCanInstallOrUninstallProfiles
// @exports WcsCheckColors
pub use self::channels::{WcsCheckColors, WcsTranslateColors};
crate::win64_bridge!(fn WcsTranslateColors(HANDLE, u32, u32, u32, u32, *const u8, u32, u32, u32, *mut u8) -> BOOL);
mod catalog;
pub(super) use self::catalog::{device_has_profile, update_legacy};
mod matrix;
mod postscript;
mod retail;
pub use self::retail::*;
// @exports InternalGetPS2CSAFromLCS InternalGetPS2ColorRenderingDictionary InternalGetPS2ColorSpaceArray
// @exports InternalGetDeviceConfig InternalSetDeviceConfig InternalWcsAssociateColorProfileWithDevice
// @exports DeviceRenameEvent OpenDisplay CloseDisplay DccwGetGamutSize
// @exports DccwCreateDisplayProfileAssociationList DccwReleaseDisplayProfileAssociationList
// @exports DccwGetDisplayProfileAssociationList DccwSetDisplayProfileAssociationList
// @exports ColorCplInitialize ColorCplUninitialize ColorCplGetDefaultProfileScope ColorCplGetDefaultRenderingIntentScope
// @exports ColorCplGetProfileProperties ColorCplReleaseProfileProperties ColorCplSetUsePerUserProfiles
// @exports ColorCplHasSystemWideAssociationListChanged ColorCplResetSystemWideAssociationListChangedWarning
// @exports ColorCplOverwritePerUserAssociationList ColorCplMergeAssociationLists ColorCplSaveAssociationList ColorCplLoadAssociationList
mod wcs;
// @exports WcsGetDefaultColorProfileSize WcsGetDefaultColorProfile WcsGetDefaultRenderingIntent WcsSetDefaultRenderingIntent
// @exports WcsSetDefaultColorProfile WcsGetUsePerUserProfiles WcsSetUsePerUserProfiles WcsGetCalibrationManagementState WcsSetCalibrationManagementState
// @exports WcsAssociateColorProfileWithDevice WcsDisassociateColorProfileFromDevice WcsEnumColorProfiles WcsEnumColorProfilesSize
pub use self::wcs::*;
mod spool;
// @exports SpoolerCopyFileEvent
pub use self::spool::{GenerateCopyFilePaths, SpoolerCopyFileEvent};
crate::win64_bridge!(fn GenerateCopyFilePaths(LPCWSTR, LPCWSTR, *const u8, u32, LPWSTR, *mut u32, LPWSTR, *mut u32, u32) -> u32);
pub(super) use self::matrix::GdiMapper;

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "WcsTranslateColors", ptr: crate::Ptr(crate::bridge_entry!(WcsTranslateColors)) },
    crate::Export { name: "GenerateCopyFilePaths", ptr: crate::Ptr(crate::bridge_entry!(GenerateCopyFilePaths)) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (62, "InternalGetPS2PreviewCRD"),
    (63, "InternalRefreshCalibration"),
    (99, "WcsGpCanInstallOrUninstallProfiles"),
];

// ---------------------------------------------------------------------------
// Constants & Struct Layouts (<icm.h>, <wingdi.h>)
// ---------------------------------------------------------------------------

const ERROR_INVALID_PROFILE: u32 = 2011;
const ERROR_INVALID_TRANSFORM: u32 = 2020;

pub const PROFILE_FILENAME: u32 = 1;
pub const PROFILE_MEMBUFFER: u32 = 2;

pub const PROFILE_READ: u32 = 1;
pub const PROFILE_READWRITE: u32 = 2;

pub const ENUM_TYPE_VERSION: u32 = 0x0300;

pub const ET_DEVICENAME: u32 = 0x0000_0001;
pub const ET_CMMTYPE: u32 = 0x0000_0010;
pub const ET_CLASS: u32 = 0x0000_0020;
pub const ET_DATACOLORSPACE: u32 = 0x0000_0040;
pub const ET_CONNECTIONSPACE: u32 = 0x0000_0080;
pub const ET_SIGNATURE: u32 = 0x0000_0100;
pub const ET_PLATFORM: u32 = 0x0000_0200;
pub const ET_PROFILEFLAGS: u32 = 0x0000_0400;
pub const ET_MANUFACTURER: u32 = 0x0000_0800;
pub const ET_MODEL: u32 = 0x0000_1000;
pub const ET_ATTRIBUTES: u32 = 0x0000_2000;
pub const ET_RENDERINGINTENT: u32 = 0x0000_4000;
pub const ET_CREATOR: u32 = 0x0000_8000;

pub const LCS_CALIBRATED_RGB: u32 = 0x0000_0000;
pub const LCS_sRGB: u32 = 0x7352_4742; // 'sRGB'
pub const LCS_WINDOWS_COLOR_SPACE: u32 = 0x5769_6E20; // 'Win '

pub const ICC_SIGNATURE: u32 = u32::from_be_bytes(*b"acsp");
pub const CLASS_MONITOR: u32 = u32::from_be_bytes(*b"mntr");
pub const SPACE_XYZ: u32 = u32::from_be_bytes(*b"XYZ ");
pub const SPACE_LAB: u32 = u32::from_be_bytes(*b"Lab ");
pub const SPACE_RGB: u32 = u32::from_be_bytes(*b"RGB ");
pub const SPACE_GRAY: u32 = u32::from_be_bytes(*b"GRAY");
pub const SPACE_CMYK: u32 = u32::from_be_bytes(*b"CMYK");

// ICC tag signatures
const TAG_DESC: u32 = u32::from_be_bytes(*b"desc");
const TAG_CPRT: u32 = u32::from_be_bytes(*b"cprt");
const TAG_WTPT: u32 = u32::from_be_bytes(*b"wtpt");
const TAG_RXYZ: u32 = u32::from_be_bytes(*b"rXYZ");
const TAG_GXYZ: u32 = u32::from_be_bytes(*b"gXYZ");
const TAG_BXYZ: u32 = u32::from_be_bytes(*b"bXYZ");
const TAG_RTRC: u32 = u32::from_be_bytes(*b"rTRC");
const TAG_GTRC: u32 = u32::from_be_bytes(*b"gTRC");
const TAG_BTRC: u32 = u32::from_be_bytes(*b"bTRC");
const TAG_KTRC: u32 = u32::from_be_bytes(*b"kTRC");
const TAG_NCL2: u32 = u32::from_be_bytes(*b"ncl2");

// COLORTYPE
pub const COLOR_GRAY: u32 = 1;
pub const COLOR_RGB: u32 = 2;
pub const COLOR_XYZ: u32 = 3;
pub const COLOR_YXY: u32 = 4;
pub const COLOR_LAB: u32 = 5;
pub const COLOR_3_CHANNEL: u32 = 6;
pub const COLOR_CMYK: u32 = 7;

// BMFORMAT
pub const BM_x555RGB: u32 = 0x0000;
pub const BM_565RGB: u32 = 0x0001;
pub const BM_RGBTRIPLETS: u32 = 0x0002; // memory [B, G, R] (GDI RGBTRIPLE)
pub const BM_BGRTRIPLETS: u32 = 0x0004; // memory [R, G, B]
pub const BM_xRGBQUADS: u32 = 0x0008; // memory [B, G, R, x] (GDI RGBQUAD)
pub const BM_10b_RGB: u32 = 0x0009;
pub const BM_16b_RGB: u32 = 0x000a;
pub const BM_xBGRQUADS: u32 = 0x0010; // memory [R, G, B, x]
pub const BM_CMYKQUADS: u32 = 0x0020;
pub const BM_GRAY: u32 = 0x0209;
pub const BM_KYMCQUADS: u32 = 0x0305;
pub const BM_16b_GRAY: u32 = 0x0505;
pub const BM_32b_scRGB: u32 = 0x0601;
pub const BM_32b_scARGB: u32 = 0x0602;
pub const BM_R10G10B10A2: u32 = 0x0701;
pub const BM_R16G16B16A16_FLOAT: u32 = 0x0703;

const CMM_WIN_VERSION: u32 = 0;
const CMM_IDENT: u32 = 1;
const CMM_DRIVER_VERSION: u32 = 2;
const CMM_DLL_VERSION: u32 = 3;
const CMM_VERSION: u32 = 4;
const CMM_DESCRIPTION: u32 = 5;

const DEFAULT_COLOR_DIR_WIN: &str = "C:\\Windows\\System32\\spool\\drivers\\color";
const DEFAULT_SRGB_FILENAME: &str = "sRGB Color Space Profile.icm";

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CIEXYZ {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PROFILEHEADER {
    pub ph_size: u32,
    pub ph_cmm_type: u32,
    pub ph_version: u32,
    pub ph_class: u32,
    pub ph_data_color_space: u32,
    pub ph_connection_space: u32,
    pub ph_date_time: [u32; 3],
    pub ph_signature: u32,
    pub ph_platform: u32,
    pub ph_profile_flags: u32,
    pub ph_manufacturer: u32,
    pub ph_model: u32,
    pub ph_attributes: [u32; 2],
    pub ph_rendering_intent: u32,
    pub ph_illuminant: CIEXYZ,
    pub ph_creator: u32,
    pub ph_reserved: [u8; 44],
}
const _: () = assert!(std::mem::size_of::<PROFILEHEADER>() == 128);

impl Default for PROFILEHEADER {
    fn default() -> Self {
        Self {
            ph_size: 0,
            ph_cmm_type: 0,
            ph_version: 0,
            ph_class: 0,
            ph_data_color_space: 0,
            ph_connection_space: 0,
            ph_date_time: [0; 3],
            ph_signature: 0,
            ph_platform: 0,
            ph_profile_flags: 0,
            ph_manufacturer: 0,
            ph_model: 0,
            ph_attributes: [0; 2],
            ph_rendering_intent: 0,
            ph_illuminant: CIEXYZ::default(),
            ph_creator: 0,
            ph_reserved: [0; 44],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROFILE {
    pub dw_type: u32,
    pub p_profile_data: *mut c_void,
    pub cb_data_size: u32,
}
const _: () = assert!(std::mem::size_of::<PROFILE>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ENUMTYPEA {
    pub dw_size: u32,
    pub dw_version: u32,
    pub dw_fields: u32,
    pub p_device_name: LPCSTR,
    pub dw_media_type: u32,
    pub dw_dithering_mode: u32,
    pub dw_resolution: [u32; 2],
    pub dw_cmm_type: u32,
    pub dw_class: u32,
    pub dw_data_color_space: u32,
    pub dw_connection_space: u32,
    pub dw_signature: u32,
    pub dw_platform: u32,
    pub dw_profile_flags: u32,
    pub dw_manufacturer: u32,
    pub dw_model: u32,
    pub dw_attributes: [u32; 2],
    pub dw_rendering_intent: u32,
    pub dw_creator: u32,
    pub dw_device_class: u32,
}
const _: () = assert!(std::mem::size_of::<ENUMTYPEA>() == 96);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ENUMTYPEW {
    pub dw_size: u32,
    pub dw_version: u32,
    pub dw_fields: u32,
    pub p_device_name: LPCWSTR,
    pub dw_media_type: u32,
    pub dw_dithering_mode: u32,
    pub dw_resolution: [u32; 2],
    pub dw_cmm_type: u32,
    pub dw_class: u32,
    pub dw_data_color_space: u32,
    pub dw_connection_space: u32,
    pub dw_signature: u32,
    pub dw_platform: u32,
    pub dw_profile_flags: u32,
    pub dw_manufacturer: u32,
    pub dw_model: u32,
    pub dw_attributes: [u32; 2],
    pub dw_rendering_intent: u32,
    pub dw_creator: u32,
    pub dw_device_class: u32,
}
const _: () = assert!(std::mem::size_of::<ENUMTYPEW>() == 96);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct COLOR {
    pub words: [u16; 4],
    pub pad: [u8; 8],
}
const _: () = assert!(std::mem::size_of::<COLOR>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NAMED_PROFILE_INFO {
    pub dw_flags: u32,
    pub dw_count: u32,
    pub dw_count_dev_coordinates: u32,
    pub sz_prefix: [u8; 32],
    pub sz_suffix: [u8; 32],
}
const _: () = assert!(std::mem::size_of::<NAMED_PROFILE_INFO>() == 76);

#[repr(C)]
#[derive(Clone, Copy)]
struct LogColorSpacePrefix {
    lcs_signature: u32,
    lcs_version: u32,
    lcs_size: u32,
    lcs_cs_type: u32,
    lcs_intent: u32,
    red: CIEXYZ,
    green: CIEXYZ,
    blue: CIEXYZ,
    gamma_red: u32,
    gamma_green: u32,
    gamma_blue: u32,
}
const _: () = assert!(std::mem::size_of::<LogColorSpacePrefix>() == 68);

// ---------------------------------------------------------------------------
// Built-in ICC v2.1 sRGB Profile Builder
// ---------------------------------------------------------------------------

fn srgb_eotf(u: f64) -> f64 {
    let x = u.clamp(0.0, 1.0);
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb_oetf(v: f64) -> f64 {
    let x = v.clamp(0.0, 1.0);
    if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn make_xyz_tag(x: f64, y: f64, z: f64) -> Vec<u8> {
    let mut b = Vec::with_capacity(20);
    b.extend_from_slice(b"XYZ ");
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&((x * 65536.0).round() as i32).to_be_bytes());
    b.extend_from_slice(&((y * 65536.0).round() as i32).to_be_bytes());
    b.extend_from_slice(&((z * 65536.0).round() as i32).to_be_bytes());
    b
}

fn make_desc_tag(ascii: &str) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(b"desc");
    b.extend_from_slice(&0u32.to_be_bytes());
    let len = (ascii.len() + 1) as u32;
    b.extend_from_slice(&len.to_be_bytes());
    b.extend_from_slice(ascii.as_bytes());
    b.push(0);
    // Unicode language code (4) + count (4) + ScriptCode code (2) + count (1) + 67 bytes
    b.extend_from_slice(&[0u8; 78]);
    b
}

fn make_text_tag(ascii: &str) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(b"text");
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(ascii.as_bytes());
    b.push(0);
    b
}

fn make_srgb_curv_tag() -> Vec<u8> {
    let n: usize = 256;
    let mut b = Vec::with_capacity(12 + n * 2);
    b.extend_from_slice(b"curv");
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&(n as u32).to_be_bytes());
    for i in 0..n {
        let lin = srgb_eotf(i as f64 / (n - 1) as f64);
        let q = (lin * 65535.0).round().clamp(0.0, 65535.0) as u16;
        b.extend_from_slice(&q.to_be_bytes());
    }
    b
}

fn make_gamma_curv_tag(gamma: f64) -> Vec<u8> {
    let mut b = Vec::with_capacity(14);
    b.extend_from_slice(b"curv");
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&1u32.to_be_bytes());
    let q = (gamma * 256.0).round().clamp(1.0, 65535.0) as u16;
    b.extend_from_slice(&q.to_be_bytes());
    b
}

/// Build a valid big-endian ICC v2.1 RGB display profile.
fn build_icc_rgb_profile(
    desc: &str,
    r_xyz: [f64; 3],
    g_xyz: [f64; 3],
    b_xyz: [f64; 3],
    r_trc: Vec<u8>,
    g_trc: Option<Vec<u8>>,
    b_trc: Option<Vec<u8>>,
) -> Vec<u8> {
    let desc_bytes = make_desc_tag(desc);
    let cprt_bytes = make_text_tag("Public Domain sRGB ICC v2.1");
    let wtpt_bytes = make_xyz_tag(0.96420288, 1.0, 0.82490540);
    let rxyz_bytes = make_xyz_tag(r_xyz[0], r_xyz[1], r_xyz[2]);
    let gxyz_bytes = make_xyz_tag(g_xyz[0], g_xyz[1], g_xyz[2]);
    let bxyz_bytes = make_xyz_tag(b_xyz[0], b_xyz[1], b_xyz[2]);

    let shared_trc = g_trc.is_none() && b_trc.is_none();
    let tag_count: u32 = 9;
    let table_end = 128 + 4 + (tag_count as usize) * 12;

    let mut data_buf = Vec::new();
    let mut entries: Vec<(u32, u32, u32)> = Vec::with_capacity(tag_count as usize);

    let mut append_blob = |blob: &[u8]| -> (u32, u32) {
        while data_buf.len() % 4 != 0 {
            data_buf.push(0);
        }
        let off = (table_end + data_buf.len()) as u32;
        data_buf.extend_from_slice(blob);
        (off, blob.len() as u32)
    };

    for (sig, blob) in [
        (TAG_DESC, desc_bytes.as_slice()),
        (TAG_CPRT, cprt_bytes.as_slice()),
        (TAG_WTPT, wtpt_bytes.as_slice()),
        (TAG_RXYZ, rxyz_bytes.as_slice()),
        (TAG_GXYZ, gxyz_bytes.as_slice()),
        (TAG_BXYZ, bxyz_bytes.as_slice()),
    ] {
        let (off, sz) = append_blob(blob);
        entries.push((sig, off, sz));
    }

    let (trc_r_off, trc_r_sz) = append_blob(&r_trc);
    entries.push((TAG_RTRC, trc_r_off, trc_r_sz));
    if shared_trc {
        entries.push((TAG_GTRC, trc_r_off, trc_r_sz));
        entries.push((TAG_BTRC, trc_r_off, trc_r_sz));
    } else {
        let g_blob = g_trc.as_deref().unwrap_or(&r_trc);
        let b_blob = b_trc.as_deref().unwrap_or(&r_trc);
        let (go, gs) = append_blob(g_blob);
        let (bo, bs) = append_blob(b_blob);
        entries.push((TAG_GTRC, go, gs));
        entries.push((TAG_BTRC, bo, bs));
    }
    while data_buf.len() % 4 != 0 {
        data_buf.push(0);
    }

    let total_size = (table_end + data_buf.len()) as u32;
    let mut out = vec![0u8; table_end];
    let write_be = |buf: &mut [u8], off: usize, v: u32| {
        buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
    };
    write_be(&mut out, 0, total_size);
    write_be(&mut out, 4, u32::from_be_bytes(*b"MSFT")); // CMM type
    write_be(&mut out, 8, 0x0210_0000); // ICC v2.1.0
    write_be(&mut out, 12, CLASS_MONITOR);
    write_be(&mut out, 16, SPACE_RGB);
    write_be(&mut out, 20, SPACE_XYZ);
    write_be(&mut out, 36, ICC_SIGNATURE);
    write_be(&mut out, 40, u32::from_be_bytes(*b"MSFT")); // platform
    write_be(&mut out, 48, u32::from_be_bytes(*b"IEC "));
    write_be(&mut out, 52, u32::from_be_bytes(*b"sRGB"));
    write_be(&mut out, 64, 0); // INTENT_PERCEPTUAL
    write_be(&mut out, 68, 0x0000_F6D6); // D50 X = 0.96420288
    write_be(&mut out, 72, 0x0001_0000); // D50 Y = 1.0
    write_be(&mut out, 76, 0x0000_D32D); // D50 Z = 0.82490540
    write_be(&mut out, 80, u32::from_be_bytes(*b"IEC "));

    write_be(&mut out, 128, tag_count);
    for (i, (sig, off, sz)) in entries.iter().enumerate() {
        let base = 132 + i * 12;
        write_be(&mut out, base, *sig);
        write_be(&mut out, base + 4, *off);
        write_be(&mut out, base + 8, *sz);
    }
    out.extend_from_slice(&data_buf);
    out
}

/// Linear sRGB uses the same primaries and D50 adaptation as standard sRGB.
/// Keep the generated display profile local to the runtime.
pub(super) fn builtin_scrgb_icc_bytes() -> &'static Vec<u8> {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        let mut bytes = build_icc_rgb_profile(
            "Linear sRGB",
            [0.43606567, 0.22248840, 0.01391602],
            [0.38514709, 0.71687317, 0.09707642],
            [0.14306641, 0.06060791, 0.71409607],
            make_gamma_curv_tag(1.0),
            None,
            None,
        );
        // The generic RGB profile writer labels the model field as sRGB.
        bytes[52..56].fill(0);
        bytes
    })
}

pub(super) fn builtin_srgb_icc_bytes() -> &'static Vec<u8> {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        // Bradford-adapted D50 sRGB primaries (IEC 61966-2-1).
        build_icc_rgb_profile(
            "sRGB IEC61966-2.1",
            [0.43606567, 0.22248840, 0.01391602],
            [0.38514709, 0.71687317, 0.09707642],
            [0.14306641, 0.06060791, 0.71409607],
            make_srgb_curv_tag(),
            None,
            None,
        )
    })
}

// ---------------------------------------------------------------------------
// ICC v2/v4 Header, Tag Table & Math Engine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct TagEntry {
    sig: u32,
    offset: u32,
    size: u32,
}

fn read_be_u32(data: &[u8], off: usize) -> Option<u32> {
    let sl = data.get(off..off + 4)?;
    Some(u32::from_be_bytes([sl[0], sl[1], sl[2], sl[3]]))
}

fn read_be_i32(data: &[u8], off: usize) -> Option<i32> {
    let sl = data.get(off..off + 4)?;
    Some(i32::from_be_bytes([sl[0], sl[1], sl[2], sl[3]]))
}

fn read_be_u16(data: &[u8], off: usize) -> Option<u16> {
    let sl = data.get(off..off + 2)?;
    Some(u16::from_be_bytes([sl[0], sl[1]]))
}

fn parse_header(data: &[u8]) -> Option<PROFILEHEADER> {
    if data.len() < 128 {
        return None;
    }
    let mut h = PROFILEHEADER::default();
    h.ph_size = read_be_u32(data, 0)?;
    h.ph_cmm_type = read_be_u32(data, 4)?;
    h.ph_version = read_be_u32(data, 8)?;
    h.ph_class = read_be_u32(data, 12)?;
    h.ph_data_color_space = read_be_u32(data, 16)?;
    h.ph_connection_space = read_be_u32(data, 20)?;
    h.ph_date_time[0] = read_be_u32(data, 24)?;
    h.ph_date_time[1] = read_be_u32(data, 28)?;
    h.ph_date_time[2] = read_be_u32(data, 32)?;
    h.ph_signature = read_be_u32(data, 36)?;
    h.ph_platform = read_be_u32(data, 40)?;
    h.ph_profile_flags = read_be_u32(data, 44)?;
    h.ph_manufacturer = read_be_u32(data, 48)?;
    h.ph_model = read_be_u32(data, 52)?;
    h.ph_attributes[0] = read_be_u32(data, 56)?;
    h.ph_attributes[1] = read_be_u32(data, 60)?;
    h.ph_rendering_intent = read_be_u32(data, 64)?;
    h.ph_illuminant = CIEXYZ {
        x: read_be_i32(data, 68)?,
        y: read_be_i32(data, 72)?,
        z: read_be_i32(data, 76)?,
    };
    h.ph_creator = read_be_u32(data, 80)?;
    h.ph_reserved.copy_from_slice(&data[84..128]);
    Some(h)
}

fn write_header(data: &mut [u8], h: &PROFILEHEADER) -> bool {
    if data.len() < 128 {
        return false;
    }
    let vals = [
        h.ph_size,
        h.ph_cmm_type,
        h.ph_version,
        h.ph_class,
        h.ph_data_color_space,
        h.ph_connection_space,
        h.ph_date_time[0],
        h.ph_date_time[1],
        h.ph_date_time[2],
        h.ph_signature,
        h.ph_platform,
        h.ph_profile_flags,
        h.ph_manufacturer,
        h.ph_model,
        h.ph_attributes[0],
        h.ph_attributes[1],
        h.ph_rendering_intent,
        h.ph_illuminant.x as u32,
        h.ph_illuminant.y as u32,
        h.ph_illuminant.z as u32,
        h.ph_creator,
    ];
    for (i, v) in vals.iter().enumerate() {
        data[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    data[84..128].copy_from_slice(&h.ph_reserved);
    true
}

fn parse_tag_table(data: &[u8]) -> Vec<TagEntry> {
    if data.len() < 132 {
        return Vec::new();
    }
    let count = read_be_u32(data, 128).unwrap_or(0) as usize;
    let Some(end) = count.checked_mul(12).and_then(|n| 132usize.checked_add(n)) else {
        return Vec::new();
    };
    if end > data.len() {
        return Vec::new();
    }
    let mut tags = Vec::with_capacity(count);
    for i in 0..count {
        let base = 132 + i * 12;
        let sig = read_be_u32(data, base).unwrap_or(0);
        let offset = read_be_u32(data, base + 4).unwrap_or(0);
        let size = read_be_u32(data, base + 8).unwrap_or(0);
        tags.push(TagEntry { sig, offset, size });
    }
    tags
}

pub(super) fn is_valid_icc_profile(data: &[u8]) -> bool {
    let Some(hdr) = parse_header(data) else {
        return false;
    };
    if data.len() < 132 || hdr.ph_signature != ICC_SIGNATURE {
        return false;
    }
    let count = read_be_u32(data, 128).unwrap_or(0) as usize;
    let Some(table_end) = count.checked_mul(12).and_then(|n| 132usize.checked_add(n)) else {
        return false;
    };
    table_end <= data.len()
}

fn find_tag<'a>(data: &'a [u8], sig: u32) -> Option<(TagEntry, &'a [u8])> {
    for t in parse_tag_table(data) {
        if t.sig == sig {
            let off = t.offset as usize;
            let sz = t.size as usize;
            let end = off.checked_add(sz)?;
            if end <= data.len() {
                return Some((t, &data[off..end]));
            }
        }
    }
    None
}

fn is_tag_linked(data: &[u8], target: TagEntry) -> bool {
    parse_tag_table(data)
        .into_iter()
        .any(|t| t.sig != target.sig && t.offset == target.offset && t.size == target.size)
}

#[derive(Clone, Debug)]
enum ToneCurve {
    Identity,
    Gamma(f64),
    Lut(Vec<f64>),
    Parametric { func_type: u16, g: f64, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64 },
}

impl ToneCurve {
    fn parse(tag: &[u8]) -> Option<Self> {
        if tag.len() < 12 {
            return None;
        }
        let kind = &tag[0..4];
        if kind == b"curv" {
            let n = read_be_u32(tag, 8)? as usize;
            if n == 0 {
                return Some(Self::Identity);
            }
            if n == 1 {
                let raw = read_be_u16(tag, 12)?;
                return Some(Self::Gamma(raw as f64 / 256.0));
            }
            if tag.len() < 12 + n * 2 {
                return None;
            }
            let mut lut = Vec::with_capacity(n);
            for i in 0..n {
                let v = read_be_u16(tag, 12 + i * 2)?;
                lut.push(v as f64 / 65535.0);
            }
            Some(Self::Lut(lut))
        } else if kind == b"para" {
            let ft = read_be_u16(tag, 8)?;
            let read_s15 = |idx: usize| -> f64 {
                read_be_i32(tag, 12 + idx * 4).unwrap_or(0) as f64 / 65536.0
            };
            let g = read_s15(0);
            let (a, b, c, d, e, f) = match ft {
                0 => (1.0, 0.0, 0.0, 0.0, 0.0, 0.0),
                1 => (read_s15(1), read_s15(2), 0.0, 0.0, 0.0, 0.0),
                2 => (read_s15(1), read_s15(2), read_s15(3), 0.0, 0.0, 0.0),
                3 => (read_s15(1), read_s15(2), read_s15(3), read_s15(4), 0.0, 0.0),
                4 => (
                    read_s15(1),
                    read_s15(2),
                    read_s15(3),
                    read_s15(4),
                    read_s15(5),
                    read_s15(6),
                ),
                _ => return None,
            };
            Some(Self::Parametric { func_type: ft, g, a, b, c, d, e, f })
        } else {
            None
        }
    }

    fn eval(&self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Self::Identity => x,
            Self::Gamma(g) => x.powf(*g),
            Self::Lut(lut) => {
                if lut.len() < 2 {
                    return x;
                }
                let pos = x * (lut.len() - 1) as f64;
                let idx = (pos.floor() as usize).min(lut.len() - 2);
                let frac = pos - idx as f64;
                lut[idx] + (lut[idx + 1] - lut[idx]) * frac
            }
            Self::Parametric { func_type, g, a, b, c, d, e, f } => match *func_type {
                0 => x.powf(*g),
                1 => {
                    let v = a * x + b;
                    if v > 0.0 { v.powf(*g) } else { 0.0 }
                }
                2 => {
                    let v = a * x + b;
                    if v > 0.0 { v.powf(*g) + c } else { *c }
                }
                3 => {
                    if x >= *d {
                        (a * x + b).max(0.0).powf(*g)
                    } else {
                        c * x
                    }
                }
                4 => {
                    if x >= *d {
                        (a * x + b).max(0.0).powf(*g) + e
                    } else {
                        c * x + f
                    }
                }
                _ => x,
            }
            .clamp(0.0, 1.0),
        }
    }

    fn eval_inv(&self, y: f64) -> f64 {
        let y = y.clamp(0.0, 1.0);
        match self {
            Self::Identity => y,
            Self::Gamma(g) => {
                if *g > 1e-6 {
                    y.powf(1.0 / *g)
                } else {
                    y
                }
            }
            Self::Lut(_) | Self::Parametric { .. } => {
                // Monotonic binary search over [0, 1] (24 iterations -> < 1e-7 accuracy).
                let mut lo = 0.0f64;
                let mut hi = 1.0f64;
                for _ in 0..24 {
                    let mid = 0.5 * (lo + hi);
                    if self.eval(mid) < y {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                0.5 * (lo + hi)
            }
        }
    }
}

fn parse_xyz_tag(tag: &[u8]) -> Option<[f64; 3]> {
    if tag.len() < 20 || &tag[0..4] != b"XYZ " {
        return None;
    }
    Some([
        read_be_i32(tag, 8)? as f64 / 65536.0,
        read_be_i32(tag, 12)? as f64 / 65536.0,
        read_be_i32(tag, 16)? as f64 / 65536.0,
    ])
}

fn invert_3x3(m: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    Some([
        [
            (m[1][1] * m[2][2] - m[1][2] * m[2][1]) * inv_det,
            (m[0][2] * m[2][1] - m[0][1] * m[2][2]) * inv_det,
            (m[0][1] * m[1][2] - m[0][2] * m[1][1]) * inv_det,
        ],
        [
            (m[1][2] * m[2][0] - m[1][0] * m[2][2]) * inv_det,
            (m[0][0] * m[2][2] - m[0][2] * m[2][0]) * inv_det,
            (m[0][2] * m[1][0] - m[0][0] * m[1][2]) * inv_det,
        ],
        [
            (m[1][0] * m[2][1] - m[1][1] * m[2][0]) * inv_det,
            (m[0][1] * m[2][0] - m[0][0] * m[2][1]) * inv_det,
            (m[0][0] * m[1][1] - m[0][1] * m[1][0]) * inv_det,
        ],
    ])
}

fn mul_3x3_vec(m: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

const D50_WHITE: [f64; 3] = [0.96420288, 1.0, 0.82490540];

// Default sRGB <-> XYZ D50 matrix (Bradford adapted).
const SRGB_TO_XYZ_D50: [[f64; 3]; 3] = [
    [0.43606567, 0.38514709, 0.14306641],
    [0.22248840, 0.71687317, 0.06060791],
    [0.01391602, 0.09707642, 0.71409607],
];

fn xyz_d50_to_lab(xyz: [f64; 3]) -> [f64; 3] {
    let f = |t: f64| -> f64 {
        if t > 0.008856451679 {
            t.cbrt()
        } else {
            7.787037037 * t + 16.0 / 116.0
        }
    };
    let fx = f((xyz[0] / D50_WHITE[0]).max(0.0));
    let fy = f((xyz[1] / D50_WHITE[1]).max(0.0));
    let fz = f((xyz[2] / D50_WHITE[2]).max(0.0));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn lab_to_xyz_d50(lab: [f64; 3]) -> [f64; 3] {
    let fy = (lab[0] + 16.0) / 116.0;
    let fx = fy + lab[1] / 500.0;
    let fz = fy - lab[2] / 200.0;
    let inv = |t: f64| -> f64 {
        let t3 = t * t * t;
        if t3 > 0.008856451679 {
            t3
        } else {
            (t - 16.0 / 116.0) / 7.787037037
        }
    };
    [D50_WHITE[0] * inv(fx), D50_WHITE[1] * inv(fy), D50_WHITE[2] * inv(fz)]
}

#[derive(Clone, Debug)]
struct ParsedColorModel {
    data_space: u32,
    to_xyz: [[f64; 3]; 3],
    from_xyz: [[f64; 3]; 3],
    trc_r: Option<ToneCurve>,
    trc_g: Option<ToneCurve>,
    trc_b: Option<ToneCurve>,
    trc_k: Option<ToneCurve>,
}

impl ParsedColorModel {
    fn srgb_default() -> Self {
        let from_xyz = invert_3x3(SRGB_TO_XYZ_D50).unwrap();
        Self {
            data_space: SPACE_RGB,
            to_xyz: SRGB_TO_XYZ_D50,
            from_xyz,
            trc_r: None,
            trc_g: None,
            trc_b: None,
            trc_k: None,
        }
    }

    fn from_icc(data: &[u8]) -> Self {
        let Some(hdr) = parse_header(data) else {
            return Self::srgb_default();
        };
        let r_xyz = find_tag(data, TAG_RXYZ).and_then(|(_, b)| parse_xyz_tag(b));
        let g_xyz = find_tag(data, TAG_GXYZ).and_then(|(_, b)| parse_xyz_tag(b));
        let b_xyz = find_tag(data, TAG_BXYZ).and_then(|(_, b)| parse_xyz_tag(b));

        let to_xyz = match (r_xyz, g_xyz, b_xyz) {
            (Some(r), Some(g), Some(b)) => [
                [r[0], g[0], b[0]],
                [r[1], g[1], b[1]],
                [r[2], g[2], b[2]],
            ],
            _ => SRGB_TO_XYZ_D50,
        };
        let from_xyz = invert_3x3(to_xyz)
            .unwrap_or_else(|| invert_3x3(SRGB_TO_XYZ_D50).unwrap());

        let trc_r = find_tag(data, TAG_RTRC).and_then(|(_, b)| ToneCurve::parse(b));
        let trc_g = find_tag(data, TAG_GTRC).and_then(|(_, b)| ToneCurve::parse(b));
        let trc_b = find_tag(data, TAG_BTRC).and_then(|(_, b)| ToneCurve::parse(b));
        let trc_k = find_tag(data, TAG_KTRC).and_then(|(_, b)| ToneCurve::parse(b));

        Self {
            data_space: hdr.ph_data_color_space,
            to_xyz,
            from_xyz,
            trc_r,
            trc_g,
            trc_b,
            trc_k,
        }
    }

    fn rgb_to_xyz(&self, rgb: [f64; 3]) -> [f64; 3] {
        let r = self.trc_r.as_ref().map_or_else(|| srgb_eotf(rgb[0]), |c| c.eval(rgb[0]));
        let g = self.trc_g.as_ref().map_or_else(|| srgb_eotf(rgb[1]), |c| c.eval(rgb[1]));
        let b = self.trc_b.as_ref().map_or_else(|| srgb_eotf(rgb[2]), |c| c.eval(rgb[2]));
        mul_3x3_vec(self.to_xyz, [r, g, b])
    }

    fn xyz_to_rgb(&self, xyz: [f64; 3]) -> [f64; 3] {
        let lin = mul_3x3_vec(self.from_xyz, xyz);
        let r = self
            .trc_r
            .as_ref()
            .map_or_else(|| srgb_oetf(lin[0]), |c| c.eval_inv(lin[0]));
        let g = self
            .trc_g
            .as_ref()
            .map_or_else(|| srgb_oetf(lin[1]), |c| c.eval_inv(lin[1]));
        let b = self
            .trc_b
            .as_ref()
            .map_or_else(|| srgb_oetf(lin[2]), |c| c.eval_inv(lin[2]));
        [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
    }

    fn gray_to_xyz(&self, g: f64) -> [f64; 3] {
        let lin = self
            .trc_k
            .as_ref()
            .or(self.trc_g.as_ref())
            .map_or_else(|| srgb_eotf(g), |c| c.eval(g));
        [D50_WHITE[0] * lin, D50_WHITE[1] * lin, D50_WHITE[2] * lin]
    }

    fn xyz_to_gray(&self, xyz: [f64; 3]) -> f64 {
        let y = xyz[1].clamp(0.0, 1.0);
        self.trc_k
            .as_ref()
            .or(self.trc_g.as_ref())
            .map_or_else(|| srgb_oetf(y), |c| c.eval_inv(y))
            .clamp(0.0, 1.0)
    }

    fn is_same_rgb(&self, other: &Self) -> bool {
        if self.data_space != SPACE_RGB || other.data_space != SPACE_RGB {
            return false;
        }
        let mut diff = 0.0f64;
        for r in 0..3 {
            for c in 0..3 {
                diff = diff.max((self.to_xyz[r][c] - other.to_xyz[r][c]).abs());
            }
        }
        if diff > 1e-4 {
            return false;
        }
        // Check TRC agreement at 5 sample points.
        for &x in &[0.0, 0.25, 0.5, 0.75, 1.0] {
            let a = self.rgb_to_xyz([x, x, x]);
            let b = other.rgb_to_xyz([x, x, x]);
            if (a[0] - b[0]).abs() > 1e-3 || (a[1] - b[1]).abs() > 1e-3 || (a[2] - b[2]).abs() > 1e-3
            {
                return false;
            }
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Global State: Profiles, Transforms, Device Associations, Standard Spaces
// ---------------------------------------------------------------------------

struct ProfileObj {
    data: Vec<u8>,
    access: u32,
    host_path: Option<PathBuf>,
    dirty: bool,
    model: ParsedColorModel,
}

struct TransformObj {
    wcs: bool,
    src: ParsedColorModel,
    dst: ParsedColorModel,
    identity_rgb: bool,
}

struct MscmsState {
    catalog: catalog::Catalog,
    settings: wcs::Settings,
    profiles: HashMap<usize, Arc<Mutex<ProfileObj>>>,
    transforms: HashMap<usize, Arc<TransformObj>>,
    standard_profiles: HashMap<u32, String>,
    device_associations: HashMap<String, Vec<String>>,
    registered_cmms: HashMap<u32, String>,
    selected_cmm: u32,
}

static STATE: OnceLock<Mutex<MscmsState>> = OnceLock::new();
static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x6000_0000);

fn state() -> &'static Mutex<MscmsState> {
    STATE.get_or_init(|| {
        let mut standard_profiles = HashMap::new();
        standard_profiles.insert(
            LCS_sRGB,
            format!("{DEFAULT_COLOR_DIR_WIN}\\{DEFAULT_SRGB_FILENAME}"),
        );
        standard_profiles.insert(
            LCS_WINDOWS_COLOR_SPACE,
            format!("{DEFAULT_COLOR_DIR_WIN}\\{DEFAULT_SRGB_FILENAME}"),
        );
        Mutex::new(MscmsState {
            catalog: catalog::Catalog::default(),
            settings: wcs::Settings::default(),
            profiles: HashMap::new(),
            transforms: HashMap::new(),
            standard_profiles,
            device_associations: HashMap::new(),
            registered_cmms: HashMap::new(),
            selected_cmm: u32::from_be_bytes(*b"MSFT"),
        })
    })
}

fn alloc_handle_id() -> HANDLE {
    NEXT_HANDLE.fetch_add(0x10, Ordering::Relaxed) as HANDLE
}

fn get_profile(h: HANDLE) -> Option<Arc<Mutex<ProfileObj>>> {
    if h.is_null() {
        return None;
    }
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .profiles
        .get(&(h as usize))
        .cloned()
}

fn get_transform(h: HANDLE) -> Option<Arc<TransformObj>> {
    if h.is_null() {
        return None;
    }
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transforms
        .get(&(h as usize))
        .cloned()
}

fn basename_str(p: &str) -> &str {
    p.rsplit(['\\', '/']).next().unwrap_or(p)
}

fn is_builtin_srgb_name(path: &str) -> bool {
    let base = basename_str(path).to_ascii_lowercase();
    base == "srgb color space profile.icm" || base == "srgb2014.icc" || base == "srgb.icm"
}

fn resolve_profile_win_path(raw: &str) -> String {
    if raw.contains('\\') || raw.contains('/') || raw.contains(':') {
        raw.to_string()
    } else {
        format!("{DEFAULT_COLOR_DIR_WIN}\\{raw}")
    }
}

pub(super) fn load_profile_bytes_from_path(raw: &str) -> Option<(Vec<u8>, Option<PathBuf>)> {
    let win_path = resolve_profile_win_path(raw);
    if let Some(host) = vfs::to_host(&win_path) {
        if let Ok(bytes) = std::fs::read(&host) {
            return Some((bytes, Some(host)));
        }
    }
    if is_builtin_srgb_name(raw) {
        return Some((builtin_srgb_icc_bytes().clone(), None));
    }
    None
}

// ---------------------------------------------------------------------------
// Pixel & Color Format Converters
// ---------------------------------------------------------------------------

#[inline]
fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;
    if exp == 0 {
        if frac == 0 {
            f32::from_bits(sign)
        } else {
            let mut m = frac;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            f32::from_bits(sign | (e << 23) | (m << 13))
        }
    } else if exp == 31 {
        f32::from_bits(sign | (0xFF << 23) | (frac << 13))
    } else {
        f32::from_bits(sign | ((exp + 112) << 23) | (frac << 13))
    }
}

#[inline]
fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let fraction = bits & 0x007f_ffff;
    if exponent == 255 {
        let payload = if fraction == 0 { 0 } else { 0x0200 | (fraction >> 13) as u16 };
        return sign | 0x7c00 | payload;
    }
    let e = exponent - 112;
    if e < -10 { return sign; }
    if e > 30 { return sign | 0x7c00; }
    // Round a normal or subnormal to nearest, ties to even. The carry
    // can promote a subnormal to normal or the largest normal to infinity.
    let (value, shift) = if e <= 0 {
        (fraction | 0x0080_0000, 14 - e)
    } else {
        ((e as u32) << 23 | fraction, 13)
    };
    let midpoint = 1 << (shift - 1);
    let rounded = (value + midpoint - 1 + ((value >> shift) & 1)) >> shift;
    sign | rounded as u16
}

fn bmformat_bpp(fmt: u32) -> Option<usize> {
    match fmt {
        BM_GRAY => Some(1),
        BM_x555RGB | BM_565RGB | BM_16b_GRAY => Some(2),
        BM_RGBTRIPLETS | BM_BGRTRIPLETS => Some(3),
        BM_xRGBQUADS | BM_xBGRQUADS | BM_10b_RGB | BM_CMYKQUADS | BM_KYMCQUADS
        | BM_R10G10B10A2 => Some(4),
        BM_16b_RGB => Some(6),
        BM_R16G16B16A16_FLOAT => Some(8),
        BM_32b_scRGB => Some(12),
        BM_32b_scARGB => Some(16),
        _ => None,
    }
}

unsafe fn read_bm_pixel(ptr: *const u8, fmt: u32) -> ([f64; 3], f64, bool) {
    // Returns (rgb_or_gray_3, alpha, is_gray)
    match fmt {
        BM_RGBTRIPLETS => {
            // Windows GDI RGBTRIPLE = [B, G, R]
            let b = ptr.read_unaligned() as f64 / 255.0;
            let g = ptr.add(1).read_unaligned() as f64 / 255.0;
            let r = ptr.add(2).read_unaligned() as f64 / 255.0;
            ([r, g, b], 0.0, false)
        }
        BM_BGRTRIPLETS => {
            // [R, G, B]
            let r = ptr.read_unaligned() as f64 / 255.0;
            let g = ptr.add(1).read_unaligned() as f64 / 255.0;
            let b = ptr.add(2).read_unaligned() as f64 / 255.0;
            ([r, g, b], 0.0, false)
        }
        BM_xRGBQUADS => {
            // Windows GDI RGBQUAD = [B, G, R, x]
            let b = ptr.read_unaligned() as f64 / 255.0;
            let g = ptr.add(1).read_unaligned() as f64 / 255.0;
            let r = ptr.add(2).read_unaligned() as f64 / 255.0;
            ([r, g, b], 0.0, false)
        }
        BM_xBGRQUADS => {
            // [R, G, B, x]
            let r = ptr.read_unaligned() as f64 / 255.0;
            let g = ptr.add(1).read_unaligned() as f64 / 255.0;
            let b = ptr.add(2).read_unaligned() as f64 / 255.0;
            ([r, g, b], 0.0, false)
        }
        BM_GRAY => {
            let v = ptr.read_unaligned() as f64 / 255.0;
            ([v, v, v], 0.0, true)
        }
        BM_16b_GRAY => {
            let v = (ptr as *const u16).read_unaligned() as f64 / 65535.0;
            ([v, v, v], 0.0, true)
        }
        BM_x555RGB => {
            let v = (ptr as *const u16).read_unaligned();
            let b = (v & 0x1F) as f64 / 31.0;
            let g = ((v >> 5) & 0x1F) as f64 / 31.0;
            let r = ((v >> 10) & 0x1F) as f64 / 31.0;
            ([r, g, b], 0.0, false)
        }
        BM_565RGB => {
            let v = (ptr as *const u16).read_unaligned();
            let b = (v & 0x1F) as f64 / 31.0;
            let g = ((v >> 5) & 0x3F) as f64 / 63.0;
            let r = ((v >> 11) & 0x1F) as f64 / 31.0;
            ([r, g, b], 0.0, false)
        }
        BM_16b_RGB => {
            let r = (ptr as *const u16).read_unaligned() as f64 / 65535.0;
            let g = (ptr as *const u16).add(1).read_unaligned() as f64 / 65535.0;
            let b = (ptr as *const u16).add(2).read_unaligned() as f64 / 65535.0;
            ([r, g, b], 0.0, false)
        }
        BM_10b_RGB | BM_R10G10B10A2 => {
            let v = (ptr as *const u32).read_unaligned();
            let r = (v & 0x3FF) as f64 / 1023.0;
            let g = ((v >> 10) & 0x3FF) as f64 / 1023.0;
            let b = ((v >> 20) & 0x3FF) as f64 / 1023.0;
            let a = ((v >> 30) & 0x3) as f64 / 3.0;
            ([r, g, b], a, false)
        }
        BM_CMYKQUADS => {
            let k = ptr.read_unaligned() as f64 / 255.0;
            let y = ptr.add(1).read_unaligned() as f64 / 255.0;
            let m = ptr.add(2).read_unaligned() as f64 / 255.0;
            let c = ptr.add(3).read_unaligned() as f64 / 255.0;
            ([(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)], 0.0, false)
        }
        BM_KYMCQUADS => {
            let c = ptr.read_unaligned() as f64 / 255.0;
            let m = ptr.add(1).read_unaligned() as f64 / 255.0;
            let y = ptr.add(2).read_unaligned() as f64 / 255.0;
            let k = ptr.add(3).read_unaligned() as f64 / 255.0;
            ([(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)], 0.0, false)
        }
        BM_32b_scRGB => {
            let r = (ptr as *const f32).read_unaligned() as f64;
            let g = (ptr as *const f32).add(1).read_unaligned() as f64;
            let b = (ptr as *const f32).add(2).read_unaligned() as f64;
            ([r, g, b], 1.0, false)
        }
        BM_32b_scARGB => {
            let a = (ptr as *const f32).read_unaligned() as f64;
            let r = (ptr as *const f32).add(1).read_unaligned() as f64;
            let g = (ptr as *const f32).add(2).read_unaligned() as f64;
            let b = (ptr as *const f32).add(3).read_unaligned() as f64;
            ([r, g, b], a, false)
        }
        BM_R16G16B16A16_FLOAT => {
            let r = f16_to_f32((ptr as *const u16).read_unaligned()) as f64;
            let g = f16_to_f32((ptr as *const u16).add(1).read_unaligned()) as f64;
            let b = f16_to_f32((ptr as *const u16).add(2).read_unaligned()) as f64;
            let a = f16_to_f32((ptr as *const u16).add(3).read_unaligned()) as f64;
            ([r, g, b], a, false)
        }
        _ => ([0.0, 0.0, 0.0], 0.0, false),
    }
}

unsafe fn write_bm_pixel(ptr: *mut u8, fmt: u32, rgb: [f64; 3], gray: f64, alpha: f64) {
    let q8 = |v: f64| -> u8 { (v.clamp(0.0, 1.0) * 255.0).round() as u8 };
    let q16 = |v: f64| -> u16 { (v.clamp(0.0, 1.0) * 65535.0).round() as u16 };
    match fmt {
        BM_RGBTRIPLETS => {
            ptr.write_unaligned(q8(rgb[2]));
            ptr.add(1).write_unaligned(q8(rgb[1]));
            ptr.add(2).write_unaligned(q8(rgb[0]));
        }
        BM_BGRTRIPLETS => {
            ptr.write_unaligned(q8(rgb[0]));
            ptr.add(1).write_unaligned(q8(rgb[1]));
            ptr.add(2).write_unaligned(q8(rgb[2]));
        }
        BM_xRGBQUADS => {
            ptr.write_unaligned(q8(rgb[2]));
            ptr.add(1).write_unaligned(q8(rgb[1]));
            ptr.add(2).write_unaligned(q8(rgb[0]));
            ptr.add(3).write_unaligned(0);
        }
        BM_xBGRQUADS => {
            ptr.write_unaligned(q8(rgb[0]));
            ptr.add(1).write_unaligned(q8(rgb[1]));
            ptr.add(2).write_unaligned(q8(rgb[2]));
            ptr.add(3).write_unaligned(0);
        }
        BM_GRAY => {
            ptr.write_unaligned(q8(gray));
        }
        BM_16b_GRAY => {
            (ptr as *mut u16).write_unaligned(q16(gray));
        }
        BM_x555RGB => {
            let r = (rgb[0].clamp(0.0, 1.0) * 31.0).round() as u16;
            let g = (rgb[1].clamp(0.0, 1.0) * 31.0).round() as u16;
            let b = (rgb[2].clamp(0.0, 1.0) * 31.0).round() as u16;
            (ptr as *mut u16).write_unaligned((r << 10) | (g << 5) | b);
        }
        BM_565RGB => {
            let r = (rgb[0].clamp(0.0, 1.0) * 31.0).round() as u16;
            let g = (rgb[1].clamp(0.0, 1.0) * 63.0).round() as u16;
            let b = (rgb[2].clamp(0.0, 1.0) * 31.0).round() as u16;
            (ptr as *mut u16).write_unaligned((r << 11) | (g << 5) | b);
        }
        BM_16b_RGB => {
            (ptr as *mut u16).write_unaligned(q16(rgb[0]));
            (ptr as *mut u16).add(1).write_unaligned(q16(rgb[1]));
            (ptr as *mut u16).add(2).write_unaligned(q16(rgb[2]));
        }
        BM_10b_RGB | BM_R10G10B10A2 => {
            let r = (rgb[0].clamp(0.0, 1.0) * 1023.0).round() as u32;
            let g = (rgb[1].clamp(0.0, 1.0) * 1023.0).round() as u32;
            let b = (rgb[2].clamp(0.0, 1.0) * 1023.0).round() as u32;
            let a = (alpha.clamp(0.0, 1.0) * 3.0).round() as u32;
            (ptr as *mut u32).write_unaligned(r | (g << 10) | (b << 20) | (a << 30));
        }
        BM_CMYKQUADS | BM_KYMCQUADS => {
            let k = 1.0 - rgb[0].max(rgb[1]).max(rgb[2]).clamp(0.0, 1.0);
            let denom = (1.0 - k).max(1e-6);
            let c = ((1.0 - rgb[0] - k) / denom).clamp(0.0, 1.0);
            let m = ((1.0 - rgb[1] - k) / denom).clamp(0.0, 1.0);
            let y = ((1.0 - rgb[2] - k) / denom).clamp(0.0, 1.0);
            if fmt == BM_CMYKQUADS {
                ptr.write_unaligned(q8(k));
                ptr.add(1).write_unaligned(q8(y));
                ptr.add(2).write_unaligned(q8(m));
                ptr.add(3).write_unaligned(q8(c));
            } else {
                ptr.write_unaligned(q8(c));
                ptr.add(1).write_unaligned(q8(m));
                ptr.add(2).write_unaligned(q8(y));
                ptr.add(3).write_unaligned(q8(k));
            }
        }
        BM_32b_scRGB => {
            (ptr as *mut f32).write_unaligned(rgb[0] as f32);
            (ptr as *mut f32).add(1).write_unaligned(rgb[1] as f32);
            (ptr as *mut f32).add(2).write_unaligned(rgb[2] as f32);
        }
        BM_32b_scARGB => {
            (ptr as *mut f32).write_unaligned(alpha as f32);
            (ptr as *mut f32).add(1).write_unaligned(rgb[0] as f32);
            (ptr as *mut f32).add(2).write_unaligned(rgb[1] as f32);
            (ptr as *mut f32).add(3).write_unaligned(rgb[2] as f32);
        }
        BM_R16G16B16A16_FLOAT => {
            (ptr as *mut u16).write_unaligned(f32_to_f16(rgb[0] as f32));
            (ptr as *mut u16).add(1).write_unaligned(f32_to_f16(rgb[1] as f32));
            (ptr as *mut u16).add(2).write_unaligned(f32_to_f16(rgb[2] as f32));
            (ptr as *mut u16).add(3).write_unaligned(f32_to_f16(alpha as f32));
        }
        _ => {}
    }
}

fn color_to_xyz(c: &COLOR, ty: u32, model: &ParsedColorModel) -> Option<[f64; 3]> {
    match ty {
        COLOR_GRAY => Some(model.gray_to_xyz(c.words[0] as f64 / 65535.0)),
        COLOR_RGB | COLOR_3_CHANNEL => Some(model.rgb_to_xyz([
            c.words[0] as f64 / 65535.0,
            c.words[1] as f64 / 65535.0,
            c.words[2] as f64 / 65535.0,
        ])),
        COLOR_XYZ => Some([
            c.words[0] as f64 / 32768.0,
            c.words[1] as f64 / 32768.0,
            c.words[2] as f64 / 32768.0,
        ]),
        COLOR_YXY => {
            let big_y = c.words[0] as f64 / 65535.0;
            let x = c.words[1] as f64 / 65535.0;
            let y = (c.words[2] as f64 / 65535.0).max(1e-6);
            Some([big_y * x / y, big_y, big_y * (1.0 - x - y) / y])
        }
        COLOR_LAB => {
            let l = c.words[0] as f64 * (100.0 / 65280.0);
            let a = (c.words[1] as i16) as f64 / 256.0;
            let b = (c.words[2] as i16) as f64 / 256.0;
            Some(lab_to_xyz_d50([l, a, b]))
        }
        COLOR_CMYK => {
            let c_v = c.words[0] as f64 / 65535.0;
            let m_v = c.words[1] as f64 / 65535.0;
            let y_v = c.words[2] as f64 / 65535.0;
            let k_v = c.words[3] as f64 / 65535.0;
            let rgb = [
                (1.0 - c_v) * (1.0 - k_v),
                (1.0 - m_v) * (1.0 - k_v),
                (1.0 - y_v) * (1.0 - k_v),
            ];
            Some(model.rgb_to_xyz(rgb))
        }
        _ => None,
    }
}

fn xyz_to_color(xyz: [f64; 3], ty: u32, model: &ParsedColorModel) -> Option<COLOR> {
    let mut out = COLOR { words: [0; 4], pad: [0; 8] };
    let q16 = |v: f64| -> u16 { (v.clamp(0.0, 1.0) * 65535.0).round() as u16 };
    match ty {
        COLOR_GRAY => {
            out.words[0] = q16(model.xyz_to_gray(xyz));
            Some(out)
        }
        COLOR_RGB | COLOR_3_CHANNEL => {
            let rgb = model.xyz_to_rgb(xyz);
            out.words[0] = q16(rgb[0]);
            out.words[1] = q16(rgb[1]);
            out.words[2] = q16(rgb[2]);
            Some(out)
        }
        COLOR_XYZ => {
            out.words[0] = (xyz[0].max(0.0) * 32768.0).round().min(65535.0) as u16;
            out.words[1] = (xyz[1].max(0.0) * 32768.0).round().min(65535.0) as u16;
            out.words[2] = (xyz[2].max(0.0) * 32768.0).round().min(65535.0) as u16;
            Some(out)
        }
        COLOR_YXY => {
            let sum = (xyz[0] + xyz[1] + xyz[2]).max(1e-6);
            out.words[0] = q16(xyz[1]);
            out.words[1] = q16(xyz[0] / sum);
            out.words[2] = q16(xyz[1] / sum);
            Some(out)
        }
        COLOR_LAB => {
            let lab = xyz_d50_to_lab(xyz);
            out.words[0] = (lab[0].clamp(0.0, 100.0) * 652.8).round() as u16;
            out.words[1] = (lab[1].clamp(-128.0, 127.99) * 256.0).round() as i16 as u16;
            out.words[2] = (lab[2].clamp(-128.0, 127.99) * 256.0).round() as i16 as u16;
            Some(out)
        }
        COLOR_CMYK => {
            let rgb = model.xyz_to_rgb(xyz);
            let k = 1.0 - rgb[0].max(rgb[1]).max(rgb[2]).clamp(0.0, 1.0);
            let denom = (1.0 - k).max(1e-6);
            out.words[0] = q16((1.0 - rgb[0] - k) / denom);
            out.words[1] = q16((1.0 - rgb[1] - k) / denom);
            out.words[2] = q16((1.0 - rgb[2] - k) / denom);
            out.words[3] = q16(k);
            Some(out)
        }
        _ => None,
    }
}

fn match_enum_record(
    fields: u32,
    device_name: Option<&str>,
    cmm_type: u32,
    class: u32,
    data_space: u32,
    conn_space: u32,
    sig: u32,
    platform: u32,
    flags: u32,
    manufacturer: u32,
    model: u32,
    attributes: [u32; 2],
    intent: u32,
    creator: u32,
    hdr: &PROFILEHEADER,
    profile_filename: &str,
    associations: &HashMap<String, Vec<String>>,
) -> bool {
    if (fields & ET_DEVICENAME) != 0 {
        if let Some(dev) = device_name {
            let key = dev.to_ascii_lowercase();
            let base = basename_str(profile_filename).to_ascii_lowercase();
            if let Some(list) = associations.get(&key) {
                if !list.iter().any(|p| basename_str(p).to_ascii_lowercase() == base) {
                    return false;
                }
            } else if !is_builtin_srgb_name(profile_filename) {
                return false;
            }
        }
    }
    if (fields & ET_CMMTYPE) != 0 && cmm_type != hdr.ph_cmm_type {
        return false;
    }
    if (fields & ET_CLASS) != 0 && class != hdr.ph_class {
        return false;
    }
    if (fields & ET_DATACOLORSPACE) != 0 && data_space != hdr.ph_data_color_space {
        return false;
    }
    if (fields & ET_CONNECTIONSPACE) != 0 && conn_space != hdr.ph_connection_space {
        return false;
    }
    if (fields & ET_SIGNATURE) != 0 && sig != hdr.ph_signature {
        return false;
    }
    if (fields & ET_PLATFORM) != 0 && platform != hdr.ph_platform {
        return false;
    }
    if (fields & ET_PROFILEFLAGS) != 0 && flags != hdr.ph_profile_flags {
        return false;
    }
    if (fields & ET_MANUFACTURER) != 0 && manufacturer != hdr.ph_manufacturer {
        return false;
    }
    if (fields & ET_MODEL) != 0 && model != hdr.ph_model {
        return false;
    }
    if (fields & ET_ATTRIBUTES) != 0
        && (attributes[0] != hdr.ph_attributes[0] || attributes[1] != hdr.ph_attributes[1])
    {
        return false;
    }
    if (fields & ET_RENDERINGINTENT) != 0 && intent != hdr.ph_rendering_intent {
        return false;
    }
    if (fields & ET_CREATOR) != 0 && creator != hdr.ph_creator {
        return false;
    }
    true
}

fn collect_candidate_profiles() -> Vec<(String, PROFILEHEADER)> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();

    if let Some(dir) = vfs::to_host(DEFAULT_COLOR_DIR_WIN) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase());
                if matches!(ext.as_deref(), Some("icm") | Some("icc")) {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        if let Ok(bytes) = std::fs::read(&p) {
                            if is_valid_icc_profile(&bytes) {
                                if let Some(hdr) = parse_header(&bytes) {
                                    if seen.insert(name.to_ascii_lowercase()) {
                                        result.push((name.to_string(), hdr));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if seen.insert(DEFAULT_SRGB_FILENAME.to_ascii_lowercase()) {
        if let Some(hdr) = parse_header(builtin_srgb_icc_bytes()) {
            result.push((DEFAULT_SRGB_FILENAME.to_string(), hdr));
        }
    }
    catalog::apply(&mut result, &mut seen);
    result
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`mscms.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn OpenColorProfileW(
    profile: *const PROFILE,
    access: u32,
    _sharing: u32,
    creation: u32,
) -> HANDLE {
    if profile.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let prof = profile.read_unaligned();
    if prof.p_profile_data.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let (data, host_path) = if prof.dw_type == PROFILE_MEMBUFFER {
        if prof.cb_data_size < 128 {
            set_last_error(ERROR_INVALID_PROFILE);
            return std::ptr::null_mut();
        }
        let bytes = std::slice::from_raw_parts(
            prof.p_profile_data as *const u8,
            prof.cb_data_size as usize,
        )
        .to_vec();
        if !is_valid_icc_profile(&bytes) {
            set_last_error(ERROR_INVALID_PROFILE);
            return std::ptr::null_mut();
        }
        (bytes, None)
    } else if prof.dw_type == PROFILE_FILENAME {
        if (access & (PROFILE_READ | PROFILE_READWRITE)) == 0 {
            set_last_error(ERROR_INVALID_PARAMETER);
            return std::ptr::null_mut();
        }
        let raw_name = strings::read_wide_z(prof.p_profile_data as *const u16, 4096);
        if raw_name.is_empty() {
            set_last_error(ERROR_INVALID_PARAMETER);
            return std::ptr::null_mut();
        }
        match load_profile_bytes_from_path(&raw_name) {
            Some((bytes, hp)) => {
                if !is_valid_icc_profile(&bytes) {
                    set_last_error(ERROR_INVALID_PROFILE);
                    return std::ptr::null_mut();
                }
                (bytes, hp)
            }
            None => {
                // CREATE_NEW (1), CREATE_ALWAYS (2), OPEN_ALWAYS (4) with read/write creates a fresh sRGB profile.
                if (access & PROFILE_READWRITE) != 0 && matches!(creation, 1 | 2 | 4) {
                    let win_path = resolve_profile_win_path(&raw_name);
                    let hp = vfs::to_host(&win_path);
                    (builtin_srgb_icc_bytes().clone(), hp)
                } else {
                    set_last_error(ERROR_FILE_NOT_FOUND);
                    return std::ptr::null_mut();
                }
            }
        }
    } else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };

    let model = ParsedColorModel::from_icc(&data);
    let h = alloc_handle_id();
    state().lock().unwrap_or_else(|e| e.into_inner()).profiles.insert(
        h as usize,
        Arc::new(Mutex::new(ProfileObj { data, access, host_path, dirty: false, model })),
    );
    h
}

pub unsafe extern "win64" fn OpenColorProfileA(
    profile: *const PROFILE,
    access: u32,
    sharing: u32,
    creation: u32,
) -> HANDLE {
    if profile.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let prof = profile.read_unaligned();
    if prof.p_profile_data.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    if prof.dw_type == PROFILE_MEMBUFFER {
        return OpenColorProfileW(profile, access, sharing, creation);
    }
    let s = strings::read_ansi_z(prof.p_profile_data as *const u8, 4096);
    let mut wide = strings::to_wide_z(&s);
    let pw = PROFILE {
        dw_type: prof.dw_type,
        p_profile_data: wide.as_mut_ptr() as *mut c_void,
        cb_data_size: (wide.len() * 2) as u32,
    };
    OpenColorProfileW(&pw, access, sharing, creation)
}

pub unsafe extern "win64" fn CloseColorProfile(handle: HANDLE) -> BOOL {
    if handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let removed = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .profiles
        .remove(&(handle as usize));
    let Some(obj) = removed else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let p = obj.lock().unwrap_or_else(|e| e.into_inner());
    if p.dirty && (p.access & PROFILE_READWRITE) != 0 {
        if let Some(ref hp) = p.host_path {
            if let Some(parent) = hp.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(hp, &p.data);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetColorProfileHeader(
    handle: HANDLE,
    header: *mut PROFILEHEADER,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if header.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let p = obj.lock().unwrap_or_else(|e| e.into_inner());
    let Some(hdr) = parse_header(&p.data) else {
        set_last_error(ERROR_INVALID_PROFILE);
        return FALSE;
    };
    header.write_unaligned(hdr);
    TRUE
}

pub unsafe extern "win64" fn SetColorProfileHeader(
    handle: HANDLE,
    header: *const PROFILEHEADER,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if header.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut p = obj.lock().unwrap_or_else(|e| e.into_inner());
    if (p.access & PROFILE_READWRITE) == 0 {
        set_last_error(crate::types::err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let hdr = header.read_unaligned();
    if !write_header(&mut p.data, &hdr) {
        return FALSE;
    }
    p.dirty = true;
    p.model = ParsedColorModel::from_icc(&p.data);
    TRUE
}

pub unsafe extern "win64" fn GetCountColorProfileElements(
    handle: HANDLE,
    count: *mut u32,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if count.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let p = obj.lock().unwrap_or_else(|e| e.into_inner());
    count.write_unaligned(parse_tag_table(&p.data).len() as u32);
    TRUE
}

pub unsafe extern "win64" fn GetColorProfileElementTag(
    handle: HANDLE,
    index: u32,
    tag_type: *mut u32,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if tag_type.is_null() || index == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let p = obj.lock().unwrap_or_else(|e| e.into_inner());
    let tags = parse_tag_table(&p.data);
    let Some(entry) = tags.get((index - 1) as usize) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    tag_type.write_unaligned(entry.sig);
    TRUE
}

pub unsafe extern "win64" fn IsColorProfileTagPresent(
    handle: HANDLE,
    tag_type: u32,
    present: *mut BOOL,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if present.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let p = obj.lock().unwrap_or_else(|e| e.into_inner());
    present.write_unaligned(if find_tag(&p.data, tag_type).is_some() { TRUE } else { FALSE });
    TRUE
}

pub unsafe extern "win64" fn IsColorProfileValid(handle: HANDLE, valid: *mut BOOL) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if valid.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let p = obj.lock().unwrap_or_else(|e| e.into_inner());
    let ok = is_valid_icc_profile(&p.data);
    valid.write_unaligned(if ok { TRUE } else { FALSE });
    if ok { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn GetColorProfileElement(
    handle: HANDLE,
    tag_type: u32,
    offset: u32,
    size: *mut u32,
    buffer: *mut c_void,
    is_ref: *mut BOOL,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if size.is_null() || is_ref.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let p = obj.lock().unwrap_or_else(|e| e.into_inner());
    let Some((entry, slice)) = find_tag(&p.data, tag_type) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let eff_off = if buffer.is_null() { 0 } else { offset as usize };
    if eff_off > slice.len() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let avail = slice.len() - eff_off;
    let cap = size.read_unaligned() as usize;
    if buffer.is_null() || cap < avail {
        size.write_unaligned(avail as u32);
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(slice[eff_off..].as_ptr(), buffer as *mut u8, avail);
    size.write_unaligned(avail as u32);
    is_ref.write_unaligned(if is_tag_linked(&p.data, entry) { TRUE } else { FALSE });
    TRUE
}

pub unsafe extern "win64" fn SetColorProfileElement(
    handle: HANDLE,
    tag_type: u32,
    offset: u32,
    size: *mut u32,
    buffer: *const c_void,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if size.is_null() || buffer.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut p = obj.lock().unwrap_or_else(|e| e.into_inner());
    if (p.access & PROFILE_READWRITE) == 0 {
        set_last_error(crate::types::err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let Some((entry, _)) = find_tag(&p.data, tag_type) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let off = offset as usize;
    let tag_sz = entry.size as usize;
    if off > tag_sz {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let n = (size.read_unaligned() as usize).min(tag_sz - off);
    let dst_off = entry.offset as usize + off;
    std::ptr::copy_nonoverlapping(buffer as *const u8, p.data.as_mut_ptr().add(dst_off), n);
    size.write_unaligned(n as u32);
    p.dirty = true;
    p.model = ParsedColorModel::from_icc(&p.data);
    TRUE
}

pub unsafe extern "win64" fn SetColorProfileElementSize(
    handle: HANDLE,
    tag_type: u32,
    new_size: u32,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let mut p = obj.lock().unwrap_or_else(|e| e.into_inner());
    if (p.access & PROFILE_READWRITE) == 0 {
        set_last_error(crate::types::err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let mut tags = parse_tag_table(&p.data);
    if let Some(t) = tags.iter_mut().find(|t| t.sig == tag_type) {
        if new_size == 0 {
            tags.retain(|e| e.sig != tag_type);
        } else {
            while p.data.len() % 4 != 0 {
                p.data.push(0);
            }
            let new_off = p.data.len() as u32;
            let mut copy_len = (t.size as usize).min(new_size as usize);
            let old_off = t.offset as usize;
            if old_off + copy_len > p.data.len() {
                copy_len = 0;
            }
            let mut buf = vec![0u8; new_size as usize];
            if copy_len > 0 {
                buf[..copy_len].copy_from_slice(&p.data[old_off..old_off + copy_len]);
            }
            p.data.extend_from_slice(&buf);
            t.offset = new_off;
            t.size = new_size;
        }
    } else if new_size > 0 {
        // Insert new tag table entry (shift existing tag offsets by +12).
        let old_count = tags.len();
        let insert_pos = 132 + old_count * 12;
        p.data.splice(insert_pos..insert_pos, [0u8; 12]);
        for t in &mut tags {
            t.offset += 12;
        }
        while p.data.len() % 4 != 0 {
            p.data.push(0);
        }
        let new_off = p.data.len() as u32;
        let new_len = p.data.len() + new_size as usize;
        p.data.resize(new_len, 0);
        tags.push(TagEntry { sig: tag_type, offset: new_off, size: new_size });
    }
    // Rewrite tag count, tag entries, and total size in header.
    let count_u32 = tags.len() as u32;
    p.data[128..132].copy_from_slice(&count_u32.to_be_bytes());
    for (i, t) in tags.iter().enumerate() {
        let base = 132 + i * 12;
        p.data[base..base + 4].copy_from_slice(&t.sig.to_be_bytes());
        p.data[base + 4..base + 8].copy_from_slice(&t.offset.to_be_bytes());
        p.data[base + 8..base + 12].copy_from_slice(&t.size.to_be_bytes());
    }
    let total = p.data.len() as u32;
    p.data[0..4].copy_from_slice(&total.to_be_bytes());
    p.dirty = true;
    TRUE
}

pub unsafe extern "win64" fn SetColorProfileElementReference(
    handle: HANDLE,
    new_tag: u32,
    ref_tag: u32,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let mut p = obj.lock().unwrap_or_else(|e| e.into_inner());
    if (p.access & PROFILE_READWRITE) == 0 {
        set_last_error(crate::types::err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let mut tags = parse_tag_table(&p.data);
    let Some(src) = tags.iter().find(|t| t.sig == ref_tag).copied() else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if let Some(dst) = tags.iter_mut().find(|t| t.sig == new_tag) {
        dst.offset = src.offset;
        dst.size = src.size;
    } else {
        let insert_pos = 132 + tags.len() * 12;
        p.data.splice(insert_pos..insert_pos, [0u8; 12]);
        for t in &mut tags {
            t.offset += 12;
        }
        tags.push(TagEntry { sig: new_tag, offset: src.offset + 12, size: src.size });
    }
    let count_u32 = tags.len() as u32;
    p.data[128..132].copy_from_slice(&count_u32.to_be_bytes());
    for (i, t) in tags.iter().enumerate() {
        let base = 132 + i * 12;
        p.data[base..base + 4].copy_from_slice(&t.sig.to_be_bytes());
        p.data[base + 4..base + 8].copy_from_slice(&t.offset.to_be_bytes());
        p.data[base + 8..base + 12].copy_from_slice(&t.size.to_be_bytes());
    }
    let total = p.data.len() as u32;
    p.data[0..4].copy_from_slice(&total.to_be_bytes());
    p.dirty = true;
    TRUE
}

pub unsafe extern "win64" fn GetColorProfileFromHandle(
    handle: HANDLE,
    buffer: *mut u8,
    size: *mut u32,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let p = obj.lock().unwrap_or_else(|e| e.into_inner());
    let needed = p.data.len() as u32;
    if buffer.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(p.data.as_ptr(), buffer, p.data.len());
    size.write_unaligned(needed);
    TRUE
}

pub unsafe extern "win64" fn GetColorDirectoryW(
    machine: LPCWSTR,
    buffer: LPWSTR,
    size: *mut u32,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let wide = strings::to_wide_z(DEFAULT_COLOR_DIR_WIN);
    let needed = (wide.len() * 2) as u32;
    if buffer.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, buffer as *mut u8, wide.len() * 2);
    size.write_unaligned(needed);
    TRUE
}

pub unsafe extern "win64" fn GetColorDirectoryA(
    machine: LPCSTR,
    buffer: LPSTR,
    size: *mut u32,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let bytes = DEFAULT_COLOR_DIR_WIN.as_bytes();
    let needed = (bytes.len() + 1) as u32;
    if buffer.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
    buffer.add(bytes.len()).write_unaligned(0);
    size.write_unaligned(needed);
    TRUE
}

pub unsafe extern "win64" fn GetStandardColorSpaceProfileW(
    machine: LPCWSTR,
    space_id: u32,
    profile: LPWSTR,
    size: *mut u32,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let found = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .standard_profiles
        .get(&space_id)
        .cloned();
    let Some(path) = found else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let wide = strings::to_wide_z(&path);
    let needed = (wide.len() * 2) as u32;
    if profile.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, profile as *mut u8, wide.len() * 2);
    size.write_unaligned(needed);
    TRUE
}

pub unsafe extern "win64" fn GetStandardColorSpaceProfileA(
    machine: LPCSTR,
    space_id: u32,
    profile: LPSTR,
    size: *mut u32,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let found = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .standard_profiles
        .get(&space_id)
        .cloned();
    let Some(path) = found else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let bytes = path.as_bytes();
    let needed = (bytes.len() + 1) as u32;
    if profile.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), profile, bytes.len());
    profile.add(bytes.len()).write_unaligned(0);
    size.write_unaligned(needed);
    TRUE
}

pub unsafe extern "win64" fn SetStandardColorSpaceProfileW(
    machine: LPCWSTR,
    space_id: u32,
    profile: LPCWSTR,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if profile.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let s = strings::read_wide_z(profile, 4096);
    if s.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .standard_profiles
        .insert(space_id, s);
    TRUE
}

pub unsafe extern "win64" fn SetStandardColorSpaceProfileA(
    machine: LPCSTR,
    space_id: u32,
    profile: LPCSTR,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if profile.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let s = strings::read_ansi_z(profile, 4096);
    if s.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .standard_profiles
        .insert(space_id, s);
    TRUE
}

pub unsafe extern "win64" fn AssociateColorProfileWithDeviceW(
    machine: LPCWSTR,
    profile: LPCWSTR,
    device: LPCWSTR,
) -> BOOL {
    if profile.is_null() || device.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let prof_s = strings::read_wide_z(profile, 4096);
    let dev_s = strings::read_wide_z(device, 4096);
    if prof_s.is_empty() || dev_s.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if load_profile_bytes_from_path(&prof_s).is_none() {
        set_last_error(ERROR_INVALID_PROFILE);
        return FALSE;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    let list = g.device_associations.entry(dev_s.to_ascii_lowercase()).or_default();
    let base = basename_str(&prof_s).to_string();
    if !list.iter().any(|x| x.eq_ignore_ascii_case(&base)) {
        list.push(base);
    }
    let names = list.clone();
    drop(g);
    spool::publish(&dev_s, &names);
    TRUE
}

pub unsafe extern "win64" fn AssociateColorProfileWithDeviceA(
    machine: LPCSTR,
    profile: LPCSTR,
    device: LPCSTR,
) -> BOOL {
    if profile.is_null() || device.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let p_w = strings::to_wide_z(&strings::read_ansi_z(profile, 4096));
    let d_w = strings::to_wide_z(&strings::read_ansi_z(device, 4096));
    AssociateColorProfileWithDeviceW(std::ptr::null(), p_w.as_ptr(), d_w.as_ptr())
}

pub unsafe extern "win64" fn DisassociateColorProfileFromDeviceW(
    machine: LPCWSTR,
    profile: LPCWSTR,
    device: LPCWSTR,
) -> BOOL {
    if profile.is_null() || device.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let prof_s = strings::read_wide_z(profile, 4096);
    let dev_s = strings::read_wide_z(device, 4096);
    let base = basename_str(&prof_s).to_ascii_lowercase();
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(list) = g.device_associations.get_mut(&dev_s.to_ascii_lowercase()) {
        list.retain(|x| x.to_ascii_lowercase() != base);
        let names = list.clone();
        drop(g);
        spool::publish(&dev_s, &names);
    }
    TRUE
}

pub unsafe extern "win64" fn DisassociateColorProfileFromDeviceA(
    machine: LPCSTR,
    profile: LPCSTR,
    device: LPCSTR,
) -> BOOL {
    if profile.is_null() || device.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let p_w = strings::to_wide_z(&strings::read_ansi_z(profile, 4096));
    let d_w = strings::to_wide_z(&strings::read_ansi_z(device, 4096));
    DisassociateColorProfileFromDeviceW(std::ptr::null(), p_w.as_ptr(), d_w.as_ptr())
}

pub unsafe extern "win64" fn EnumColorProfilesW(
    machine: LPCWSTR,
    record: *const ENUMTYPEW,
    buffer: *mut u8,
    size: *mut u32,
    number: *mut u32,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if record.is_null() || size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let rec = record.read_unaligned();
    if rec.dw_size != std::mem::size_of::<ENUMTYPEW>() as u32
        || rec.dw_version != ENUM_TYPE_VERSION
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let dev_name = if (rec.dw_fields & ET_DEVICENAME) != 0 && !rec.p_device_name.is_null() {
        Some(strings::read_wide_z(rec.p_device_name, 1024))
    } else {
        None
    };
    let assoc = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .device_associations
        .clone();
    let matched: Vec<String> = collect_candidate_profiles()
        .into_iter()
        .filter(|(name, hdr)| {
            match_enum_record(
                rec.dw_fields,
                dev_name.as_deref(),
                rec.dw_cmm_type,
                rec.dw_class,
                rec.dw_data_color_space,
                rec.dw_connection_space,
                rec.dw_signature,
                rec.dw_platform,
                rec.dw_profile_flags,
                rec.dw_manufacturer,
                rec.dw_model,
                rec.dw_attributes,
                rec.dw_rendering_intent,
                rec.dw_creator,
                hdr,
                name,
                &assoc,
            )
        })
        .map(|(n, _)| n)
        .collect();

    let mut multi: Vec<u16> = Vec::new();
    for name in &matched {
        multi.extend(name.encode_utf16());
        multi.push(0);
    }
    multi.push(0);
    let needed = (multi.len() * 2) as u32;
    if !number.is_null() {
        number.write_unaligned(matched.len() as u32);
    }
    if buffer.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(multi.as_ptr() as *const u8, buffer, needed as usize);
    size.write_unaligned(needed);
    TRUE
}

pub unsafe extern "win64" fn EnumColorProfilesA(
    machine: LPCSTR,
    record: *const ENUMTYPEA,
    buffer: *mut u8,
    size: *mut u32,
    number: *mut u32,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if record.is_null() || size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let rec = record.read_unaligned();
    if rec.dw_size != std::mem::size_of::<ENUMTYPEA>() as u32
        || rec.dw_version != ENUM_TYPE_VERSION
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let dev_name = if (rec.dw_fields & ET_DEVICENAME) != 0 && !rec.p_device_name.is_null() {
        Some(strings::read_ansi_z(rec.p_device_name, 1024))
    } else {
        None
    };
    let assoc = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .device_associations
        .clone();
    let matched: Vec<String> = collect_candidate_profiles()
        .into_iter()
        .filter(|(name, hdr)| {
            match_enum_record(
                rec.dw_fields,
                dev_name.as_deref(),
                rec.dw_cmm_type,
                rec.dw_class,
                rec.dw_data_color_space,
                rec.dw_connection_space,
                rec.dw_signature,
                rec.dw_platform,
                rec.dw_profile_flags,
                rec.dw_manufacturer,
                rec.dw_model,
                rec.dw_attributes,
                rec.dw_rendering_intent,
                rec.dw_creator,
                hdr,
                name,
                &assoc,
            )
        })
        .map(|(n, _)| n)
        .collect();

    let mut multi: Vec<u8> = Vec::new();
    for name in &matched {
        multi.extend_from_slice(name.as_bytes());
        multi.push(0);
    }
    multi.push(0);
    let needed = multi.len() as u32;
    if !number.is_null() {
        number.write_unaligned(matched.len() as u32);
    }
    if buffer.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(multi.as_ptr(), buffer, multi.len());
    size.write_unaligned(needed);
    TRUE
}

pub unsafe extern "win64" fn GetPS2ColorRenderingDictionary(
    profile: HANDLE,
    intent: u32,
    buffer: *mut u8,
    size: *mut u32,
    binary: *mut BOOL,
) -> BOOL {
    postscript::request(profile, intent, postscript::Operand::Dictionary, buffer, size, binary)
}

pub unsafe extern "win64" fn GetPS2ColorRenderingIntent(
    profile: HANDLE,
    intent: u32,
    buffer: *mut u8,
    size: *mut u32,
) -> BOOL {
    postscript::request(
        profile, intent, postscript::Operand::Intent, buffer, size, std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn GetPS2ColorSpaceArray(
    profile: HANDLE,
    intent: u32,
    kind: u32,
    buffer: *mut u8,
    size: *mut u32,
    binary: *mut BOOL,
) -> BOOL {
    postscript::request(profile, intent, postscript::Operand::Space(kind), buffer, size, binary)
}

fn model_from_log_color_space(pfx: &LogColorSpacePrefix) -> ParsedColorModel {
    calibrated_rgb(pfx).unwrap_or_else(ParsedColorModel::srgb_default)
}

fn calibrated_rgb(pfx: &LogColorSpacePrefix) -> Option<ParsedColorModel> {
    if pfx.lcs_cs_type == LCS_CALIBRATED_RGB {
        let f230 = |v: i32| -> f64 { v as f64 / ((1u32 << 30) as f64) };
        let r = [f230(pfx.red.x), f230(pfx.red.y), f230(pfx.red.z)];
        let g = [f230(pfx.green.x), f230(pfx.green.y), f230(pfx.green.z)];
        let b = [f230(pfx.blue.x), f230(pfx.blue.y), f230(pfx.blue.z)];
        let to_xyz = [
            [r[0], g[0], b[0]],
            [r[1], g[1], b[1]],
            [r[2], g[2], b[2]],
        ];
        if let Some(from_xyz) = invert_3x3(to_xyz) {
            let gamma = |raw: u32| -> Option<ToneCurve> {
                if raw == 0 {
                    None
                } else {
                    Some(ToneCurve::Gamma(raw as f64 / 65536.0))
                }
            };
            return Some(ParsedColorModel {
                data_space: SPACE_RGB,
                to_xyz,
                from_xyz,
                trc_r: gamma(pfx.gamma_red),
                trc_g: gamma(pfx.gamma_green),
                trc_b: gamma(pfx.gamma_blue),
                trc_k: None,
            });
        }
    }
    None
}

pub unsafe extern "win64" fn CreateColorTransformW(
    space: *const c_void,
    dest: HANDLE,
    target: HANDLE,
    flags: u32,
) -> HANDLE {
    let wcs = flags & channels::WCS_ALWAYS != 0;
    if !crate::user32::guest::valid(space as usize, std::mem::size_of::<LogColorSpacePrefix>(), false)
        || dest.is_null()
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let Some(dst_obj) = get_profile(dest) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return std::ptr::null_mut();
    };
    if !target.is_null() && get_profile(target).is_none() {
        set_last_error(ERROR_INVALID_HANDLE);
        return std::ptr::null_mut();
    }
    let pfx = (space as *const LogColorSpacePrefix).read_unaligned();
    let (src_model, dst_model) = {
        let destination = dst_obj.lock().unwrap_or_else(|e| e.into_inner());
        if wcs {
            if !target.is_null() || !channels::supported(flags) {
                set_last_error(ERROR_NOT_SUPPORTED);
                return std::ptr::null_mut();
            }
            let source = match pfx.lcs_cs_type {
                LCS_CALIBRATED_RGB => calibrated_rgb(&pfx),
                LCS_sRGB | LCS_WINDOWS_COLOR_SPACE => Some(ParsedColorModel::srgb_default()),
                _ => None,
            };
            let (Some(src), Some(dst)) = (source, channels::model(&destination)) else {
                set_last_error(ERROR_INVALID_PROFILE);
                return std::ptr::null_mut();
            };
            (src, dst)
        } else {
            (model_from_log_color_space(&pfx), destination.model.clone())
        }
    };
    let identity_rgb = src_model.is_same_rgb(&dst_model);
    let h = alloc_handle_id();
    state().lock().unwrap_or_else(|e| e.into_inner()).transforms.insert(
        h as usize,
        Arc::new(TransformObj { wcs, src: src_model, dst: dst_model, identity_rgb }),
    );
    h
}

pub unsafe extern "win64" fn CreateColorTransformA(
    space: *const c_void,
    dest: HANDLE,
    target: HANDLE,
    flags: u32,
) -> HANDLE {
    // LogColorSpacePrefix (first 68 bytes) is layout-identical for LOGCOLORSPACEA and LOGCOLORSPACEW.
    CreateColorTransformW(space, dest, target, flags)
}

pub unsafe extern "win64" fn CreateMultiProfileTransform(
    profiles: *const HANDLE,
    n_profiles: u32,
    intents: *const u32,
    n_intents: u32,
    flags: u32,
    _cmm: u32,
) -> HANDLE {
    if profiles.is_null()
        || intents.is_null()
        || (n_intents != 1 && n_intents != n_profiles)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    if n_profiles < 2 {
        set_last_error(ERROR_INVALID_TRANSFORM);
        return std::ptr::null_mut();
    }
    let wcs = flags & channels::WCS_ALWAYS != 0;
    if wcs && (n_profiles != 2 || !channels::supported(flags)) {
        set_last_error(ERROR_NOT_SUPPORTED);
        return std::ptr::null_mut();
    }
    if n_profiles > 10
        || !crate::user32::guest::valid(profiles as usize, n_profiles as usize * 8, false)
        || !crate::user32::guest::valid(intents as usize, n_intents as usize * 4, false)
        || (wcs && (0..n_intents as usize).any(|i| !matches!(intents.add(i).read_unaligned(), 0..=3 | u32::MAX)))
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut models = Vec::with_capacity(n_profiles as usize);
    for i in 0..n_profiles as usize {
        let ph = profiles.add(i).read_unaligned();
        let Some(pobj) = get_profile(ph) else {
            set_last_error(ERROR_INVALID_HANDLE);
            return std::ptr::null_mut();
        };
        let profile = pobj.lock().unwrap_or_else(|e| e.into_inner());
        if wcs {
            let Some(model) = channels::model(&profile) else {
                set_last_error(ERROR_INVALID_PROFILE);
                return std::ptr::null_mut();
            };
            models.push(model);
        } else {
            models.push(profile.model.clone());
        }
    }
    let src = models.first().cloned().unwrap_or_else(ParsedColorModel::srgb_default);
    let dst = models.last().cloned().unwrap_or_else(ParsedColorModel::srgb_default);
    let identity_rgb = src.is_same_rgb(&dst);
    let h = alloc_handle_id();
    state().lock().unwrap_or_else(|e| e.into_inner()).transforms.insert(
        h as usize,
        Arc::new(TransformObj { wcs, src, dst, identity_rgb }),
    );
    h
}

pub unsafe extern "win64" fn DeleteColorTransform(handle: HANDLE) -> BOOL {
    if handle.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let removed = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transforms
        .remove(&(handle as usize));
    if removed.is_some() {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn TranslateColors(
    handle: HANDLE,
    input: *const COLOR,
    count: u32,
    input_type: u32,
    output: *mut COLOR,
    output_type: u32,
) -> BOOL {
    let Some(tr) = get_transform(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if count > 0 && (input.is_null() || output.is_null()) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    for i in 0..count as usize {
        let c_in = input.add(i).read_unaligned();
        if tr.identity_rgb && input_type == COLOR_RGB && output_type == COLOR_RGB {
            output.add(i).write_unaligned(c_in);
            continue;
        }
        let Some(xyz) = color_to_xyz(&c_in, input_type, &tr.src) else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let Some(c_out) = xyz_to_color(xyz, output_type, &tr.dst) else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        output.add(i).write_unaligned(c_out);
    }
    TRUE
}

pub unsafe extern "win64" fn TranslateBitmapBits(
    handle: HANDLE,
    src_bits: *const u8,
    input_fmt: u32,
    width: u32,
    height: u32,
    input_stride: u32,
    dst_bits: *mut u8,
    output_fmt: u32,
    output_stride: usize,
    callback: usize,
    cb_data: LPARAM,
) -> BOOL {
    let output_stride = output_stride as u32;
    let Some(tr) = get_transform(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if src_bits.is_null() || dst_bits.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let (Some(in_bpp), Some(out_bpp)) = (bmformat_bpp(input_fmt), bmformat_bpp(output_fmt)) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let in_row = if input_stride == 0 {
        ((width as usize * in_bpp) + 3) & !3
    } else {
        input_stride as usize
    };
    let out_row = if output_stride == 0 {
        ((width as usize * out_bpp) + 3) & !3
    } else {
        output_stride as usize
    };

    for y in 0..height as usize {
        let src_line = src_bits.add(y * in_row);
        let dst_line = dst_bits.add(y * out_row);
        for x in 0..width as usize {
            let (in_rgb, alpha, is_gray) = read_bm_pixel(src_line.add(x * in_bpp), input_fmt);
            let (out_rgb, out_gray) = if tr.identity_rgb && !is_gray {
                let g = 0.2126 * in_rgb[0] + 0.7152 * in_rgb[1] + 0.0722 * in_rgb[2];
                (in_rgb, g)
            } else {
                let xyz = if is_gray {
                    tr.src.gray_to_xyz(in_rgb[0])
                } else {
                    tr.src.rgb_to_xyz(in_rgb)
                };
                (tr.dst.xyz_to_rgb(xyz), tr.dst.xyz_to_gray(xyz))
            };
            write_bm_pixel(dst_line.add(x * out_bpp), output_fmt, out_rgb, out_gray, alpha);
        }
        if callback != 0 {
            let cont = crate::call_guest8(
                callback,
                height as u64,
                (y + 1) as u64,
                cb_data as u64,
                0,
                0,
                0,
                0,
                0,
            ) as BOOL;
            if cont == FALSE {
                return FALSE;
            }
        }
    }
    TRUE
}

pub unsafe extern "win64" fn CheckColors(
    handle: HANDLE,
    input: *const COLOR,
    count: u32,
    input_type: u32,
    result: *mut u8,
) -> BOOL {
    let Some(tr) = get_transform(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if count > 0 && (input.is_null() || result.is_null()) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    for i in 0..count as usize {
        let c_in = input.add(i).read_unaligned();
        let Some(xyz) = color_to_xyz(&c_in, input_type, &tr.src) else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let lin = mul_3x3_vec(tr.dst.from_xyz, xyz);
        let in_gamut = lin.iter().all(|&v| (-0.005..=1.005).contains(&v));
        result.add(i).write_unaligned(if in_gamut { 0 } else { 255 });
    }
    TRUE
}

pub unsafe extern "win64" fn CheckBitmapBits(
    handle: HANDLE,
    src_bits: *const u8,
    input_fmt: u32,
    width: u32,
    height: u32,
    input_stride: u32,
    result: *mut u8,
    callback: usize,
    cb_data: LPARAM,
) -> BOOL {
    let Some(tr) = get_transform(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(in_bpp) = bmformat_bpp(input_fmt) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if src_bits.is_null() || result.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let in_row = if input_stride == 0 {
        ((width as usize * in_bpp) + 3) & !3
    } else {
        input_stride as usize
    };
    for y in 0..height as usize {
        let src_line = src_bits.add(y * in_row);
        for x in 0..width as usize {
            let (in_rgb, _, is_gray) = read_bm_pixel(src_line.add(x * in_bpp), input_fmt);
            let xyz = if is_gray {
                tr.src.gray_to_xyz(in_rgb[0])
            } else {
                tr.src.rgb_to_xyz(in_rgb)
            };
            let lin = mul_3x3_vec(tr.dst.from_xyz, xyz);
            let in_gamut = lin.iter().all(|&v| (-0.005..=1.005).contains(&v));
            result
                .add(y * width as usize + x)
                .write_unaligned(if in_gamut { 0 } else { 255 });
        }
        if callback != 0 {
            let cont = crate::call_guest8(
                callback,
                height as u64,
                (y + 1) as u64,
                cb_data as u64,
                0,
                0,
                0,
                0,
                0,
            ) as BOOL;
            if cont == FALSE {
                return FALSE;
            }
        }
    }
    TRUE
}

pub unsafe extern "win64" fn CreateProfileFromLogColorSpaceW(
    space: *const c_void,
    out_buf: *mut *mut u8,
) -> BOOL {
    if space.is_null() || out_buf.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    out_buf.write_unaligned(std::ptr::null_mut());
    let pfx = (space as *const LogColorSpacePrefix).read_unaligned();
    let icc = if pfx.lcs_cs_type == LCS_CALIBRATED_RGB {
        let m = model_from_log_color_space(&pfx);
        let gr = if pfx.gamma_red > 0 { pfx.gamma_red as f64 / 65536.0 } else { 2.2 };
        let gg = if pfx.gamma_green > 0 { pfx.gamma_green as f64 / 65536.0 } else { 2.2 };
        let gb = if pfx.gamma_blue > 0 { pfx.gamma_blue as f64 / 65536.0 } else { 2.2 };
        build_icc_rgb_profile(
            "Calibrated RGB Profile",
            [m.to_xyz[0][0], m.to_xyz[1][0], m.to_xyz[2][0]],
            [m.to_xyz[0][1], m.to_xyz[1][1], m.to_xyz[2][1]],
            [m.to_xyz[0][2], m.to_xyz[1][2], m.to_xyz[2][2]],
            make_gamma_curv_tag(gr),
            Some(make_gamma_curv_tag(gg)),
            Some(make_gamma_curv_tag(gb)),
        )
    } else {
        builtin_srgb_icc_bytes().clone()
    };
    let mem = GlobalAlloc(0x0040, icc.len()) as *mut u8;
    if mem.is_null() {
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(icc.as_ptr(), mem, icc.len());
    out_buf.write_unaligned(mem);
    TRUE
}

pub unsafe extern "win64" fn CreateProfileFromLogColorSpaceA(
    space: *const c_void,
    out_buf: *mut *mut u8,
) -> BOOL {
    CreateProfileFromLogColorSpaceW(space, out_buf)
}

pub unsafe extern "win64" fn InstallColorProfileW(machine: LPCWSTR, profile: LPCWSTR) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if profile.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let src_s = strings::read_wide_z(profile, 4096);
    let Some((bytes, _)) = load_profile_bytes_from_path(&src_s) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    if !is_valid_icc_profile(&bytes) {
        set_last_error(ERROR_INVALID_PROFILE);
        return FALSE;
    }
    let dest_win = format!("{DEFAULT_COLOR_DIR_WIN}\\{}", basename_str(&src_s));
    if let Some(dest_host) = vfs::to_host(&dest_win) {
        if let Some(parent) = dest_host.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&dest_host, &bytes).is_ok() {
            state().lock().unwrap_or_else(|e| e.into_inner()).catalog.register(&src_s);
            return TRUE;
        }
    }
    FALSE
}

pub unsafe extern "win64" fn InstallColorProfileA(machine: LPCSTR, profile: LPCSTR) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if profile.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let w = strings::to_wide_z(&strings::read_ansi_z(profile, 4096));
    InstallColorProfileW(std::ptr::null(), w.as_ptr())
}

pub unsafe extern "win64" fn UninstallColorProfileW(
    machine: LPCWSTR,
    profile: LPCWSTR,
    delete: BOOL,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if profile.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let name = strings::read_wide_z(profile, 4096);
    let Some((base, _)) = catalog::installed(&name) else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    if delete != FALSE {
        let installed = resolve_profile_win_path(&base);
        if vfs::to_host(&installed).is_none_or(|hp| std::fs::remove_file(hp).is_err()) {
            set_last_error(ERROR_FILE_NOT_FOUND);
            return FALSE;
        }
    }
    catalog::forget(&base);
    TRUE
}

pub unsafe extern "win64" fn UninstallColorProfileA(
    machine: LPCSTR,
    profile: LPCSTR,
    delete: BOOL,
) -> BOOL {
    if !machine.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if profile.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let w = strings::to_wide_z(&strings::read_ansi_z(profile, 4096));
    UninstallColorProfileW(std::ptr::null(), w.as_ptr(), delete)
}

pub unsafe extern "win64" fn GetCMMInfo(handle: HANDLE, info: u32) -> u32 {
    if get_transform(handle).is_none() {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    match info {
        CMM_WIN_VERSION => 0x0004_0000,
        CMM_IDENT => state().lock().unwrap_or_else(|e| e.into_inner()).selected_cmm,
        CMM_DRIVER_VERSION | CMM_DLL_VERSION | CMM_VERSION => 0x0001_0000,
        CMM_DESCRIPTION => 0,
        _ => 0,
    }
}

pub unsafe extern "win64" fn SelectCMM(cmm_id: u32) -> BOOL {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.selected_cmm = if cmm_id == 0 { u32::from_be_bytes(*b"MSFT") } else { cmm_id };
    TRUE
}

pub unsafe extern "win64" fn RegisterCMMW(machine: LPCWSTR, cmm_id: u32, dll: LPCWSTR) -> BOOL {
    if !machine.is_null() || dll.is_null() || cmm_id == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let s = strings::read_wide_z(dll, 1024);
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registered_cmms
        .insert(cmm_id, s);
    TRUE
}

pub unsafe extern "win64" fn RegisterCMMA(machine: LPCSTR, cmm_id: u32, dll: LPCSTR) -> BOOL {
    if !machine.is_null() || dll.is_null() || cmm_id == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let s = strings::read_ansi_z(dll, 1024);
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registered_cmms
        .insert(cmm_id, s);
    TRUE
}

pub unsafe extern "win64" fn UnregisterCMMW(machine: LPCWSTR, cmm_id: u32) -> BOOL {
    if !machine.is_null() || cmm_id == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let removed = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registered_cmms
        .remove(&cmm_id);
    if removed.is_some() { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn UnregisterCMMA(machine: LPCSTR, cmm_id: u32) -> BOOL {
    UnregisterCMMW(machine as LPCWSTR, cmm_id)
}

pub unsafe extern "win64" fn GetNamedProfileInfo(
    handle: HANDLE,
    info: *mut NAMED_PROFILE_INFO,
) -> BOOL {
    let Some(obj) = get_profile(handle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if info.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let p = obj.lock().unwrap_or_else(|e| e.into_inner());
    let Some((_, tag)) = find_tag(&p.data, TAG_NCL2) else {
        set_last_error(ERROR_INVALID_PROFILE);
        return FALSE;
    };
    if tag.len() < 84 {
        set_last_error(ERROR_INVALID_PROFILE);
        return FALSE;
    }
    let mut out = NAMED_PROFILE_INFO {
        dw_flags: read_be_u32(tag, 8).unwrap_or(0),
        dw_count: read_be_u32(tag, 12).unwrap_or(0),
        dw_count_dev_coordinates: read_be_u32(tag, 16).unwrap_or(0),
        sz_prefix: [0; 32],
        sz_suffix: [0; 32],
    };
    out.sz_prefix.copy_from_slice(&tag[20..52]);
    out.sz_suffix.copy_from_slice(&tag[52..84]);
    info.write_unaligned(out);
    TRUE
}

pub unsafe extern "win64" fn ConvertColorNameToIndex(
    handle: HANDLE,
    _names: *const c_void,
    _indices: *mut u32,
    _count: u32,
) -> BOOL {
    if get_profile(handle).is_none() {
        set_last_error(ERROR_INVALID_HANDLE);
    } else {
        set_last_error(ERROR_NOT_SUPPORTED);
    }
    FALSE
}

pub unsafe extern "win64" fn ConvertIndexToColorName(
    handle: HANDLE,
    _indices: *const u32,
    _names: *mut c_void,
    _count: u32,
) -> BOOL {
    if get_profile(handle).is_none() {
        set_last_error(ERROR_INVALID_HANDLE);
    } else {
        set_last_error(ERROR_NOT_SUPPORTED);
    }
    FALSE
}

pub unsafe extern "win64" fn CreateDeviceLinkProfile(
    _profiles: *const HANDLE,
    _n_profiles: u32,
    _intents: *const u32,
    _n_intents: u32,
    _flags: u32,
    out_buf: *mut *mut u8,
    _cmm_index: u32,
) -> BOOL {
    if !out_buf.is_null() {
        out_buf.write_unaligned(std::ptr::null_mut());
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WcsOpenColorProfileW(
    cdmp: *const PROFILE,
    _camp: *const PROFILE,
    _gmmp: *const PROFILE,
    access: u32,
    sharing: u32,
    creation: u32,
    _flags: u32,
) -> HANDLE {
    OpenColorProfileW(cdmp, access, sharing, creation)
}

pub unsafe extern "win64" fn WcsOpenColorProfileA(
    cdmp: *const PROFILE,
    _camp: *const PROFILE,
    _gmmp: *const PROFILE,
    access: u32,
    sharing: u32,
    creation: u32,
    _flags: u32,
) -> HANDLE {
    OpenColorProfileA(cdmp, access, sharing, creation)
}

pub unsafe extern "win64" fn WcsCreateIccProfile(profile: HANDLE, _options: u32) -> HANDLE {
    let Some(obj) = get_profile(profile) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return std::ptr::null_mut();
    };
    let data = obj.lock().unwrap_or_else(|e| e.into_inner()).data.clone();
    let model = ParsedColorModel::from_icc(&data);
    let h = alloc_handle_id();
    state().lock().unwrap_or_else(|e| e.into_inner()).profiles.insert(
        h as usize,
        Arc::new(Mutex::new(ProfileObj {
            data,
            access: PROFILE_READ,
            host_path: None,
            dirty: false,
            model,
        })),
    );
    h
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mscms_icc_profile_parse_tags_and_edit() {
        unsafe {
            let mut srgb = builtin_srgb_icc_bytes().clone();
            let prof = PROFILE {
                dw_type: PROFILE_MEMBUFFER,
                p_profile_data: srgb.as_mut_ptr() as *mut c_void,
                cb_data_size: srgb.len() as u32,
            };
            let h = OpenColorProfileW(&prof, PROFILE_READWRITE, 0, 3);
            assert!(!h.is_null());

            let mut valid = FALSE;
            assert_eq!(IsColorProfileValid(h, &mut valid), TRUE);
            assert_eq!(valid, TRUE);

            let mut hdr = PROFILEHEADER::default();
            assert_eq!(GetColorProfileHeader(h, &mut hdr), TRUE);
            assert_eq!(hdr.ph_signature, ICC_SIGNATURE);
            assert_eq!(hdr.ph_class, CLASS_MONITOR);
            assert_eq!(hdr.ph_data_color_space, SPACE_RGB);
            assert_eq!(hdr.ph_connection_space, SPACE_XYZ);

            let mut count = 0u32;
            assert_eq!(GetCountColorProfileElements(h, &mut count), TRUE);
            assert_eq!(count, 9);

            // 1-based tag indexing.
            let mut tag1 = 0u32;
            assert_eq!(GetColorProfileElementTag(h, 0, &mut tag1), FALSE);
            assert_eq!(GetColorProfileElementTag(h, 1, &mut tag1), TRUE);
            assert_eq!(tag1, TAG_DESC);

            let mut present = FALSE;
            assert_eq!(IsColorProfileTagPresent(h, TAG_RTRC, &mut present), TRUE);
            assert_eq!(present, TRUE);
            assert_eq!(IsColorProfileTagPresent(h, u32::from_be_bytes(*b"zzzz"), &mut present), TRUE);
            assert_eq!(present, FALSE);

            // Query linked rTRC tag size then read it.
            let mut sz = 0u32;
            let mut is_ref = FALSE;
            assert_eq!(GetColorProfileElement(h, TAG_RTRC, 0, &mut sz, std::ptr::null_mut(), &mut is_ref), FALSE);
            assert_eq!(sz, 12 + 256 * 2);
            let mut buf = vec![0u8; sz as usize];
            assert_eq!(GetColorProfileElement(h, TAG_RTRC, 0, &mut sz, buf.as_mut_ptr() as *mut c_void, &mut is_ref), TRUE);
            assert_eq!(&buf[0..4], b"curv");
            assert_eq!(is_ref, TRUE); // shared with gTRC and bTRC!

            // Raw ICC export round-trip.
            let mut raw_sz = 0u32;
            assert_eq!(GetColorProfileFromHandle(h, std::ptr::null_mut(), &mut raw_sz), FALSE);
            assert_eq!(raw_sz as usize, srgb.len());
            let mut raw_buf = vec![0u8; raw_sz as usize];
            assert_eq!(GetColorProfileFromHandle(h, raw_buf.as_mut_ptr(), &mut raw_sz), TRUE);
            assert_eq!(raw_buf, srgb);

            assert_eq!(CloseColorProfile(h), TRUE);
            assert_eq!(CloseColorProfile(h), FALSE);
        }
    }

    #[test]
    fn mscms_color_and_bitmap_transforms_and_gamma_conversion() {
        unsafe {
            // Profile 1: standard sRGB (~2.2 piecewise curve).
            let mut srgb_bytes = builtin_srgb_icc_bytes().clone();
            let p_srgb = PROFILE {
                dw_type: PROFILE_MEMBUFFER,
                p_profile_data: srgb_bytes.as_mut_ptr() as *mut c_void,
                cb_data_size: srgb_bytes.len() as u32,
            };
            // Profile 2: linear RGB (gamma 1.0) with same sRGB primaries.
            let mut lin_bytes = build_icc_rgb_profile(
                "Linear sRGB",
                [0.43606567, 0.22248840, 0.01391602],
                [0.38514709, 0.71687317, 0.09707642],
                [0.14306641, 0.06060791, 0.71409607],
                make_gamma_curv_tag(1.0),
                None,
                None,
            );
            let p_lin = PROFILE {
                dw_type: PROFILE_MEMBUFFER,
                p_profile_data: lin_bytes.as_mut_ptr() as *mut c_void,
                cb_data_size: lin_bytes.len() as u32,
            };

            let h_srgb = OpenColorProfileA(&p_srgb, PROFILE_READ, 0, 3);
            let h_lin = OpenColorProfileA(&p_lin, PROFILE_READ, 0, 3);
            assert!(!h_srgb.is_null() && !h_lin.is_null());

            // 1. Identity sRGB -> sRGB TranslateBitmapBits matching Wine conformance byte order!
            let handles_id = [h_srgb, h_srgb];
            let intent = 0u32;
            let tr_id = CreateMultiProfileTransform(handles_id.as_ptr(), 2, &intent, 1, 0, 0);
            assert!(!tr_id.is_null());

            let src_bgr_triplet = [0x00u8, 0x00, 0xFF]; // BM_RGBTRIPLETS = [B=0, G=0, R=255]
            let mut dst_xbgr = [0u8; 4];
            assert_eq!(
                TranslateBitmapBits(tr_id, src_bgr_triplet.as_ptr(), BM_RGBTRIPLETS, 1, 1, 3, dst_xbgr.as_mut_ptr(), BM_xBGRQUADS, 4, 0, 0),
                TRUE
            );
            assert_eq!(dst_xbgr, [0xFF, 0x00, 0x00, 0x00]); // R=255, G=0, B=0, x=0

            let mut dst_xrgb = [0u8; 4];
            assert_eq!(
                TranslateBitmapBits(tr_id, src_bgr_triplet.as_ptr(), BM_RGBTRIPLETS, 1, 1, 3, dst_xrgb.as_mut_ptr(), BM_xRGBQUADS, 4, 0, 0),
                TRUE
            );
            assert_eq!(dst_xrgb, [0x00, 0x00, 0xFF, 0x00]); // B=0, G=0, R=255, x=0
            assert_eq!(DeleteColorTransform(tr_id), TRUE);

            // 2. Real nonlinear sRGB -> Linear RGB transform: sRGB 0.5 (~32768) -> linear ~0.214 (~14027).
            let handles_lin = [h_srgb, h_lin];
            let tr_lin = CreateMultiProfileTransform(handles_lin.as_ptr(), 2, &intent, 1, 0, 0);
            assert!(!tr_lin.is_null());

            let in_colors = [
                COLOR { words: [32768, 32768, 32768, 0], pad: [0; 8] },
                COLOR { words: [65535, 0, 0, 0], pad: [0; 8] },
            ];
            let mut out_colors = [COLOR { words: [0; 4], pad: [0; 8] }; 2];
            assert_eq!(
                TranslateColors(tr_lin, in_colors.as_ptr(), 2, COLOR_RGB, out_colors.as_mut_ptr(), COLOR_RGB),
                TRUE
            );
            // Mid-gray in sRGB is ~21.4% linear light!
            assert!((out_colors[0].words[0] as i32 - 14027).abs() < 400, "got {}", out_colors[0].words[0]);
            assert!((out_colors[1].words[0] as i32 - 65535).abs() < 100);
            assert!(out_colors[1].words[1] < 100);

            // RGB -> Lab conversion produces L* ~ 53.4 for sRGB 50% gray.
            let mut out_lab = [COLOR { words: [0; 4], pad: [0; 8] }; 1];
            assert_eq!(
                TranslateColors(tr_lin, in_colors.as_ptr(), 1, COLOR_RGB, out_lab.as_mut_ptr(), COLOR_LAB),
                TRUE
            );
            let l_star = out_lab[0].words[0] as f64 / 652.8;
            assert!((l_star - 53.4).abs() < 1.5, "got L*={l_star}");

            assert_eq!(DeleteColorTransform(tr_lin), TRUE);
            assert_eq!(CloseColorProfile(h_lin), TRUE);
            assert_eq!(CloseColorProfile(h_srgb), TRUE);
        }
    }

    #[test]
    fn mscms_directory_standard_profiles_associations_and_enum() {
        unsafe {
            let mut sz = 0u32;
            assert_eq!(GetColorDirectoryA(std::ptr::null(), std::ptr::null_mut(), &mut sz), FALSE);
            let mut dir_buf = vec![0u8; sz as usize];
            assert_eq!(GetColorDirectoryA(std::ptr::null(), dir_buf.as_mut_ptr(), &mut sz), TRUE);
            assert_eq!(&dir_buf[..dir_buf.len() - 1], DEFAULT_COLOR_DIR_WIN.as_bytes());

            let mut srgb_sz = 0u32;
            assert_eq!(GetStandardColorSpaceProfileW(std::ptr::null(), LCS_sRGB, std::ptr::null_mut(), &mut srgb_sz), FALSE);
            let mut srgb_buf = vec![0u16; (srgb_sz / 2) as usize];
            assert_eq!(GetStandardColorSpaceProfileW(std::ptr::null(), LCS_sRGB, srgb_buf.as_mut_ptr(), &mut srgb_sz), TRUE);
            let srgb_path = strings::read_wide_z(srgb_buf.as_ptr(), 512);
            assert!(srgb_path.ends_with(DEFAULT_SRGB_FILENAME));

            // Unaligned (odd-address) LPWSTR guest buffers must work without alignment UB.
            let mut dir_w_sz = 0u32;
            assert_eq!(GetColorDirectoryW(std::ptr::null(), std::ptr::null_mut(), &mut dir_w_sz), FALSE);
            let mut unaligned_raw = vec![0u8; (dir_w_sz as usize).max(srgb_sz as usize) + 64];
            let odd_ptr = unaligned_raw.as_mut_ptr().add(1) as LPWSTR;
            assert_eq!(odd_ptr as usize & 1, 1);
            let mut sz_copy = dir_w_sz;
            assert_eq!(GetColorDirectoryW(std::ptr::null(), odd_ptr, &mut sz_copy), TRUE);
            assert_eq!(strings::read_wide_z(odd_ptr, 512), DEFAULT_COLOR_DIR_WIN);

            let mut srgb_sz_copy = srgb_sz;
            assert_eq!(GetStandardColorSpaceProfileW(std::ptr::null(), LCS_sRGB, odd_ptr, &mut srgb_sz_copy), TRUE);
            assert!(strings::read_wide_z(odd_ptr, 512).ends_with(DEFAULT_SRGB_FILENAME));

            let mut wcs_sz = 0u32;
            assert_eq!(WcsGetDefaultColorProfileSize(0, std::ptr::null(), 0, 0, 0, &mut wcs_sz), TRUE);
            assert_eq!(WcsGetDefaultColorProfile(0, std::ptr::null(), 0, 0, 0, wcs_sz, odd_ptr), TRUE);
            assert_eq!(strings::read_wide_z(odd_ptr, 512), DEFAULT_SRGB_FILENAME);

            // Associate & disassociate built-in sRGB profile with a display device.
            let dev = b"DISPLAY1\0";
            let prof = b"sRGB Color Space Profile.icm\0";
            assert_eq!(AssociateColorProfileWithDeviceA(std::ptr::null(), prof.as_ptr(), dev.as_ptr()), TRUE);

            // EnumColorProfilesA filtering by ET_DATACOLORSPACE = RGB.
            let rec = ENUMTYPEA {
                dw_size: std::mem::size_of::<ENUMTYPEA>() as u32,
                dw_version: ENUM_TYPE_VERSION,
                dw_fields: ET_DATACOLORSPACE | ET_DEVICENAME,
                p_device_name: dev.as_ptr(),
                dw_media_type: 0,
                dw_dithering_mode: 0,
                dw_resolution: [0; 2],
                dw_cmm_type: 0,
                dw_class: 0,
                dw_data_color_space: SPACE_RGB,
                dw_connection_space: 0,
                dw_signature: 0,
                dw_platform: 0,
                dw_profile_flags: 0,
                dw_manufacturer: 0,
                dw_model: 0,
                dw_attributes: [0; 2],
                dw_rendering_intent: 0,
                dw_creator: 0,
                dw_device_class: 0,
            };
            let mut buf_sz = 0u32;
            let mut n_prof = 0u32;
            assert_eq!(EnumColorProfilesA(std::ptr::null(), &rec, std::ptr::null_mut(), &mut buf_sz, &mut n_prof), FALSE);
            assert!(n_prof >= 1 && buf_sz > 2);
            let mut enum_buf = vec![0u8; buf_sz as usize];
            assert_eq!(EnumColorProfilesA(std::ptr::null(), &rec, enum_buf.as_mut_ptr(), &mut buf_sz, &mut n_prof), TRUE);
            let first_name = strings::read_ansi_z(enum_buf.as_ptr(), 512);
            assert_eq!(first_name, DEFAULT_SRGB_FILENAME);

            assert_eq!(DisassociateColorProfileFromDeviceA(std::ptr::null(), prof.as_ptr(), dev.as_ptr()), TRUE);
        }
    }

    #[test]
    fn mscms_logcolorspace_transform_gamut_and_tag_mutation() {
        unsafe {
            let mut srgb_bytes = builtin_srgb_icc_bytes().clone();
            let prof = PROFILE {
                dw_type: PROFILE_MEMBUFFER,
                p_profile_data: srgb_bytes.as_mut_ptr() as *mut c_void,
                cb_data_size: srgb_bytes.len() as u32,
            };
            let h = OpenColorProfileW(&prof, PROFILE_READWRITE, 0, 3);
            assert!(!h.is_null());

            // CreateColorTransformW with LCS_sRGB + CheckColors.
            let mut lcs = [0u8; 68 + 520];
            let pfx = LogColorSpacePrefix {
                lcs_signature: 0x5053_4F43,
                lcs_version: 0x400,
                lcs_size: lcs.len() as u32,
                lcs_cs_type: LCS_sRGB,
                lcs_intent: 0,
                red: CIEXYZ::default(),
                green: CIEXYZ::default(),
                blue: CIEXYZ::default(),
                gamma_red: 0,
                gamma_green: 0,
                gamma_blue: 0,
            };
            std::ptr::write_unaligned(lcs.as_mut_ptr() as *mut LogColorSpacePrefix, pfx);
            let tr = CreateColorTransformW(lcs.as_ptr() as *const c_void, h, std::ptr::null_mut(), 0);
            assert!(!tr.is_null());
            assert_eq!(GetCMMInfo(tr, CMM_WIN_VERSION), 0x0004_0000);

            let c = COLOR { words: [12000, 32000, 54000, 0], pad: [0; 8] };
            let mut gamut = [0xFFu8; 1];
            assert_eq!(CheckColors(tr, &c, 1, COLOR_RGB, gamut.as_mut_ptr()), TRUE);
            assert_eq!(gamut[0], 0); // in-gamut
            assert_eq!(DeleteColorTransform(tr), TRUE);

            // CreateProfileFromLogColorSpaceW allocates valid ICC bytes.
            let mut out_icc: *mut u8 = std::ptr::null_mut();
            assert_eq!(CreateProfileFromLogColorSpaceW(lcs.as_ptr() as *const c_void, &mut out_icc), TRUE);
            assert!(!out_icc.is_null());
            let sz_be = u32::from_be_bytes([*out_icc, *out_icc.add(1), *out_icc.add(2), *out_icc.add(3)]);
            assert!(sz_be >= 132);
            crate::kernel32::memory::GlobalFree(out_icc as *mut c_void);

            // Add & populate a custom tag via SetColorProfileElementSize / SetColorProfileElement.
            let custom_tag = u32::from_be_bytes(*b"tst1");
            assert_eq!(SetColorProfileElementSize(h, custom_tag, 8), TRUE);
            let payload = b"ABCDEFGH";
            let mut wr_sz = 8u32;
            assert_eq!(SetColorProfileElement(h, custom_tag, 0, &mut wr_sz, payload.as_ptr() as *const c_void), TRUE);
            let mut rd_buf = [0u8; 8];
            let mut rd_sz = 8u32;
            let mut linked = TRUE;
            assert_eq!(GetColorProfileElement(h, custom_tag, 0, &mut rd_sz, rd_buf.as_mut_ptr() as *mut c_void, &mut linked), TRUE);
            assert_eq!(&rd_buf, payload);
            assert_eq!(linked, FALSE);

            assert_eq!(CloseColorProfile(h), TRUE);
        }
    }
}
