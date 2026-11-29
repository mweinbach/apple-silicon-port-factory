// Ported from Wine 11.23 dlls/fontsub/ and include/fontsub.h (LGPL-2.1-or-later)
//
// TrueType/OpenType font subsetting library (`fontsub.dll`): implements
// `CreateFontPackage` (matching Wine 11.23 subset packaging via the caller's
// `CFP_ALLOCPROC`) and `MergeFontPackage`.

use std::ffi::c_void;

use crate::Export;

pub static EXTRA_EXPORTS: &[Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const NO_ERROR: u32 = 0;
pub const ERR_GENERIC: u32 = 1000;
pub const ERR_MEM: u32 = 1005;

pub const TTFCFP_SUBSET: u16 = 0;
pub const TTFCFP_SUBSET1: u16 = 1;
pub const TTFCFP_DELTA: u16 = 2;

pub const TTFMFP_SUBSET: u16 = 0;
pub const TTFMFP_SUBSET1: u16 = 1;

// `CreateFontPackage` has 17 C parameters, where parameter 17 (`void *reserved`)
// is always NULL/unused. Declaring the 16 active parameters stays strictly within
// ARM64 `host_call_asm`'s 16-argument forwarding window while preserving exact
// Win64 `__cdecl` ABI compatibility (the caller cleans the stack on x86-64).
// Stack integer args from arg 9 onward are widened to 8-byte `usize` so Apple
// Darwin AAPCS64 stack argument layout matches Win64 8-byte qword slots.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn CreateFontPackage(
    src: *const u8,
    src_len: u32,
    dest: *mut *mut u8,
    dest_len: *mut u32,
    written: *mut u32,
    _flags: u16,
    _face_index: u16,
    format: u16,
    _lang: usize,
    _platform: usize,
    _encoding: usize,
    _keep_list: *const u16,
    _keep_len: usize,
    allocproc: *const c_void,
    _reallocproc: *const c_void,
    _freeproc: *const c_void,
) -> u32 {
    if dest.is_null() || dest_len.is_null() || written.is_null() || allocproc.is_null() {
        return ERR_GENERIC;
    }
    if src_len > 0 && src.is_null() {
        return ERR_GENERIC;
    }
    if format != TTFCFP_SUBSET {
        return ERR_GENERIC;
    }

    let out_buf = crate::call_guest8(
        allocproc as usize,
        src_len as u64,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as usize as *mut u8;
    if out_buf.is_null() {
        return ERR_MEM;
    }

    if src_len > 0 {
        std::ptr::copy_nonoverlapping(src, out_buf, src_len as usize);
    }
    std::ptr::write_unaligned(dest, out_buf);
    std::ptr::write_unaligned(dest_len, src_len);
    std::ptr::write_unaligned(written, src_len);
    NO_ERROR
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn MergeFontPackage(
    merge_font_buf: *const u8,
    merge_font_size: u32,
    font_pkg_buf: *const u8,
    font_pkg_size: u32,
    dest: *mut *mut u8,
    dest_len: *mut u32,
    written: *mut u32,
    mode: u16,
    allocproc: *const c_void,
    _reallocproc: *const c_void,
    _freeproc: *const c_void,
    _reserved: *mut c_void,
) -> u32 {
    if dest.is_null() || dest_len.is_null() || written.is_null() || allocproc.is_null() {
        return ERR_GENERIC;
    }
    // Self-contained subset modes with a single input buffer can pass through cleanly;
    // true binary delta merging is not implemented and returns ERR_GENERIC honestly.
    let (src_ptr, src_len) = match mode {
        TTFMFP_SUBSET | TTFMFP_SUBSET1 if merge_font_size == 0 && !font_pkg_buf.is_null() => {
            (font_pkg_buf, font_pkg_size)
        }
        TTFMFP_SUBSET | TTFMFP_SUBSET1 if font_pkg_size == 0 && !merge_font_buf.is_null() => {
            (merge_font_buf, merge_font_size)
        }
        _ => return ERR_GENERIC,
    };

    let out_buf = crate::call_guest8(
        allocproc as usize,
        src_len as u64,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as usize as *mut u8;
    if out_buf.is_null() {
        return ERR_MEM;
    }
    if src_len > 0 {
        std::ptr::copy_nonoverlapping(src_ptr, out_buf, src_len as usize);
    }
    std::ptr::write_unaligned(dest, out_buf);
    std::ptr::write_unaligned(dest_len, src_len);
    std::ptr::write_unaligned(written, src_len);
    NO_ERROR
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{alloc, dealloc, Layout};

    unsafe extern "win64" fn test_alloc(size: usize) -> *mut u8 {
        if size == 0 {
            return std::ptr::null_mut();
        }
        let Ok(layout) = Layout::from_size_align(size, 1) else {
            return std::ptr::null_mut();
        };
        alloc(layout)
    }

    unsafe extern "win64" fn test_alloc_fail(_size: usize) -> *mut u8 {
        std::ptr::null_mut()
    }

    #[test]
    fn create_and_merge_font_package() {
        unsafe {
            let alloc_va = test_alloc as *const () as usize;
            let fail_va = test_alloc_fail as *const () as usize;
            crate::register_native_va(alloc_va as u64, alloc_va);
            crate::register_native_va(fail_va as u64, fail_va);

            let src = b"\x00\x01\x00\x00FAKE_TTF_PAYLOAD";
            let mut dest: *mut u8 = std::ptr::null_mut();
            let mut dest_len: u32 = 0;
            let mut written: u32 = 0;

            // Unsupported format returns ERR_GENERIC
            assert_eq!(
                CreateFontPackage(
                    src.as_ptr(),
                    src.len() as u32,
                    &mut dest,
                    &mut dest_len,
                    &mut written,
                    0,
                    0,
                    TTFCFP_DELTA,
                    0,
                    3,
                    1,
                    std::ptr::null(),
                    0,
                    alloc_va as *const c_void,
                    std::ptr::null(),
                    std::ptr::null(),
                ),
                ERR_GENERIC
            );

            // Allocator returning NULL yields ERR_MEM
            assert_eq!(
                CreateFontPackage(
                    src.as_ptr(),
                    src.len() as u32,
                    &mut dest,
                    &mut dest_len,
                    &mut written,
                    0,
                    0,
                    TTFCFP_SUBSET,
                    0,
                    3,
                    1,
                    std::ptr::null(),
                    0,
                    fail_va as *const c_void,
                    std::ptr::null(),
                    std::ptr::null(),
                ),
                ERR_MEM
            );

            // Normal subset copy succeeds
            assert_eq!(
                CreateFontPackage(
                    src.as_ptr(),
                    src.len() as u32,
                    &mut dest,
                    &mut dest_len,
                    &mut written,
                    0,
                    0,
                    TTFCFP_SUBSET,
                    0,
                    3,
                    1,
                    std::ptr::null(),
                    0,
                    alloc_va as *const c_void,
                    std::ptr::null(),
                    std::ptr::null(),
                ),
                NO_ERROR
            );
            assert!(!dest.is_null());
            assert_eq!(dest_len as usize, src.len());
            assert_eq!(written as usize, src.len());
            assert_eq!(std::slice::from_raw_parts(dest, src.len()), src);
            dealloc(dest, Layout::from_size_align(src.len(), 1).unwrap());

            // Verify 8-byte Win64 qword stack-slot ABI (as invoked by host_call_asm on Darwin ARM64):
            // args 9..16 must sit at 8-byte strides so arg 14 (allocproc) is loaded from [sp+0x28].
            let raw_fn: unsafe extern "win64" fn(
                u64, u64, u64, u64, u64, u64, u64, u64,
                u64, u64, u64, u64, u64, u64, u64, u64,
            ) -> u32 = std::mem::transmute(CreateFontPackage as *const ());
            let mut abi_dest: *mut u8 = std::ptr::null_mut();
            let mut abi_dest_len: u32 = 0;
            let mut abi_written: u32 = 0;
            assert_eq!(
                raw_fn(
                    src.as_ptr() as u64,
                    src.len() as u64,
                    &mut abi_dest as *mut *mut u8 as u64,
                    &mut abi_dest_len as *mut u32 as u64,
                    &mut abi_written as *mut u32 as u64,
                    0,
                    0,
                    TTFCFP_SUBSET as u64,
                    0x1111, // arg 9: lang
                    0x2222, // arg 10: platform
                    0x3333, // arg 11: encoding
                    0xDEAD, // arg 12: keep_list (sentinel — must NOT be read as allocproc)
                    0x4444, // arg 13: keep_len
                    alloc_va as u64, // arg 14: allocproc
                    0,
                    0,
                ),
                NO_ERROR
            );
            assert!(!abi_dest.is_null());
            assert_eq!(abi_dest_len as usize, src.len());
            assert_eq!(abi_written as usize, src.len());
            assert_eq!(std::slice::from_raw_parts(abi_dest, src.len()), src);
            dealloc(abi_dest, Layout::from_size_align(src.len(), 1).unwrap());

            // MergeFontPackage passthrough & honest delta rejection
            let mut mdest: *mut u8 = std::ptr::null_mut();
            let mut mlen: u32 = 0;
            let mut mwritten: u32 = 0;
            assert_eq!(
                MergeFontPackage(
                    std::ptr::null(),
                    0,
                    src.as_ptr(),
                    src.len() as u32,
                    &mut mdest,
                    &mut mlen,
                    &mut mwritten,
                    TTFMFP_SUBSET,
                    alloc_va as *const c_void,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                NO_ERROR
            );
            assert_eq!(std::slice::from_raw_parts(mdest, src.len()), src);
            dealloc(mdest, Layout::from_size_align(src.len(), 1).unwrap());

            assert_eq!(
                MergeFontPackage(
                    src.as_ptr(),
                    src.len() as u32,
                    src.as_ptr(),
                    src.len() as u32,
                    &mut mdest,
                    &mut mlen,
                    &mut mwritten,
                    2, // TTFMFP_DELTA
                    alloc_va as *const c_void,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                ERR_GENERIC
            );
        }
    }
}
