//! Win64 SP_DRVINFO_DATA, SP_DRVINFO_DETAIL_DATA and SP_DRVINSTALL_PARAMS.
//! ABI and detail packing adapted from Wine 12.0-rc2 include/setupapi.h,
//! dlls/setupapi/devinst.c and tests/devinst.c, Copyright (C) 2000 Andreas
//! Mohr for CodeWeavers and 2006 Christian Gmeiner. LGPL-2.1-or-later.

use super::super::cfgmgr::accessible;
use super::super::install::{field_bytes, read_field};
use super::*;

const LINE: usize = 256;
const PATH: usize = 260;
const PARAMS_SIZE: u32 = 32;

fn width(wide: bool) -> usize {
    if wide {
        2
    } else {
        1
    }
}

unsafe fn check_info(info: *const u8, wide: bool, write: bool) -> Result<bool, u32> {
    if info.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !accessible(info as usize, 4, false) {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    let v1 = 16 + 3 * LINE * width(wide);
    let size = info.cast::<u32>().read_unaligned() as usize;
    if (size == v1 || size == v1 + 16) && accessible(info as usize, size, write) {
        Ok(size > v1)
    } else {
        Err(ERROR_INVALID_USER_BUFFER)
    }
}

fn field(text: &str, units: usize, wide: bool) -> Result<Vec<u8>, u32> {
    field_bytes(&text.encode_utf16().collect::<Vec<_>>(), units, wide)
}

unsafe fn write_info(out: *mut u8, wide: bool, driver: &Driver) -> Result<(), u32> {
    let v2 = check_info(out, wide, true)?;
    let model = &driver.model;
    let fields = [
        field(&model.description, LINE, wide)?,
        field(&model.manufacturer, LINE, wide)?,
        field(&model.source.provider, LINE, wide)?,
    ];
    out.add(4).cast::<u32>().write_unaligned(driver.kind);
    out.add(8).cast::<usize>().write_unaligned(driver.cookie);
    let mut ptr = out.add(16);
    for data in fields {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        ptr = ptr.add(data.len());
    }
    if v2 {
        ptr.cast::<u64>().write_unaligned(model.date);
        ptr.add(8).cast::<u64>().write_unaligned(model.version);
    }
    Ok(())
}

unsafe fn driver<'a>(
    state: &'a mut InstallParams,
    data: *const u8,
    info: *const u8,
    wide: bool,
) -> Result<&'a mut Driver, u32> {
    check_info(info, wide, false)?;
    let kind = info.add(4).cast::<u32>().read_unaligned();
    validate_kind(kind, data)?;
    let cookie = info.add(8).cast::<usize>().read_unaligned();
    state.drivers.lookup(kind, cookie)
}

unsafe fn enumerate(
    set: HANDLE,
    data: *const u8,
    kind: u32,
    index: u32,
    info: *mut u8,
    wide: bool,
) -> BOOL {
    finish(with_params(set, data, |state| {
        validate_kind(kind, data)?;
        let driver = state
            .drivers
            .list(kind)?
            .get(index as usize)
            .ok_or(ERROR_NO_MORE_ITEMS)?;
        write_info(info, wide, driver)
    }))
}

unsafe fn selected(set: HANDLE, data: *const u8, info: *mut u8, wide: bool) -> BOOL {
    finish(with_params(set, data, |state| {
        let (kind, cookie) = state.drivers.selected.ok_or(ERROR_NO_DRIVER_SELECTED)?;
        write_info(info, wide, state.drivers.lookup(kind, cookie)?)
    }))
}

