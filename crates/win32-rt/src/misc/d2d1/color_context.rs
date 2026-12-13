//! ID2D1ColorContext and creation methods from Wine 12.0-rc2 include/d2d1_1.idl.
//! Uses the runtime's ICC profiles and IWICColorContext, with no external color service.

use super::abi::*;
use super::render_target::PRT;
use crate::com::{
    com_add_ref, com_call_slot, com_release, qi_helper_bytes, register_vtable_once, write_null_out,
    ComObj, ComPtr,
};
use crate::misc::mscms;
use crate::strings::read_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::sync::OnceLock;

struct ColorContext {
    factory: ComPtr,
    space: u32,
    profile: Vec<u8>,
}
type PColor = *mut ComObj<ColorContext>;

unsafe extern "win64" fn query(this: PColor, iid: *const u8, out: *mut *mut c_void) -> HRESULT {
    qi_helper_bytes(this, iid, out, &[G_ID2D1_RESOURCE, G_ID2D1_COLOR_CONTEXT])
}

unsafe extern "win64" fn factory(this: PColor, out: *mut *mut c_void) {
    if !this.is_null() && !out.is_null() {
        out.write_unaligned(ComObj::inner(this).factory.clone().into_raw());
    }
}

unsafe extern "win64" fn color_space(this: PColor) -> u32 {
    ComObj::inner(this).space
}

unsafe extern "win64" fn profile_size(this: PColor) -> u32 {
    ComObj::inner(this).profile.len() as u32
}

unsafe extern "win64" fn get_profile(this: PColor, buffer: *mut u8, size: u32) -> HRESULT {
    if this.is_null() || (buffer.is_null() && size != 0) {
        return E_POINTER;
    }
    let bytes = &ComObj::inner(this).profile;
    let written = (size as usize).min(bytes.len());
    if !crate::misc::gdi32::guest_buffer(buffer, written, true) {
        return E_POINTER;
    }
    if (size as usize) < bytes.len() {
        // ID2D1ColorContext::GetProfile specifies an all-zero short buffer.
        if size != 0 {
            std::ptr::write_bytes(buffer, 0, size as usize);
        }
        return D2DERR_INSUFFICIENT_BUFFER;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
    }
    S_OK
}

fn vtable() -> *const usize {
    static V: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            query as *const () as usize,
            com_add_ref::<ColorContext> as *const () as usize,
            com_release::<ColorContext> as *const () as usize,
            factory as *const () as usize,
            color_space as *const () as usize,
            profile_size as *const () as usize,
            get_profile as *const () as usize,
        ]
    })
}

unsafe fn from_bytes(this: PRT, profile: Vec<u8>, out: *mut *mut c_void) -> HRESULT {
    if !mscms::is_valid_icc_profile(&profile) || profile.len() > u32::MAX as usize {
        return E_INVALIDARG;
    }
    let space = if profile == *mscms::builtin_scrgb_icc_bytes() {
        D2D1_COLOR_SPACE_SCRGB
    } else if &profile[52..56] == b"sRGB" {
        D2D1_COLOR_SPACE_SRGB
    } else {
        D2D1_COLOR_SPACE_CUSTOM
    };
    let context = ColorContext {
        factory: ComObj::inner(this).factory.clone(),
        space,
        profile,
    };
    out.write_unaligned(ComObj::new(vtable(), context).cast());
    S_OK
}

// A color profile cannot exceed the runtime's image allocation limit.
const MAX_PROFILE: usize = 256 * 1024 * 1024;

pub(super) unsafe extern "win64" fn create(
    this: PRT,
    space: u32,
    profile: *const u8,
    size: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let bytes = match space {
        D2D1_COLOR_SPACE_SRGB => mscms::builtin_srgb_icc_bytes().clone(),
        D2D1_COLOR_SPACE_SCRGB => mscms::builtin_scrgb_icc_bytes().clone(),
        D2D1_COLOR_SPACE_CUSTOM => {
            if profile.is_null() || size < 132 {
                return E_INVALIDARG;
            }
            let n = size as usize;
            let mut bytes = Vec::new();
            if n > MAX_PROFILE {
                return E_OUTOFMEMORY;
            }
            if !crate::misc::gdi32::guest_buffer(profile, n, false) {
                return E_POINTER;
            }
            if bytes.try_reserve_exact(n).is_err() {
                return E_OUTOFMEMORY;
            }
            std::ptr::copy_nonoverlapping(profile, bytes.as_mut_ptr(), n);
            bytes.set_len(n);
            bytes
        }
        _ => return E_INVALIDARG,
    };
    from_bytes(this, bytes, out)
}

pub(super) unsafe extern "win64" fn from_filename(
    this: PRT,
    name: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() || name.is_null() {
        return E_POINTER;
    }
    let name = read_wide_z(name, 32768);
    let Some((bytes, _)) = mscms::load_profile_bytes_from_path(&name) else {
        return 0x8007_0002u32 as HRESULT; // HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)
    };
    from_bytes(this, bytes, out)
}

pub(super) unsafe extern "win64" fn from_wic(
    this: PRT,
    wic: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() || wic.is_null() {
        return E_POINTER;
    }
    // WIC contexts can be either embedded ICC profiles or an EXIF color-space tag.
    let mut kind = 0u32;
    let hr = com_call_slot(wic, 6, (&mut kind as *mut u32) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if kind == 2 {
        let mut exif = 0u32;
        let hr = com_call_slot(wic, 8, (&mut exif as *mut u32) as u64, 0, 0);
        if hr < 0 {
            return hr;
        }
        if exif != 1 {
            return E_INVALIDARG;
        }
        return create(this, D2D1_COLOR_SPACE_SRGB, std::ptr::null(), 0, out);
    }
    if kind != 1 {
        return E_INVALIDARG;
    }
    let mut size = 0u32;
    let hr = com_call_slot(wic, 7, 0, 0, (&mut size as *mut u32) as u64);
    if hr < 0 {
        return hr;
    }
    if size < 132 {
        return E_INVALIDARG;
    }
    let mut bytes = Vec::new();
    if size as usize > MAX_PROFILE || bytes.try_reserve_exact(size as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    bytes.resize(size as usize, 0u8);
    let mut actual = 0u32;
    let hr = com_call_slot(
        wic,
        7,
        size as u64,
        bytes.as_mut_ptr() as u64,
        (&mut actual as *mut u32) as u64,
    );
    if hr < 0 {
        return hr;
    }
    if actual > size {
        return D2DERR_INSUFFICIENT_BUFFER;
    }
    bytes.truncate(actual as usize);
    from_bytes(this, bytes, out)
}
