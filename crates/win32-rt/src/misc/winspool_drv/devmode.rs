//! DEVMODEA/DEVMODEW definitions, validation, conversion, capability tables,
//! and unaligned-safe packed buffer serialization for the print spooler.
//!
//! Ported from Wine 11.23 dlls/winspool.drv/ (LGPL-2.1-or-later).

use crate::types::*;

pub const CCHDEVICENAME: usize = 32;
pub const CCHFORMNAME: usize = 32;

pub const DM_SPECVERSION: u16 = 0x0401;

// DocumentProperties / ExtDeviceMode fMode flags
pub const DM_UPDATE: u32 = 1;
pub const DM_COPY: u32 = 2;
pub const DM_PROMPT: u32 = 4;
pub const DM_MODIFY: u32 = 8;
pub const DM_IN_BUFFER: u32 = DM_MODIFY;
pub const DM_IN_PROMPT: u32 = DM_PROMPT;
pub const DM_OUT_BUFFER: u32 = DM_COPY;
pub const DM_OUT_DEFAULT: u32 = DM_UPDATE;

// dmFields flags
pub const DM_ORIENTATION: u32 = 0x0000_0001;
pub const DM_PAPERSIZE: u32 = 0x0000_0002;
pub const DM_PAPERLENGTH: u32 = 0x0000_0004;
pub const DM_PAPERWIDTH: u32 = 0x0000_0008;
pub const DM_SCALE: u32 = 0x0000_0010;
pub const DM_POSITION: u32 = 0x0000_0020;
pub const DM_NUP: u32 = 0x0000_0040;
pub const DM_DISPLAYORIENTATION: u32 = 0x0000_0080;
pub const DM_COPIES: u32 = 0x0000_0100;
pub const DM_DEFAULTSOURCE: u32 = 0x0000_0200;
pub const DM_PRINTQUALITY: u32 = 0x0000_0400;
pub const DM_COLOR: u32 = 0x0000_0800;
pub const DM_DUPLEX: u32 = 0x0000_1000;
pub const DM_YRESOLUTION: u32 = 0x0000_2000;
pub const DM_TTOPTION: u32 = 0x0000_4000;
pub const DM_COLLATE: u32 = 0x0000_8000;
pub const DM_FORMNAME: u32 = 0x0001_0000;
pub const DM_LOGPIXELS: u32 = 0x0002_0000;
pub const DM_BITSPERPEL: u32 = 0x0004_0000;
pub const DM_PELSWIDTH: u32 = 0x0008_0000;
pub const DM_PELSHEIGHT: u32 = 0x0010_0000;
pub const DM_DISPLAYFLAGS: u32 = 0x0020_0000;
pub const DM_DISPLAYFREQUENCY: u32 = 0x0040_0000;
pub const DM_ICMMETHOD: u32 = 0x0080_0000;
pub const DM_ICMINTENT: u32 = 0x0100_0000;
pub const DM_MEDIATYPE: u32 = 0x0200_0000;
pub const DM_DITHERTYPE: u32 = 0x0400_0000;
pub const DM_PANNINGWIDTH: u32 = 0x0800_0000;
pub const DM_PANNINGHEIGHT: u32 = 0x1000_0000;
pub const DM_DISPLAYFIXEDOUTPUT: u32 = 0x2000_0000;

// Orientation, color, duplex, collate, TrueType, bin, paper constants
pub const DMORIENT_PORTRAIT: i16 = 1;
pub const DMORIENT_LANDSCAPE: i16 = 2;

pub const DMPAPER_LETTER: i16 = 1;
pub const DMPAPER_LEGAL: i16 = 5;
pub const DMPAPER_EXECUTIVE: i16 = 7;
pub const DMPAPER_A3: i16 = 8;
pub const DMPAPER_A4: i16 = 9;
pub const DMPAPER_A5: i16 = 11;
pub const DMPAPER_B4: i16 = 12;
pub const DMPAPER_B5: i16 = 13;

pub const DMBIN_UPPER: i16 = 1;
pub const DMBIN_MANUAL: i16 = 4;
pub const DMBIN_AUTO: i16 = 7;

pub const DMCOLOR_MONOCHROME: i16 = 1;
pub const DMCOLOR_COLOR: i16 = 2;

pub const DMDUP_SIMPLEX: i16 = 1;
pub const DMTT_DOWNLOAD: i16 = 2;
pub const DMCOLLATE_FALSE: i16 = 0;
pub const DMCOLLATE_TRUE: i16 = 1;