unsafe fn select(set: HANDLE, data: *const u8, info: *mut u8, wide: bool) -> BOOL {
    finish(with_params(set, data, |state| {
        if info.is_null() {
            state.drivers.selected = None;
            return Ok(());
        }
        check_info(info, wide, false)?;
        let kind = info.add(4).cast::<u32>().read_unaligned();
        validate_kind(kind, data)?;
        let reserved = info.add(8).cast::<usize>();
        let mut cookie = reserved.read_unaligned();
        if cookie == 0 {
            // An explicit search uses exactly DriverType, Description and
            // ProviderName. On success return the actual node in Reserved.
            let text =
                |at| read_field(info.add(at), LINE, wide).map(|v| String::from_utf16_lossy(&v));
            let description = text(16)?.to_lowercase();
            let provider = text(16 + 2 * LINE * width(wide))?.to_lowercase();
            let matched = state
                .drivers
                .list(kind)?
                .iter()
                .find(|driver| {
                    driver.model.description.to_lowercase() == description
                        && driver.model.source.provider.to_lowercase() == provider
                })
                .ok_or(ERROR_INVALID_PARAMETER)?;
            cookie = matched.cookie;
            if !accessible(reserved as usize, std::mem::size_of::<usize>(), true) {
                return Err(ERROR_INVALID_USER_BUFFER);
            }
            reserved.write_unaligned(cookie);
        } else {
            state.drivers.lookup(kind, cookie)?;
        }
        state.drivers.selected = Some((kind, cookie));
        Ok(())
    }))
}

