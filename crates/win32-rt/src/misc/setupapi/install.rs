//! Per-set and per-device SetupAPI install parameter storage. These operations
//! do not load drivers, execute installer callbacks, or modify a device.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/devinst.c and include/setupapi.h.
//! Copyright (C) 2000 Andreas Mohr for CodeWeavers. LGPL-2.1-or-later.

use super::cfgmgr::accessible;
use super::devices::{finish, with_params};
use super::*;

const ERROR_NO_CLASSINSTALL_PARAMS: u32 = 0xe000_0215;
const DI_CLASSINSTALLPARAMS: u32 = 0x0010_0000;
const DRIVER_PATH: usize = 60;
const PATH_UNITS: usize = 260;
const CLASS_HEADER: usize = 8;

#[derive(Default)]
pub(super) struct InstallParams {
    pub(super) flags: u32,
    pub(super) flags_ex: u32,
    pub(super) drivers: super::drivers::Lists,
    pub(super) parent: usize,
    // Guest addresses remain opaque, including the optional message callback.
    handler: usize,
    context: usize,
    pub(super) file_queue: usize,
    class_reserved: usize,
    reserved: u32,
    pub(super) driver_path: Vec<u16>,
    class: Option<ClassParams>,
}

impl InstallParams {
    pub(super) fn new(parent: usize) -> Self {
        Self {
            parent,
            ..Default::default()
        }
    }

    pub(super) fn fixed_class_params(&self, expected_function: u32) -> Result<&[u8], u32> {
        let class = self.class.as_ref().ok_or(ERROR_NO_CLASSINSTALL_PARAMS)?;
        match class {
            ClassParams::Fixed(bytes)
                if bytes.len() >= CLASS_HEADER
                    && u32::from_le_bytes(bytes[4..8].try_into().unwrap()) == expected_function =>
            {
                Ok(bytes.as_slice())
            }
            _ => Err(ERROR_INVALID_PARAMETER),
        }
    }
}

// An embedded fixed-size field must terminate inside its own array. Preserve
// arbitrary UTF-16 units when both calls use the wide API.
pub(super) unsafe fn read_field(p: *const u8, units: usize, wide: bool) -> Result<Vec<u16>, u32> {
    if wide {
        let mut text = Vec::new();
        for i in 0..units {
            let unit = p.cast::<u16>().add(i).read_unaligned();
            if unit == 0 {
                return Ok(text);
            }
            text.push(unit);
        }
    } else {
        for i in 0..units {
            if p.add(i).read() == 0 {
                return Ok(String::from_utf8_lossy(std::slice::from_raw_parts(p, i))
                    .encode_utf16()
                    .collect());
            }
        }
    }
    Err(ERROR_INVALID_PARAMETER)
}