// DeviceCapabilities indices
pub const DC_FIELDS: u16 = 1;
pub const DC_PAPERS: u16 = 2;
pub const DC_PAPERSIZE: u16 = 3;
pub const DC_MINEXTENT: u16 = 4;
pub const DC_MAXEXTENT: u16 = 5;
pub const DC_BINS: u16 = 6;
pub const DC_DUPLEX: u16 = 7;
pub const DC_SIZE: u16 = 8;
pub const DC_EXTRA: u16 = 9;
pub const DC_VERSION: u16 = 10;
pub const DC_DRIVER: u16 = 11;
pub const DC_BINNAMES: u16 = 12;
pub const DC_ENUMRESOLUTIONS: u16 = 13;
pub const DC_FILEDEPENDENCIES: u16 = 14;
pub const DC_TRUETYPE: u16 = 15;
pub const DC_PAPERNAMES: u16 = 16;
pub const DC_ORIENTATION: u16 = 17;
pub const DC_COPIES: u16 = 18;
pub const DC_BINADJUST: u16 = 19;
pub const DC_EMF_COMPLIANT: u16 = 20;
pub const DC_DATATYPE_PRODUCED: u16 = 21;
pub const DC_COLLATE: u16 = 22;
pub const DC_MANUFACTURER: u16 = 23;
pub const DC_MODEL: u16 = 24;
pub const DC_PERSONALITY: u16 = 25;
pub const DC_PRINTRATE: u16 = 26;
pub const DC_PRINTRATEUNIT: u16 = 27;
pub const DC_PRINTERMEM: u16 = 28;
pub const DC_MEDIAREADY: u16 = 29;
pub const DC_STAPLE: u16 = 30;
pub const DC_PRINTRATEPPM: u16 = 31;
pub const DC_COLORDEVICE: u16 = 32;
pub const DC_NUP: u16 = 33;
pub const DC_MEDIATYPENAMES: u16 = 34;
pub const DC_MEDIATYPES: u16 = 35;

pub const DCTT_DOWNLOAD: i32 = 0x02;
pub const PRINTRATEUNIT_PPM: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DEVMODEA {
    pub dmDeviceName: [u8; CCHDEVICENAME],
    pub dmSpecVersion: u16,
    pub dmDriverVersion: u16,
    pub dmSize: u16,
    pub dmDriverExtra: u16,
    pub dmFields: u32,
    pub dmOrientation: i16,
    pub dmPaperSize: i16,
    pub dmPaperLength: i16,
    pub dmPaperWidth: i16,
    pub dmScale: i16,
    pub dmCopies: i16,
    pub dmDefaultSource: i16,
    pub dmPrintQuality: i16,
    pub dmColor: i16,
    pub dmDuplex: i16,
    pub dmYResolution: i16,
    pub dmTTOption: i16,
    pub dmCollate: i16,
    pub dmFormName: [u8; CCHFORMNAME],
    pub dmLogPixels: u16,
    pub dmBitsPerPel: u32,
    pub dmPelsWidth: u32,
    pub dmPelsHeight: u32,
    pub dmDisplayFlags: u32,
    pub dmDisplayFrequency: u32,
    pub dmICMMethod: u32,
    pub dmICMIntent: u32,
    pub dmMediaType: u32,
    pub dmDitherType: u32,
    pub dmReserved1: u32,
    pub dmReserved2: u32,
    pub dmPanningWidth: u32,
    pub dmPanningHeight: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DEVMODEW {
    pub dmDeviceName: [u16; CCHDEVICENAME],
    pub dmSpecVersion: u16,
    pub dmDriverVersion: u16,
    pub dmSize: u16,
    pub dmDriverExtra: u16,
    pub dmFields: u32,
    pub dmOrientation: i16,
    pub dmPaperSize: i16,
    pub dmPaperLength: i16,
    pub dmPaperWidth: i16,
    pub dmScale: i16,
    pub dmCopies: i16,
    pub dmDefaultSource: i16,
    pub dmPrintQuality: i16,
    pub dmColor: i16,
    pub dmDuplex: i16,
    pub dmYResolution: i16,
    pub dmTTOption: i16,
    pub dmCollate: i16,
    pub dmFormName: [u16; CCHFORMNAME],
    pub dmLogPixels: u16,
    pub dmBitsPerPel: u32,
    pub dmPelsWidth: u32,
    pub dmPelsHeight: u32,
    pub dmDisplayFlags: u32,
    pub dmDisplayFrequency: u32,
    pub dmICMMethod: u32,
    pub dmICMIntent: u32,
    pub dmMediaType: u32,
    pub dmDitherType: u32,
    pub dmReserved1: u32,
    pub dmReserved2: u32,
    pub dmPanningWidth: u32,
    pub dmPanningHeight: u32,
}

const _: () = assert!(std::mem::size_of::<DEVMODEA>() == 156);
const _: () = assert!(std::mem::size_of::<DEVMODEW>() == 220);

impl Default for DEVMODEA {
    fn default() -> Self {
        // SAFETY: DEVMODEA is plain integer/array data where all-zeros is valid.
        unsafe { std::mem::zeroed() }
    }
}

impl Default for DEVMODEW {
    fn default() -> Self {
        // SAFETY: DEVMODEW is plain integer/array data where all-zeros is valid.
        unsafe { std::mem::zeroed() }
    }
}

pub fn fill_wide_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
    dst.fill(0);
    for (i, u) in s.encode_utf16().take(N.saturating_sub(1)).enumerate() {
        dst[i] = u;
    }
}