// A valid short detail buffer receives all static fields and as many whole
// IDs as fit. Offsets and lengths count characters, RequiredSize counts bytes.
unsafe fn detail(
    set: HANDLE,
    data: *const u8,
    info: *const u8,
    out: *mut u8,
    cap: u32,
    required: *mut u32,
    wide: bool,
) -> BOOL {
    finish(with_params(set, data, |state| {
        let driver = driver(state, data, info, wide)?;
        let model = &driver.model;
        let unit = width(wide);
        let header = 32 + unit * (2 * LINE + PATH);
        let cb_size = (header + unit + 7) & !7;
        if out.is_null() {
            if cap != 0 {
                return Err(ERROR_INVALID_USER_BUFFER);
            }
        } else if (cap as usize) < cb_size
            || !accessible(out as usize, cb_size, true)
            || out.cast::<u32>().read_unaligned() as usize != cb_size
        {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        let fields = [
            field(&model.section, LINE, wide)?,
            field(&model.source.path, PATH, wide)?,
            field(&model.description, LINE, wide)?,
        ];
        let mut ids = Vec::new();
        let mut needed = header + unit;
        let mut offset = 0;
        for (index, id) in model.ids.iter().enumerate() {
            let len = if wide {
                id.encode_utf16().count()
            } else {
                id.len()
            };
            needed = needed
                .checked_add((len + 1) * unit)
                .ok_or(ERROR_INSUFFICIENT_BUFFER)?;
            if needed <= cap as usize {
                if index == 1 {
                    offset = ids.len() / unit;
                }
                if wide {
                    ids.extend(id.encode_utf16().flat_map(u16::to_le_bytes));
                } else {
                    ids.extend_from_slice(id.as_bytes());
                }
                ids.resize(ids.len() + unit, 0);
            }
        }
        ids.resize(ids.len() + unit, 0);
        let length = if offset > 0 {
            ids.len() / unit - offset
        } else {
            0
        };
        let needed = u32::try_from(needed.max(cb_size)).map_err(|_| ERROR_INSUFFICIENT_BUFFER)?;
        if !out.is_null() && !accessible(out as usize, header + ids.len(), true) {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        if !required.is_null() {
            if !accessible(required as usize, 4, true) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            required.write_unaligned(needed);
        }
        if out.is_null() {
            return Ok(());
        }
        out.add(4)
            .cast::<u64>()
            .write_unaligned(model.source.modified);
        out.add(12).cast::<u32>().write_unaligned(offset as u32);
        out.add(16).cast::<u32>().write_unaligned(length as u32);
        out.add(24).cast::<usize>().write_unaligned(0);
        let mut ptr = out.add(32);
        for data in fields {
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            ptr = ptr.add(data.len());
        }
        std::ptr::copy_nonoverlapping(ids.as_ptr(), ptr, ids.len());
        if cap < needed {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        Ok(())
    }))
}

unsafe fn get_params(
    set: HANDLE,
    data: *const u8,
    info: *const u8,
    out: *mut u8,
    wide: bool,
) -> BOOL {
    finish(with_params(set, data, |state| {
        let driver = driver(state, data, info, wide)?;
        if !accessible(out as usize, PARAMS_SIZE as usize, true)
            || out.cast::<u32>().read_unaligned() != PARAMS_SIZE
        {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        out.add(4).cast::<u32>().write_unaligned(driver.rank);
        out.add(8).cast::<u32>().write_unaligned(driver.flags);
        out.add(16).cast::<usize>().write_unaligned(driver.private);
        out.add(24).cast::<u32>().write_unaligned(0);
        Ok(())
    }))
}

unsafe fn set_params(
    set: HANDLE,
    data: *const u8,
    info: *const u8,
    input: *const u8,
    wide: bool,
) -> BOOL {
    finish(with_params(set, data, |state| {
        let driver = driver(state, data, info, wide)?;
        if !accessible(input as usize, PARAMS_SIZE as usize, false)
            || input.cast::<u32>().read_unaligned() != PARAMS_SIZE
        {
            return Err(ERROR_INVALID_USER_BUFFER);
        }
        let flags = input.add(8).cast::<u32>().read_unaligned();
        let writable = DNF_BAD_DRIVER | DNF_EXCLUDEFROMLIST;
        // Preserve the match rank, class/compatible status and all other
        // read-only bits. Installation, signing and package state cannot be
        // asserted by the caller through this per-candidate record.
        if flags & !writable != driver.flags & !writable
            || input.add(4).cast::<u32>().read_unaligned() != driver.rank
            || input.add(24).cast::<u32>().read_unaligned() != 0
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        driver.flags = flags;
        driver.private = input.add(16).cast::<usize>().read_unaligned();
        Ok(())
    }))
}

macro_rules! driver_api {
    ($wide:literal, $enumerate:ident, $detail:ident, $selected:ident, $select:ident, $get:ident, $set:ident) => {
        pub unsafe extern "win64" fn $enumerate(
            set: HANDLE,
            data: *mut u8,
            kind: u32,
            index: u32,
            info: *mut u8,
        ) -> BOOL {
            enumerate(set, data, kind, index, info, $wide)
        }
        pub unsafe extern "win64" fn $detail(
            set: HANDLE,
            data: *mut u8,
            info: *mut u8,
            out: *mut u8,
            cap: u32,
            required: *mut u32,
        ) -> BOOL {
            detail(set, data, info, out, cap, required, $wide)
        }
        pub unsafe extern "win64" fn $selected(set: HANDLE, data: *mut u8, info: *mut u8) -> BOOL {
            selected(set, data, info, $wide)
        }
        pub unsafe extern "win64" fn $select(set: HANDLE, data: *mut u8, info: *mut u8) -> BOOL {
            select(set, data, info, $wide)
        }
        pub unsafe extern "win64" fn $get(
            set: HANDLE,
            data: *mut u8,
            info: *mut u8,
            out: *mut u8,
        ) -> BOOL {
            get_params(set, data, info, out, $wide)
        }
        pub unsafe extern "win64" fn $set(
            set: HANDLE,
            data: *mut u8,
            info: *mut u8,
            input: *const u8,
        ) -> BOOL {
            set_params(set, data, info, input, $wide)
        }
    };
}

driver_api!(
    false,
    SetupDiEnumDriverInfoA,
    SetupDiGetDriverInfoDetailA,
    SetupDiGetSelectedDriverA,
    SetupDiSetSelectedDriverA,
    SetupDiGetDriverInstallParamsA,
    SetupDiSetDriverInstallParamsA
);
driver_api!(
    true,
    SetupDiEnumDriverInfoW,
    SetupDiGetDriverInfoDetailW,
    SetupDiGetSelectedDriverW,
    SetupDiSetSelectedDriverW,
    SetupDiGetDriverInstallParamsW,
    SetupDiSetDriverInstallParamsW
);