pub(super) fn field_bytes(value: &[u16], units: usize, wide: bool) -> Result<Vec<u8>, u32> {
    let mut bytes = if wide {
        value.iter().flat_map(|unit| unit.to_le_bytes()).collect()
    } else {
        String::from_utf16_lossy(value).into_bytes()
    };
    let capacity = units * if wide { 2 } else { 1 };
    if bytes.len() >= capacity {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    bytes.resize(capacity, 0);
    Ok(bytes)
}

// SP_DEVINSTALL_PARAMS has 4 bytes of padding before hwndParent, then five
// pointer-sized fields. DriverPath starts at byte 60, not 64.
unsafe fn check_params(p: *const u8, wide: bool, write: bool) -> Result<(), u32> {
    if p.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let expected = if wide { 584 } else { 320 };
    if !accessible(p as usize, expected, write)
        || p.cast::<u32>().read_unaligned() != expected as u32
    {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    Ok(())
}

unsafe fn set_params(set: HANDLE, data: *const u8, input: *const u8, wide: bool) -> BOOL {
    finish(with_params(set, data, |state| {
        check_params(input, wide, false)?;
        let flags = input.add(4).cast::<u32>().read_unaligned();
        if flags & DI_CLASSINSTALLPARAMS != 0 && state.class.is_none() {
            return Err(ERROR_NO_CLASSINSTALL_PARAMS);
        }
        let driver_path = read_field(input.add(DRIVER_PATH), PATH_UNITS, wide)?;
        // The list builder owns DI_DIDCLASS, DI_DIDCOMPAT, DI_MULTMFGS
        // and the corresponding DI_FLAGSEX_DID* bits.
        state.flags = (flags & !0x430) | (state.flags & 0x430);
        state.flags_ex =
            (input.add(8).cast::<u32>().read_unaligned() & !0x30) | (state.flags_ex & 0x30);
        state.parent = input.add(16).cast::<usize>().read_unaligned();
        state.handler = input.add(24).cast::<usize>().read_unaligned();
        state.context = input.add(32).cast::<usize>().read_unaligned();
        state.file_queue = input.add(40).cast::<usize>().read_unaligned();
        state.class_reserved = input.add(48).cast::<usize>().read_unaligned();
        state.reserved = input.add(56).cast::<u32>().read_unaligned();
        state.driver_path = driver_path;
        Ok(())
    }))
}

unsafe fn get_params(set: HANDLE, data: *const u8, out: *mut u8, wide: bool) -> BOOL {
    finish(with_params(set, data, |state| {
        check_params(out, wide, true)?;
        let path = field_bytes(&state.driver_path, PATH_UNITS, wide)?;
        out.add(4).cast::<u32>().write_unaligned(state.flags);
        out.add(8).cast::<u32>().write_unaligned(state.flags_ex);
        out.add(16).cast::<usize>().write_unaligned(state.parent);
        out.add(24).cast::<usize>().write_unaligned(state.handler);
        out.add(32).cast::<usize>().write_unaligned(state.context);
        out.add(40)
            .cast::<usize>()
            .write_unaligned(state.file_queue);
        out.add(48)
            .cast::<usize>()
            .write_unaligned(state.class_reserved);
        out.add(56).cast::<u32>().write_unaligned(state.reserved);
        std::ptr::copy_nonoverlapping(path.as_ptr(), out.add(DRIVER_PATH), path.len());
        Ok(())
    }))
}

pub unsafe extern "win64" fn SetupDiGetDeviceInstallParamsA(
    set: HANDLE,
    data: *const u8,
    out: *mut u8,
) -> BOOL {
    get_params(set, data, out, false)
}

pub unsafe extern "win64" fn SetupDiGetDeviceInstallParamsW(
    set: HANDLE,
    data: *const u8,
    out: *mut u8,
) -> BOOL {
    get_params(set, data, out, true)
}

pub unsafe extern "win64" fn SetupDiSetDeviceInstallParamsA(
    set: HANDLE,
    data: *const u8,
    input: *const u8,
) -> BOOL {
    set_params(set, data, input, false)
}

pub unsafe extern "win64" fn SetupDiSetDeviceInstallParamsW(
    set: HANDLE,
    data: *const u8,
    input: *const u8,
) -> BOOL {
    set_params(set, data, input, true)
}

enum ClassParams {
    Fixed(Vec<u8>),
    Text {
        function: u32,
        fields: Vec<Vec<u16>>,
    },
}

fn field_lengths(function: u32) -> &'static [usize] {
    match function {
        0x01 => &[60, 256, 30, 256], // SP_SELECTDEVICE_PARAMS
        0x26 => &[260, 260],         // SP_TROUBLESHOOTER_PARAMS
        0x27 => &[512],              // SP_POWERMESSAGEWAKE_PARAMS
        _ => &[],
    }
}

fn text_size(function: u32, wide: bool) -> usize {
    let units = field_lengths(function).iter().sum::<usize>();
    // SP_SELECTDEVICE_PARAMS_A ends with two reserved bytes.
    (CLASS_HEADER + units * if wide { 2 } else { 1 }).next_multiple_of(4)
}

impl ClassParams {
    unsafe fn read(p: *const u8, size: usize, wide: bool) -> Result<Self, u32> {
        if size < CLASS_HEADER
            || !accessible(p as usize, CLASS_HEADER, false)
            || p.cast::<u32>().read_unaligned() != CLASS_HEADER as u32
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let function = p.add(4).cast::<u32>().read_unaligned();
        let expected = match function {
            0x05 | 0x16 => 16, // SP_REMOVEDEVICE_PARAMS, SP_UNREMOVEDEVICE_PARAMS
            0x0f => 24,        // SP_DETECTDEVICE_PARAMS
            0x12 => 20,        // SP_PROPCHANGE_PARAMS
            0x13 => 28,        // SP_ENABLECLASS_PARAMS
            0x23 | 0x24 => 192, // SP_ADDPROPERTYPAGE_DATA (SP_NEWDEVICEWIZARD_DATA)
            0x01 | 0x26 | 0x27 => {
                if size != text_size(function, wide) || !accessible(p as usize, size, false) {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                let mut fields = Vec::new();
                let mut offset = CLASS_HEADER;
                for &units in field_lengths(function) {
                    fields.push(read_field(p.add(offset), units, wide)?);
                    offset += units * if wide { 2 } else { 1 };
                }
                return Ok(Self::Text { function, fields });
            }
            _ => return Err(50), // ERROR_NOT_SUPPORTED
        };
        if size != expected || !accessible(p as usize, size, false) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Ok(Self::Fixed(std::slice::from_raw_parts(p, size).to_vec()))
    }

    fn bytes(&self, wide: bool) -> Result<Vec<u8>, u32> {
        match self {
            Self::Fixed(bytes) => Ok(bytes.clone()),
            Self::Text { function, fields } => {
                let mut bytes = Vec::with_capacity(text_size(*function, wide));
                bytes.extend_from_slice(&(CLASS_HEADER as u32).to_le_bytes());
                bytes.extend_from_slice(&function.to_le_bytes());
                for (value, &units) in fields.iter().zip(field_lengths(*function)) {
                    bytes.extend(field_bytes(value, units, wide)?);
                }
                bytes.resize(text_size(*function, wide), 0);
                Ok(bytes)
            }
        }
    }
}

unsafe fn set_class_params(
    set: HANDLE,
    data: *const u8,
    input: *const u8,
    size: u32,
    wide: bool,
) -> BOOL {
    finish(with_params(set, data, |state| {
        if input.is_null() {
            if size != 0 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            state.class = None;
            state.flags &= !DI_CLASSINSTALLPARAMS;
        } else {
            state.class = Some(ClassParams::read(input, size as usize, wide)?);
            state.flags |= DI_CLASSINSTALLPARAMS;
        }
        Ok(())
    }))
}

unsafe fn get_class_params(
    set: HANDLE,
    data: *const u8,
    out: *mut u8,
    size: u32,
    required: *mut u32,
    wide: bool,
) -> BOOL {
    finish(with_params(set, data, |state| {
        if out.is_null() && size != 0 {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        let class = state.class.as_ref().ok_or(ERROR_NO_CLASSINSTALL_PARAMS)?;
        let bytes = class.bytes(wide)?;
        if !required.is_null() {
            if !accessible(required as usize, 4, true) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            required.write_unaligned(bytes.len() as u32);
        }
        if (size as usize) < bytes.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        if !accessible(out as usize, bytes.len(), true)
            || out.cast::<u32>().read_unaligned() != CLASS_HEADER as u32
        {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
        Ok(())
    }))
}

pub unsafe extern "win64" fn SetupDiSetClassInstallParamsA(
    set: HANDLE,
    data: *const u8,
    input: *const u8,
    size: u32,
) -> BOOL {
    set_class_params(set, data, input, size, false)
}

pub unsafe extern "win64" fn SetupDiSetClassInstallParamsW(
    set: HANDLE,
    data: *const u8,
    input: *const u8,
    size: u32,
) -> BOOL {
    set_class_params(set, data, input, size, true)
}

pub unsafe extern "win64" fn SetupDiGetClassInstallParamsA(
    set: HANDLE,
    data: *const u8,
    out: *mut u8,
    size: u32,
    required: *mut u32,
) -> BOOL {
    get_class_params(set, data, out, size, required, false)
}

pub unsafe extern "win64" fn SetupDiGetClassInstallParamsW(
    set: HANDLE,
    data: *const u8,
    out: *mut u8,
    size: u32,
    required: *mut u32,
) -> BOOL {
    get_class_params(set, data, out, size, required, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn install_params_are_scoped_bounded_and_cross_encoded() {
        unsafe {
            let parent = 0x1_0000_0042usize as HWND;
            let set = SetupDiGetClassDevsA(GUID_DEVCLASS_DISPLAY.as_ptr(), null(), parent, 2);
            let mut data = [0u8; 32];
            data[0] = 32;
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, data.as_mut_ptr()), TRUE);
            let dev = data.as_ptr();
            let mut bytes = [0xccu8; 586];
            let p = bytes.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(u32::MAX);
            assert_eq!(SetupDiGetDeviceInstallParamsA(set, dev, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);
            assert!(bytes[5..].iter().all(|&b| b == 0xcc));
            p.cast::<u32>().write_unaligned(320);
            assert_eq!(SetupDiGetDeviceInstallParamsA(set, null(), p), TRUE);
            assert_eq!(p.add(16).cast::<usize>().read_unaligned(), parent as usize);
            assert_eq!(bytes[321], 0xcc);
            p.add(4).cast::<u32>().write_unaligned(0x0081_0000);
            p.add(32)
                .cast::<u64>()
                .write_unaligned(0x1234_5678_90ab_cdef);
            let name = b"drivers\\test.inf\0";
            std::ptr::copy_nonoverlapping(name.as_ptr(), p.add(DRIVER_PATH), name.len());
            assert_eq!(SetupDiSetDeviceInstallParamsA(set, dev, p), TRUE);
            std::ptr::write_bytes(p.add(DRIVER_PATH), 0x7f, PATH_UNITS);
            assert_eq!(SetupDiSetDeviceInstallParamsA(set, dev, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            p.cast::<u32>().write_unaligned(584);
            assert_eq!(SetupDiGetDeviceInstallParamsW(set, null(), p), TRUE);
            assert_eq!(p.add(4).cast::<u32>().read_unaligned(), 0);
            assert_eq!(p.add(DRIVER_PATH).cast::<u16>().read_unaligned(), 0);
            assert_eq!(SetupDiGetDeviceInstallParamsW(set, dev, p), TRUE);
            assert_eq!(p.add(4).cast::<u32>().read_unaligned(), 0x0081_0000);
            assert_eq!(
                p.add(32).cast::<u64>().read_unaligned(),
                0x1234_5678_90ab_cdef
            );
            assert_eq!(
                crate::strings::from_wide(p.add(DRIVER_PATH).cast()),
                r"drivers\test.inf"
            );
            assert_eq!((bytes[0], bytes[585]), (0xcc, 0xcc));
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            assert_eq!(SetupDiSetDeviceInstallParamsW(set, dev, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn class_params_size_query_copy_and_clear_retain_exact_scope() {
        unsafe {
            let set = SetupDiCreateDeviceInfoList(null(), null_mut());
            let mut bytes = [0u8; 322];
            let p = bytes.as_mut_ptr().add(1);
            let mut need = 0;
            assert_eq!(
                SetupDiGetClassInstallParamsW(set, null(), null_mut(), 0, &mut need),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NO_CLASSINSTALL_PARAMS);
            let change = [8u32, 0x12, 3, 1, 0];
            assert_eq!(
                SetupDiSetClassInstallParamsW(set, null(), change.as_ptr().cast(), 20),
                TRUE
            );
            assert_eq!(
                SetupDiSetClassInstallParamsA(set, null(), change.as_ptr().cast(), 19),
                FALSE
            );
            assert_eq!(
                SetupDiGetClassInstallParamsA(set, null(), null_mut(), 0, &mut need),
                FALSE
            );
            assert_eq!(
                (need, crate::teb::last_error()),
                (20, ERROR_INSUFFICIENT_BUFFER)
            );
            p.cast::<u32>().write_unaligned(8);
            assert_eq!(
                SetupDiGetClassInstallParamsA(set, null(), p, need, null_mut()),
                TRUE
            );
            assert_eq!(p.cast::<[u32; 5]>().read_unaligned(), change);
            p.cast::<u32>().write_unaligned(320);
            assert_eq!(SetupDiGetDeviceInstallParamsA(set, null(), p), TRUE);
            assert_eq!(
                p.add(4).cast::<u32>().read_unaligned(),
                DI_CLASSINSTALLPARAMS
            );
            assert_eq!(SetupDiSetClassInstallParamsA(set, null(), null(), 0), TRUE);
            assert_eq!(SetupDiGetDeviceInstallParamsA(set, null(), p), TRUE);
            assert_eq!(p.add(4).cast::<u32>().read_unaligned(), 0);
            assert_eq!(
                SetupDiGetClassInstallParamsW(set, null(), null_mut(), 0, &mut need),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NO_CLASSINSTALL_PARAMS);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn select_device_params_convert_each_fixed_array_independently() {
        unsafe {
            let set = SetupDiCreateDeviceInfoList(null(), null_mut());
            let mut ansi = [0u8; 612];
            ansi[0] = 8;
            ansi[4] = 1;
            ansi[8..13].copy_from_slice(b"Title");
            ansi[68..72].copy_from_slice(b"Help");
            ansi[324..328].copy_from_slice(b"List");
            ansi[354..357].copy_from_slice(b"Sub");
            assert_eq!(
                SetupDiSetClassInstallParamsA(set, null(), ansi.as_ptr(), 612),
                TRUE
            );
            let mut wide = [0xccu8; 1214];
            let p = wide.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(8);
            let mut required = 0;
            assert_eq!(
                SetupDiGetClassInstallParamsW(set, null(), p, 1212, &mut required),
                TRUE
            );
            assert_eq!(required, 1212);
            assert_eq!((wide[0], wide[1213]), (0xcc, 0xcc));
            for (offset, expected) in [(8, "Title"), (128, "Help"), (640, "List"), (700, "Sub")] {
                assert_eq!(crate::strings::from_wide(p.add(offset).cast()), expected);
            }
            assert_eq!(
                SetupDiSetClassInstallParamsW(set, null(), p, required),
                TRUE
            );
            let mut out = [0xccu8; 612];
            out.as_mut_ptr().cast::<u32>().write_unaligned(8);
            assert_eq!(
                SetupDiGetClassInstallParamsA(set, null(), out.as_mut_ptr(), 612, &mut required),
                TRUE
            );
            assert_eq!(required, 612);
            assert_eq!(out, ansi);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }
}