pub fn fill_ansi_fixed<const N: usize>(dst: &mut [u8; N], s: &str) {
    dst.fill(0);
    let bytes = s.as_bytes();
    let n = bytes.len().min(N.saturating_sub(1));
    dst[..n].copy_from_slice(&bytes[..n]);
}

pub fn read_wide_fixed(src: &[u16]) -> String {
    let len = src.iter().position(|&c| c == 0).unwrap_or(src.len());
    String::from_utf16_lossy(&src[..len])
}

pub fn read_ansi_fixed(src: &[u8]) -> String {
    let len = src.iter().position(|&c| c == 0).unwrap_or(src.len());
    String::from_utf8_lossy(&src[..len]).into_owned()
}

pub fn default_devmode_w(printer_name: &str) -> DEVMODEW {
    let mut dm = DEVMODEW::default();
    fill_wide_fixed(&mut dm.dmDeviceName, printer_name);
    dm.dmSpecVersion = DM_SPECVERSION;
    dm.dmDriverVersion = 0x0600;
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    dm.dmDriverExtra = 0;
    dm.dmFields = DM_ORIENTATION
        | DM_PAPERSIZE
        | DM_PAPERLENGTH
        | DM_PAPERWIDTH
        | DM_SCALE
        | DM_COPIES
        | DM_DEFAULTSOURCE
        | DM_PRINTQUALITY
        | DM_COLOR
        | DM_DUPLEX
        | DM_YRESOLUTION
        | DM_TTOPTION
        | DM_COLLATE
        | DM_FORMNAME;
    dm.dmOrientation = DMORIENT_PORTRAIT;
    dm.dmPaperSize = DMPAPER_LETTER;
    dm.dmPaperWidth = 2159; // tenths of mm (8.5 in)
    dm.dmPaperLength = 2794; // tenths of mm (11.0 in)
    dm.dmScale = 100;
    dm.dmCopies = 1;
    dm.dmDefaultSource = DMBIN_AUTO;
    dm.dmPrintQuality = 600;
    dm.dmColor = DMCOLOR_COLOR;
    dm.dmDuplex = DMDUP_SIMPLEX;
    dm.dmYResolution = 600;
    dm.dmTTOption = DMTT_DOWNLOAD;
    dm.dmCollate = DMCOLLATE_FALSE;
    fill_wide_fixed(&mut dm.dmFormName, "Letter");
    dm.dmLogPixels = 600;
    dm
}

