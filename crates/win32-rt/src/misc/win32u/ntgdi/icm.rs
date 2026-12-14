//! GDI ICM color transform syscalls (`NtGdiCreateColorTransform`,
//! `NtGdiDeleteColorTransform`, `NtGdiCheckBitmapBits`).
//!
//! Win64 signatures follow mingw-w64 `ntgdi.h` and System Informer
//! `phnt/include/ntgdi.h`. Backed by `crate::misc::mscms` with a separate
//! GDI handle namespace and DC ownership validation.

use crate::misc::gdi32::{self, guest_buffer};
use crate::misc::mscms::{
    self, LCS_sRGB, PROFILE, PROFILE_FILENAME, PROFILE_MEMBUFFER, PROFILE_READ,
};
use crate::types::{err, BOOL, FALSE, HANDLE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

const OBJ_DC: u32 = 3;
const OBJ_MEMDC: u32 = 10;
const OBJ_ENHMETADC: u32 = 12;
const OPEN_EXISTING: u32 = 3;
const LOGCOLORSPACE_PREFIX_BYTES: usize = 68;
const MAX_PROFILE_BYTES: usize = 64 * 1024 * 1024;
const MAX_CHECK_PIXELS: usize = 64 * 1024 * 1024;

struct GdiColorTransform {
    hdc: usize,
    mscms_handle: usize,
}

static NEXT_GDI_XFORM: AtomicUsize = AtomicUsize::new(0x00c1_0004);

fn transforms() -> MutexGuard<'static, HashMap<usize, GdiColorTransform>> {
    static ALL: OnceLock<Mutex<HashMap<usize, GdiColorTransform>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

unsafe fn is_valid_dc(hdc: usize) -> bool {
    matches!(
        gdi32::GetObjectType(hdc),
        OBJ_DC | OBJ_MEMDC | OBJ_ENHMETADC
    )
}

unsafe fn open_memory_profile(data: *const u8, size: u32) -> HANDLE {
    if data.is_null() || size == 0 || (size as usize) > MAX_PROFILE_BYTES {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if !guest_buffer(data, size as usize, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let mut copy = vec![0u8; size as usize];
    std::ptr::copy_nonoverlapping(data, copy.as_mut_ptr(), size as usize);
    let prof = PROFILE {
        dw_type: PROFILE_MEMBUFFER,
        p_profile_data: copy.as_mut_ptr().cast(),
        cb_data_size: size,
    };
    mscms::OpenColorProfileW(&prof, PROFILE_READ, 1, OPEN_EXISTING)
}

unsafe fn open_default_dc_profile(hdc: usize) -> HANDLE {
    let mut path = [0u16; 260];
    let mut chars = path.len() as u32;
    let ok = gdi32::GetICMProfileW(hdc, &mut chars, path.as_mut_ptr()) != FALSE;
    let byte_len = if ok {
        let len = path.iter().position(|&c| c == 0).unwrap_or(0);
        if len == 0 {
            return null_mut();
        }
        ((len + 1) * 2) as u32
    } else {
        let mut bytes = std::mem::size_of_val(&path) as u32;
        if mscms::GetStandardColorSpaceProfileW(null(), LCS_sRGB, path.as_mut_ptr(), &mut bytes)
            == FALSE
        {
            return null_mut();
        }
        let len = path.iter().position(|&c| c == 0).unwrap_or(0);
        if len == 0 {
            return null_mut();
        }
        ((len + 1) * 2) as u32
    };
    let prof = PROFILE {
        dw_type: PROFILE_FILENAME,
        p_profile_data: path.as_mut_ptr().cast(),
        cb_data_size: byte_len,
    };
    mscms::OpenColorProfileW(&prof, PROFILE_READ, 1, OPEN_EXISTING)
}

fn bmformat_bytes_per_pixel(fmt: u32) -> Option<usize> {
    // Matches Windows icm.h BMFORMAT values supported by mscms::CheckBitmapBits.
    match fmt {
        0x0001 | 0x0101 => Some(2),         // BM_x555RGB / BM_x555XYZ
        0x0002 | 0x0003 | 0x0102 | 0x0103 => Some(3), // BM_RGBTRIPLETS / BM_BGRTRIPLETS / XYZ / Yxy
        0x0004 | 0x0005 | 0x0006 | 0x0007 | 0x0008 | 0x0009 | 0x000A => Some(4), // 32-bit RGB/CMYK/10-bit
        0x0401 => Some(1),                  // BM_GRAY
        0x0402 => Some(2),                  // BM_16b_GRAY
        0x0104 | 0x0201 | 0x0202 => Some(6), // 16-bit 3-channel RGB/XYZ/Lab
        0x0203 | 0x0204 => Some(8),         // 16-bit 4-channel
        0x000B => Some(2),                  // BM_565RGB
        _ => None,
    }
}

pub unsafe extern "win64" fn NtGdiCreateColorTransform(
    hdc: usize,
    log_color_space: *const c_void,
    src_profile: *const u8,
    src_size: u32,
    dst_profile: *const u8,
    dst_size: u32,
    target_profile: *const u8,
    target_size: u32,
) -> HANDLE {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    }
    if (src_profile.is_null() && src_size != 0)
        || (dst_profile.is_null() && dst_size != 0)
        || (target_profile.is_null() && target_size != 0)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if log_color_space.is_null() && src_profile.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if !log_color_space.is_null()
        && !guest_buffer(log_color_space.cast::<u8>(), LOGCOLORSPACE_PREFIX_BYTES, false)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }

    let h_dst = if !dst_profile.is_null() {
        open_memory_profile(dst_profile, dst_size)
    } else {
        open_default_dc_profile(hdc)
    };
    if h_dst.is_null() {
        return null_mut();
    }

    let h_target = if !target_profile.is_null() {
        let h = open_memory_profile(target_profile, target_size);
        if h.is_null() {
            mscms::CloseColorProfile(h_dst);
            return null_mut();
        }
        h
    } else {
        null_mut()
    };

    let mscms_xform = if !src_profile.is_null() {
        let h_src = open_memory_profile(src_profile, src_size);
        if h_src.is_null() {
            if !h_target.is_null() {
                mscms::CloseColorProfile(h_target);
            }
            mscms::CloseColorProfile(h_dst);
            return null_mut();
        }
        let mut profiles = [h_src, h_dst, h_target];
        let count = if h_target.is_null() { 2u32 } else { 3u32 };
        let intent = 0u32; // INTENT_PERCEPTUAL
        let h = mscms::CreateMultiProfileTransform(profiles.as_mut_ptr(), count, &intent, 1, 0, 0);
        mscms::CloseColorProfile(h_src);
        h
    } else {
        mscms::CreateColorTransformW(log_color_space, h_dst, h_target, 0)
    };

    if !h_target.is_null() {
        mscms::CloseColorProfile(h_target);
    }
    mscms::CloseColorProfile(h_dst);

    if mscms_xform.is_null() {
        return null_mut();
    }

    let mut map = transforms();
    if map.try_reserve(1).is_err() {
        mscms::DeleteColorTransform(mscms_xform);
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    let handle = NEXT_GDI_XFORM.fetch_add(4, Ordering::Relaxed);
    map.insert(
        handle,
        GdiColorTransform {
            hdc,
            mscms_handle: mscms_xform as usize,
        },
    );
    handle as HANDLE
}

pub unsafe extern "win64" fn NtGdiDeleteColorTransform(
    hdc: usize,
    h_color_transform: HANDLE,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if h_color_transform.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let entry = {
        let mut map = transforms();
        match map.get(&(h_color_transform as usize)) {
            Some(tr) if tr.hdc == hdc => map.remove(&(h_color_transform as usize)),
            _ => None,
        }
    };
    let Some(entry) = entry else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    mscms::DeleteColorTransform(entry.mscms_handle as HANDLE)
}

pub unsafe extern "win64" fn NtGdiCheckBitmapBits(
    hdc: usize,
    h_color_transform: HANDLE,
    pv_bits: *const u8,
    bm_format: u32,
    width: u32,
    height: u32,
    stride: u32,
    results: *mut u8,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let mscms_handle = {
        let map = transforms();
        match map.get(&(h_color_transform as usize)) {
            Some(tr) if tr.hdc == hdc => tr.mscms_handle as HANDLE,
            _ => {
                crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
                return FALSE;
            }
        }
    };
    let Some(bpp) = bmformat_bytes_per_pixel(bm_format) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(pixels) = (width as usize)
        .checked_mul(height as usize)
        .filter(|&p| p <= MAX_CHECK_PIXELS)
    else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(min_row) = (width as usize).checked_mul(bpp) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let row_bytes = if stride == 0 {
        (min_row + 3) & !3
    } else {
        if (stride as usize) < min_row {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        stride as usize
    };
    let src_bytes = if height == 0 {
        0
    } else {
        let Some(prev) = row_bytes.checked_mul(height as usize - 1) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let Some(total) = prev.checked_add(min_row) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        total
    };
    if pv_bits.is_null()
        || results.is_null()
        || !guest_buffer(pv_bits, src_bytes, false)
        || !guest_buffer(results, pixels, true)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    mscms::CheckBitmapBits(
        mscms_handle,
        pv_bits,
        bm_format,
        width,
        height,
        stride,
        results,
        0,
        0,
    )
}