pub fn devmode_w_to_a(src: &DEVMODEW) -> DEVMODEA {
    let mut dst = DEVMODEA::default();
    fill_ansi_fixed(&mut dst.dmDeviceName, &read_wide_fixed(&src.dmDeviceName));
    dst.dmSpecVersion = src.dmSpecVersion;
    dst.dmDriverVersion = src.dmDriverVersion;
    dst.dmSize = std::mem::size_of::<DEVMODEA>() as u16;
    dst.dmDriverExtra = src.dmDriverExtra;
    dst.dmFields = src.dmFields;
    dst.dmOrientation = src.dmOrientation;
    dst.dmPaperSize = src.dmPaperSize;
    dst.dmPaperLength = src.dmPaperLength;
    dst.dmPaperWidth = src.dmPaperWidth;
    dst.dmScale = src.dmScale;
    dst.dmCopies = src.dmCopies;
    dst.dmDefaultSource = src.dmDefaultSource;
    dst.dmPrintQuality = src.dmPrintQuality;
    dst.dmColor = src.dmColor;
    dst.dmDuplex = src.dmDuplex;
    dst.dmYResolution = src.dmYResolution;
    dst.dmTTOption = src.dmTTOption;
    dst.dmCollate = src.dmCollate;
    fill_ansi_fixed(&mut dst.dmFormName, &read_wide_fixed(&src.dmFormName));
    dst.dmLogPixels = src.dmLogPixels;
    dst.dmBitsPerPel = src.dmBitsPerPel;
    dst.dmPelsWidth = src.dmPelsWidth;
    dst.dmPelsHeight = src.dmPelsHeight;
    dst.dmDisplayFlags = src.dmDisplayFlags;
    dst.dmDisplayFrequency = src.dmDisplayFrequency;
    dst.dmICMMethod = src.dmICMMethod;
    dst.dmICMIntent = src.dmICMIntent;
    dst.dmMediaType = src.dmMediaType;
    dst.dmDitherType = src.dmDitherType;
    dst.dmReserved1 = src.dmReserved1;
    dst.dmReserved2 = src.dmReserved2;
    dst.dmPanningWidth = src.dmPanningWidth;
    dst.dmPanningHeight = src.dmPanningHeight;
    dst
}

pub fn devmode_a_to_w(src: &DEVMODEA) -> DEVMODEW {
    let mut dst = DEVMODEW::default();
    fill_wide_fixed(&mut dst.dmDeviceName, &read_ansi_fixed(&src.dmDeviceName));
    dst.dmSpecVersion = src.dmSpecVersion;
    dst.dmDriverVersion = src.dmDriverVersion;
    dst.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    dst.dmDriverExtra = src.dmDriverExtra;
    dst.dmFields = src.dmFields;
    dst.dmOrientation = src.dmOrientation;
    dst.dmPaperSize = src.dmPaperSize;
    dst.dmPaperLength = src.dmPaperLength;
    dst.dmPaperWidth = src.dmPaperWidth;
    dst.dmScale = src.dmScale;
    dst.dmCopies = src.dmCopies;
    dst.dmDefaultSource = src.dmDefaultSource;
    dst.dmPrintQuality = src.dmPrintQuality;
    dst.dmColor = src.dmColor;
    dst.dmDuplex = src.dmDuplex;
    dst.dmYResolution = src.dmYResolution;
    dst.dmTTOption = src.dmTTOption;
    dst.dmCollate = src.dmCollate;
    fill_wide_fixed(&mut dst.dmFormName, &read_ansi_fixed(&src.dmFormName));
    dst.dmLogPixels = src.dmLogPixels;
    dst.dmBitsPerPel = src.dmBitsPerPel;
    dst.dmPelsWidth = src.dmPelsWidth;
    dst.dmPelsHeight = src.dmPelsHeight;
    dst.dmDisplayFlags = src.dmDisplayFlags;
    dst.dmDisplayFrequency = src.dmDisplayFrequency;
    dst.dmICMMethod = src.dmICMMethod;
    dst.dmICMIntent = src.dmICMIntent;
    dst.dmMediaType = src.dmMediaType;
    dst.dmDitherType = src.dmDitherType;
    dst.dmReserved1 = src.dmReserved1;
    dst.dmReserved2 = src.dmReserved2;
    dst.dmPanningWidth = src.dmPanningWidth;
    dst.dmPanningHeight = src.dmPanningHeight;
    dst
}

/// Merge fields specified in `input.dmFields` into `base`.
pub fn merge_devmode_w(base: &mut DEVMODEW, input: &DEVMODEW) {
    let f = input.dmFields;
    if f & DM_ORIENTATION != 0 {
        base.dmOrientation = input.dmOrientation;
        base.dmFields |= DM_ORIENTATION;
    }
    if f & DM_PAPERSIZE != 0 {
        base.dmPaperSize = input.dmPaperSize;
        base.dmFields |= DM_PAPERSIZE;
        if let Some(p) = SUPPORTED_PAPERS.iter().find(|p| p.id == input.dmPaperSize) {
            base.dmPaperWidth = p.width_tenth_mm as i16;
            base.dmPaperLength = p.height_tenth_mm as i16;
            fill_wide_fixed(&mut base.dmFormName, p.name);
        }
    }
    if f & DM_PAPERLENGTH != 0 {
        base.dmPaperLength = input.dmPaperLength;
        base.dmFields |= DM_PAPERLENGTH;
    }
    if f & DM_PAPERWIDTH != 0 {
        base.dmPaperWidth = input.dmPaperWidth;
        base.dmFields |= DM_PAPERWIDTH;
    }
    if f & DM_SCALE != 0 {
        base.dmScale = input.dmScale;
        base.dmFields |= DM_SCALE;
    }
    if f & DM_COPIES != 0 {
        base.dmCopies = input.dmCopies.max(1);
        base.dmFields |= DM_COPIES;
    }
    if f & DM_DEFAULTSOURCE != 0 {
        base.dmDefaultSource = input.dmDefaultSource;
        base.dmFields |= DM_DEFAULTSOURCE;
    }
    if f & DM_PRINTQUALITY != 0 {
        base.dmPrintQuality = input.dmPrintQuality;
        base.dmFields |= DM_PRINTQUALITY;
    }
    if f & DM_COLOR != 0 {
        base.dmColor = input.dmColor;
        base.dmFields |= DM_COLOR;
    }
    if f & DM_DUPLEX != 0 {
        base.dmDuplex = input.dmDuplex;
        base.dmFields |= DM_DUPLEX;
    }
    if f & DM_YRESOLUTION != 0 {
        base.dmYResolution = input.dmYResolution;
        base.dmFields |= DM_YRESOLUTION;
    }
    if f & DM_TTOPTION != 0 {
        base.dmTTOption = input.dmTTOption;
        base.dmFields |= DM_TTOPTION;
    }
    if f & DM_COLLATE != 0 {
        base.dmCollate = input.dmCollate;
        base.dmFields |= DM_COLLATE;
    }
    if f & DM_FORMNAME != 0 {
        base.dmFormName = input.dmFormName;
        base.dmFields |= DM_FORMNAME;
    }
    if f & DM_LOGPIXELS != 0 {
        base.dmLogPixels = input.dmLogPixels;
        base.dmFields |= DM_LOGPIXELS;
    }
    if f & DM_NUP != 0 {
        base.dmDisplayFlags = input.dmDisplayFlags;
        base.dmFields |= DM_NUP;
    }
    if f & DM_ICMMETHOD != 0 {
        base.dmICMMethod = input.dmICMMethod;
        base.dmFields |= DM_ICMMETHOD;
    }
    if f & DM_ICMINTENT != 0 {
        base.dmICMIntent = input.dmICMIntent;
        base.dmFields |= DM_ICMINTENT;
    }
    if f & DM_MEDIATYPE != 0 {
        base.dmMediaType = input.dmMediaType;
        base.dmFields |= DM_MEDIATYPE;
    }
    if f & DM_DITHERTYPE != 0 {
        base.dmDitherType = input.dmDitherType;
        base.dmFields |= DM_DITHERTYPE;
    }
}

/// Read up to `size_of::<DEVMODEW>()` bytes from a possibly partial/unaligned guest `DEVMODEW`.
pub unsafe fn read_devmode_w_unaligned(ptr: *const DEVMODEW) -> Option<DEVMODEW> {
    if ptr.is_null() {
        return None;
    }
    let dm_size = std::ptr::read_unaligned((ptr as *const u8).add(68) as *const u16) as usize;
    let copy_len = dm_size.min(std::mem::size_of::<DEVMODEW>());
    let mut dm = DEVMODEW::default();
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(ptr as *const u8, (&mut dm as *mut DEVMODEW) as *mut u8, copy_len);
    }
    Some(dm)
}

/// Read up to `size_of::<DEVMODEA>()` bytes from a possibly partial/unaligned guest `DEVMODEA`.
pub unsafe fn read_devmode_a_unaligned(ptr: *const DEVMODEA) -> Option<DEVMODEA> {
    if ptr.is_null() {
        return None;
    }
    let dm_size = std::ptr::read_unaligned((ptr as *const u8).add(36) as *const u16) as usize;
    let copy_len = dm_size.min(std::mem::size_of::<DEVMODEA>());
    let mut dm = DEVMODEA::default();
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(ptr as *const u8, (&mut dm as *mut DEVMODEA) as *mut u8, copy_len);
    }
    Some(dm)
}

pub unsafe fn write_devmode_w_unaligned(dst: *mut DEVMODEW, dm: &DEVMODEW) {
    if !dst.is_null() {
        std::ptr::copy_nonoverlapping(
            (dm as *const DEVMODEW) as *const u8,
            dst as *mut u8,
            std::mem::size_of::<DEVMODEW>(),
        );
    }
}

pub unsafe fn write_devmode_a_unaligned(dst: *mut DEVMODEA, dm: &DEVMODEA) {
    if !dst.is_null() {
        std::ptr::copy_nonoverlapping(
            (dm as *const DEVMODEA) as *const u8,
            dst as *mut u8,
            std::mem::size_of::<DEVMODEA>(),
        );
    }
}

/// Validate a guest `DEVMODEW` against its buffer `size` (ported from Wine `IsValidDevmodeW`).
pub unsafe fn is_valid_devmode_w(dm_ptr: *const DEVMODEW, size: usize) -> bool {
    const FIELDS_END: usize = 76; // offset_of(DEVMODEW, dmFields) + 4
    if dm_ptr.is_null() || size < FIELDS_END {
        return false;
    }
    let raw = dm_ptr as *const u8;
    let dm_size = std::ptr::read_unaligned(raw.add(68) as *const u16) as usize;
    let dm_extra = std::ptr::read_unaligned(raw.add(70) as *const u16) as usize;
    let dm_fields = std::ptr::read_unaligned(raw.add(72) as *const u32);

    if dm_size < FIELDS_END {
        return false;
    }
    let Some(total) = dm_size.checked_add(dm_extra) else {
        return false;
    };
    if size < total {
        return false;
    }

    const FIELD_MIN_SIZES_W: &[(u32, usize)] = &[
        (DM_ORIENTATION, 78),
        (DM_PAPERSIZE, 80),
        (DM_PAPERLENGTH, 82),
        (DM_PAPERWIDTH, 84),
        (DM_SCALE, 86),
        (DM_COPIES, 88),
        (DM_DEFAULTSOURCE, 90),
        (DM_PRINTQUALITY, 92),
        (DM_POSITION, 84),
        (DM_DISPLAYORIENTATION, 88),
        (DM_DISPLAYFIXEDOUTPUT, 92),
        (DM_COLOR, 94),
        (DM_DUPLEX, 96),
        (DM_YRESOLUTION, 98),
        (DM_TTOPTION, 100),
        (DM_COLLATE, 102),
        (DM_FORMNAME, 166),
        (DM_LOGPIXELS, 168),
        (DM_BITSPERPEL, 172),
        (DM_PELSWIDTH, 176),
        (DM_PELSHEIGHT, 180),
        (DM_DISPLAYFLAGS, 184),
        (DM_NUP, 184),
        (DM_DISPLAYFREQUENCY, 188),
        (DM_ICMMETHOD, 192),
        (DM_ICMINTENT, 196),
        (DM_MEDIATYPE, 200),
        (DM_DITHERTYPE, 204),
        (DM_PANNINGWIDTH, 216),
        (DM_PANNINGHEIGHT, 220),
    ];

    for &(flag, min_sz) in FIELD_MIN_SIZES_W {
        if (dm_fields & flag) != 0 && dm_size < min_sz {
            return false;
        }
    }
    true
}

/// Validate a guest `DEVMODEA` against its buffer `size`.
pub unsafe fn is_valid_devmode_a(dm_ptr: *const DEVMODEA, size: usize) -> bool {
    const FIELDS_END: usize = 44; // offset_of(DEVMODEA, dmFields) + 4
    if dm_ptr.is_null() || size < FIELDS_END {
        return false;
    }
    let raw = dm_ptr as *const u8;
    let dm_size = std::ptr::read_unaligned(raw.add(36) as *const u16) as usize;
    let dm_extra = std::ptr::read_unaligned(raw.add(38) as *const u16) as usize;
    let dm_fields = std::ptr::read_unaligned(raw.add(40) as *const u32);

    if dm_size < FIELDS_END {
        return false;
    }
    let Some(total) = dm_size.checked_add(dm_extra) else {
        return false;
    };
    if size < total {
        return false;
    }

    const FIELD_MIN_SIZES_A: &[(u32, usize)] = &[
        (DM_ORIENTATION, 46),
        (DM_PAPERSIZE, 48),
        (DM_PAPERLENGTH, 50),
        (DM_PAPERWIDTH, 52),
        (DM_SCALE, 54),
        (DM_COPIES, 56),
        (DM_DEFAULTSOURCE, 58),
        (DM_PRINTQUALITY, 60),
        (DM_POSITION, 52),
        (DM_DISPLAYORIENTATION, 56),
        (DM_DISPLAYFIXEDOUTPUT, 60),
        (DM_COLOR, 62),
        (DM_DUPLEX, 64),
        (DM_YRESOLUTION, 66),
        (DM_TTOPTION, 68),
        (DM_COLLATE, 70),
        (DM_FORMNAME, 102),
        (DM_LOGPIXELS, 104),
        (DM_BITSPERPEL, 108),
        (DM_PELSWIDTH, 112),
        (DM_PELSHEIGHT, 116),
        (DM_DISPLAYFLAGS, 120),
        (DM_NUP, 120),
        (DM_DISPLAYFREQUENCY, 124),
        (DM_ICMMETHOD, 128),
        (DM_ICMINTENT, 132),
        (DM_MEDIATYPE, 136),
        (DM_DITHERTYPE, 140),
        (DM_PANNINGWIDTH, 152),
        (DM_PANNINGHEIGHT, 156),
    ];

    for &(flag, min_sz) in FIELD_MIN_SIZES_A {
        if (dm_fields & flag) != 0 && dm_size < min_sz {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Standard paper, bin, and resolution capability tables
// ---------------------------------------------------------------------------

pub struct PaperSpec {
    pub id: i16,
    pub name: &'static str,
    pub width_tenth_mm: i32,
    pub height_tenth_mm: i32,
}

pub const SUPPORTED_PAPERS: &[PaperSpec] = &[
    PaperSpec { id: DMPAPER_LETTER, name: "Letter", width_tenth_mm: 2159, height_tenth_mm: 2794 },
    PaperSpec { id: DMPAPER_LEGAL, name: "Legal", width_tenth_mm: 2159, height_tenth_mm: 3556 },
    PaperSpec { id: DMPAPER_EXECUTIVE, name: "Executive", width_tenth_mm: 1842, height_tenth_mm: 2667 },
    PaperSpec { id: DMPAPER_A3, name: "A3", width_tenth_mm: 2970, height_tenth_mm: 4200 },
    PaperSpec { id: DMPAPER_A4, name: "A4", width_tenth_mm: 2100, height_tenth_mm: 2970 },
    PaperSpec { id: DMPAPER_A5, name: "A5", width_tenth_mm: 1480, height_tenth_mm: 2100 },
    PaperSpec { id: DMPAPER_B4, name: "B4 (JIS)", width_tenth_mm: 2570, height_tenth_mm: 3640 },
    PaperSpec { id: DMPAPER_B5, name: "B5 (JIS)", width_tenth_mm: 1820, height_tenth_mm: 2570 },
];

pub const SUPPORTED_BINS: &[(i16, &str)] = &[
    (DMBIN_AUTO, "Automatically Select"),
    (DMBIN_UPPER, "Upper Tray"),
    (DMBIN_MANUAL, "Manual Feed"),
];

pub const SUPPORTED_RESOLUTIONS: &[(i32, i32)] = &[
    (300, 300),
    (600, 600),
];

pub const SUPPORTED_MEDIA_TYPES: &[(u32, &str)] = &[
    (1, "Plain"),
    (2, "Transparency"),
    (3, "Glossy"),
];

// ---------------------------------------------------------------------------
// Unaligned-safe packed buffer builder for Win32 spooler Enum/Get APIs
// ---------------------------------------------------------------------------

/// Builds a contiguous Win32 spooler output buffer: fixed structs at offset 0,
/// followed by NUL-terminated strings / embedded structs whose pointer values
/// are relocated against `guest_base`.
pub struct PackedBuf {
    header: Vec<u8>,
    tail: Vec<u8>,
    guest_base: usize,
}

impl PackedBuf {
    pub fn new(header_bytes: usize, guest_base: usize) -> Self {
        Self {
            header: vec![0u8; header_bytes],
            tail: Vec::new(),
            guest_base,
        }
    }

    fn align_tail(&mut self, align: usize) {
        let cur = self.header.len() + self.tail.len();
        let rem = cur % align;
        if rem != 0 {
            self.tail.resize(self.tail.len() + (align - rem), 0);
        }
    }

    pub fn push_wide(&mut self, s: &str) -> *mut u16 {
        self.align_tail(2);
        let off = self.header.len() + self.tail.len();
        for u in s.encode_utf16() {
            self.tail.extend_from_slice(&u.to_le_bytes());
        }
        self.tail.extend_from_slice(&0u16.to_le_bytes());
        self.guest_base.wrapping_add(off) as *mut u16
    }

    pub fn push_wide_opt(&mut self, s: Option<&str>) -> *mut u16 {
        match s {
            Some(v) => self.push_wide(v),
            None => std::ptr::null_mut(),
        }
    }

    pub fn push_multi_wide(&mut self, items: &[String]) -> *mut u16 {
        self.align_tail(2);
        let off = self.header.len() + self.tail.len();
        for s in items {
            for u in s.encode_utf16() {
                self.tail.extend_from_slice(&u.to_le_bytes());
            }
            self.tail.extend_from_slice(&0u16.to_le_bytes());
        }
        self.tail.extend_from_slice(&0u16.to_le_bytes());
        self.guest_base.wrapping_add(off) as *mut u16
    }

    pub fn push_ansi(&mut self, s: &str) -> *mut u8 {
        let off = self.header.len() + self.tail.len();
        self.tail.extend_from_slice(s.as_bytes());
        self.tail.push(0);
        self.guest_base.wrapping_add(off) as *mut u8
    }

    pub fn push_ansi_opt(&mut self, s: Option<&str>) -> *mut u8 {
        match s {
            Some(v) => self.push_ansi(v),
            None => std::ptr::null_mut(),
        }
    }

    pub fn push_multi_ansi(&mut self, items: &[String]) -> *mut u8 {
        let off = self.header.len() + self.tail.len();
        for s in items {
            self.tail.extend_from_slice(s.as_bytes());
            self.tail.push(0);
        }
        self.tail.push(0);
        self.guest_base.wrapping_add(off) as *mut u8
    }

    pub fn push_bytes(&mut self, bytes: &[u8], align: usize) -> *mut u8 {
        self.align_tail(align.max(1));
        let off = self.header.len() + self.tail.len();
        self.tail.extend_from_slice(bytes);
        self.guest_base.wrapping_add(off) as *mut u8
    }

    pub fn push_devmode_w(&mut self, dm: &DEVMODEW) -> *mut DEVMODEW {
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (dm as *const DEVMODEW) as *const u8,
                std::mem::size_of::<DEVMODEW>(),
            )
        };
        self.push_bytes(bytes, 4) as *mut DEVMODEW
    }

    pub fn push_devmode_a(&mut self, dm: &DEVMODEA) -> *mut DEVMODEA {
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (dm as *const DEVMODEA) as *const u8,
                std::mem::size_of::<DEVMODEA>(),
            )
        };
        self.push_bytes(bytes, 4) as *mut DEVMODEA
    }

    pub fn write_header_struct<T: Copy>(&mut self, index: usize, value: &T) {
        let sz = std::mem::size_of::<T>();
        let off = index * sz;
        let bytes = unsafe { std::slice::from_raw_parts((value as *const T) as *const u8, sz) };
        self.header[off..off + sz].copy_from_slice(bytes);
    }

    pub fn total_len(&self) -> usize {
        self.header.len() + self.tail.len()
    }

    /// Commit to guest buffer (`p_buf`, `cb_buf`), setting `pcb_needed` and optional `pc_returned`.
    pub unsafe fn commit(
        self,
        p_buf: *mut u8,
        cb_buf: u32,
        pcb_needed: *mut u32,
        pc_returned: Option<(*mut u32, u32)>,
    ) -> BOOL {
        let needed = self.total_len();
        if !pcb_needed.is_null() {
            std::ptr::write_unaligned(pcb_needed, needed as u32);
        }
        if needed > 0 && (p_buf.is_null() || (cb_buf as usize) < needed) {
            if let Some((pc, _)) = pc_returned {
                if !pc.is_null() {
                    std::ptr::write_unaligned(pc, 0);
                }
            }
            crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
            return FALSE;
        }
        if needed > 0 {
            let hlen = self.header.len();
            if hlen > 0 {
                std::ptr::copy_nonoverlapping(self.header.as_ptr(), p_buf, hlen);
            }
            if !self.tail.is_empty() {
                std::ptr::copy_nonoverlapping(self.tail.as_ptr(), p_buf.add(hlen), self.tail.len());
            }
        }
        if let Some((pc, count)) = pc_returned {
            if !pc.is_null() {
                std::ptr::write_unaligned(pc, count);
            }
        }
        TRUE
    }
}
