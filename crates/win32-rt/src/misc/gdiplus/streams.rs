//! Stream and ICM variants of the GDI+ codecs. Adapted from Wine 12.0-rc2
//! dlls/gdiplus/{image,graphics,gdiplus}.c. Copyright (C) 2007 Google
//! (Evan Stade), 2012, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;

fn from_hr(hr: i32) -> GpStatus {
    match hr as u32 {
        0 => STATUS_OK,
        0x8007_000e => STATUS_OUT_OF_MEMORY,
        0x8007_0057 => STATUS_INVALID_PARAMETER,
        _ => STATUS_GENERIC_ERROR,
    }
}

// Bound the guest name and validate each touched page, including an odd
// UTF-16 address whose last code unit crosses the page boundary.
pub(super) unsafe fn filename(ptr: LPCWSTR) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let mut result = Vec::new();
    while result.len() < 32768 {
        let start = ptr.wrapping_add(result.len());
        let count = ((4096 - (start as usize & 4095)) / 2)
            .max(1)
            .min(32768 - result.len());
        if !guest_buffer(start, count, false) {
            return None;
        }
        for i in 0..count {
            let u = start.add(i).read_unaligned();
            result.push(u);
            if u == 0 {
                return (result.len() > 1).then_some(result);
            }
        }
    }
    None
}

pub unsafe extern "win64" fn GdipCreateStreamOnFile(
    name: LPCWSTR,
    access: u32,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(name) = filename(name) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mode = if access & 0x4000_0000 != 0 {
        0x1021 // STGM_CREATE | STGM_SHARE_DENY_WRITE | STGM_WRITE
    } else if access & 0x8000_0000 != 0 {
        0x20 // STGM_SHARE_DENY_WRITE | STGM_READ
    } else {
        return STATUS_INVALID_PARAMETER;
    };
    let win = String::from_utf16_lossy(&name[..name.len() - 1]);
    let Some(host) = crate::path::to_host(&win) else {
        return STATUS_GENERIC_ERROR;
    };
    if crate::path::is_host_private_keystore_path(&host)
        || (mode & 1 != 0 && crate::path::is_protected_host_write(&host))
    {
        return STATUS_ACCESS_DENIED;
    }
    from_hr(crate::misc::shcore::SHCreateStreamOnFileW(
        name.as_ptr(),
        mode,
        out,
    ))
}

// A PE callback is interpreted through the installed dispatcher and does
// not need host execute permission. Native-only callers must supply code,
// never a pointer into a data or stack mapping.
pub(super) fn callable(target: usize) -> bool {
    use crate::kernel32::memory;
    if !guest_buffer(target as *const u8, 1, false) || crate::is_unregistered_host_text(target) {
        return false;
    }
    let executable = memory::PAGE_EXECUTE
        | memory::PAGE_EXECUTE_READ
        | memory::PAGE_EXECUTE_READWRITE
        | memory::PAGE_EXECUTE_WRITECOPY;
    crate::has_guest_dispatcher()
        || memory::query(target).is_some_and(|m| m.protect & executable != 0)
}

// Never keep the vtable pointer across a guest callback. An IStream
// implementation may dispatch to another interface or reenter GDI+.
pub(super) unsafe fn method(stream: Handle, slot: usize) -> Result<usize, GpStatus> {
    let obj = stream.cast::<*const usize>();
    if !guest_buffer(obj, 1, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let vtbl = obj.read_unaligned();
    let count = slot.checked_add(1).ok_or(STATUS_INVALID_PARAMETER)?;
    if !guest_buffer(vtbl, count, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let target = vtbl.add(slot).read_unaligned();
    if !callable(target) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(target)
}

pub(super) unsafe fn invoke(
    stream: Handle,
    slot: usize,
    a: u64,
    b: u64,
    c: u64,
) -> Result<i32, GpStatus> {
    let target = method(stream, slot)?;
    Ok(crate::call_guest8(target, stream as u64, a, b, c, 0, 0, 0, 0) as i32)
}

pub(super) unsafe fn read_stream(stream: Handle) -> Result<Vec<u8>, GpStatus> {
    let mut pos = 0u64;
    let hr = invoke(stream, 5, 0, 0, &mut pos as *mut u64 as u64)?;
    if hr != 0 {
        return Err(from_hr(hr));
    }
    if pos != 0 {
        return Err(STATUS_GENERIC_ERROR);
    }
    let mut bytes = Vec::new();
    let mut block = vec![0u8; 64 * 1024];
    loop {
        let mut read = 0u32;
        let hr = invoke(
            stream,
            3,
            block.as_mut_ptr() as u64,
            block.len() as u64,
            &mut read as *mut u32 as u64,
        )?;
        if hr < 0 {
            return Err(from_hr(hr));
        }
        let n = read as usize;
        if n > block.len() {
            return Err(STATUS_GENERIC_ERROR);
        }
        if n > MAX_OWNED_BYTES - bytes.len() {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        bytes.try_reserve(n).map_err(|_| STATUS_OUT_OF_MEMORY)?;
        bytes.extend_from_slice(&block[..n]);
        if n == 0 || hr == 1 {
            return Ok(bytes);
        }
    }
}

pub(super) unsafe fn write_stream(stream: Handle, mut bytes: &[u8]) -> Result<(), GpStatus> {
    while !bytes.is_empty() {
        let mut written = 0u32;
        let request = bytes.len().min(1024 * 1024);
        let hr = invoke(
            stream,
            4,
            bytes.as_ptr() as u64,
            request as u64,
            &mut written as *mut u32 as u64,
        )?;
        if hr < 0 {
            return Err(from_hr(hr));
        }
        if written == 0 || written as usize > request {
            return Err(STATUS_GENERIC_ERROR);
        }
        bytes = &bytes[written as usize..];
    }
    Ok(())
}

pub unsafe extern "win64" fn GdipLoadImageFromStream(stream: Handle, out: *mut Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if stream.is_null() || !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    match read_stream(stream) {
        Ok(bytes) if is_initialized() => frames::load(bytes, out),
        Ok(_) => STATUS_GDIPLUS_NOT_INITIALIZED,
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn GdipCreateBitmapFromStream(
    stream: Handle,
    out: *mut Handle,
) -> GpStatus {
    require_bitmap(GdipLoadImageFromStream(stream, out), out)
}

// These share the ImageIO color conversion to the destination RGB context,
// just as Wine routes both ICM spellings to the same image decoder.
pub unsafe extern "win64" fn GdipLoadImageFromStreamICM(
    stream: Handle,
    out: *mut Handle,
) -> GpStatus {
    GdipLoadImageFromStream(stream, out)
}

pub unsafe extern "win64" fn GdipCreateBitmapFromStreamICM(
    stream: Handle,
    out: *mut Handle,
) -> GpStatus {
    GdipCreateBitmapFromStream(stream, out)
}

pub unsafe extern "win64" fn GdipLoadImageFromFileICM(name: LPCWSTR, out: *mut Handle) -> GpStatus {
    GdipLoadImageFromFile(name, out)
}

pub unsafe extern "win64" fn GdipCreateBitmapFromFileICM(
    name: LPCWSTR,
    out: *mut Handle,
) -> GpStatus {
    GdipCreateBitmapFromFile(name, out)
}

pub unsafe extern "win64" fn GdipSaveImageToStream(
    image: Handle,
    stream: Handle,
    encoder: *const [u8; 16],
    params: *const c_void,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if image.is_null() || stream.is_null() || !guest_buffer(encoder, 1, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let id = encoder.read_unaligned();
    let Some(codec) = BUILTIN_CODECS.iter().find(|c| c.clsid == id) else {
        return STATUS_UNKNOWN_IMAGE_FORMAT;
    };
    save::begin(image, save::Destination::Stream(stream), codec, params)
        .map_or_else(|s| s, |_| STATUS_OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_slot_validation_rejects_data_and_overflow_before_dispatch() {
        unsafe {
            let mut data = [0usize; 4];
            let table = [data.as_mut_ptr() as usize; 6];
            let mut ptr = table.as_ptr();
            let object = (&mut ptr as *mut *const usize).cast();
            assert_eq!(method(object, usize::MAX), Err(STATUS_INVALID_PARAMETER));
            if !crate::has_guest_dispatcher() {
                assert_eq!(method(object, 5), Err(STATUS_INVALID_PARAMETER));
                assert!(!callable(data.as_ptr() as usize));
            }
        }
    }

    #[test]
    fn stream_parameter_failures_preserve_output_bounds() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut bad_vtbl = [0usize; 6];
            let mut object = bad_vtbl.as_mut_ptr();
            let stream = (&mut object as *mut *mut usize).cast();
            let mut slot = [0xa5u8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<Handle>();
            assert_eq!(
                GdipLoadImageFromStream(stream, out),
                STATUS_INVALID_PARAMETER
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
            let name = crate::strings::to_wide_z("unused.png");
            assert_eq!(
                GdipCreateStreamOnFile(name.as_ptr(), 0, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipCreateBitmapFromFileICM(std::ptr::null(), out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipCreateBitmapFromStreamICM(std::ptr::null_mut(), out),
                STATUS_INVALID_PARAMETER
            );
            for ordinal in [67, 74, 75, 123, 420, 421, 422, 478] {
                let name = ORDINALS.iter().find(|(k, _)| *k == ordinal).unwrap().1;
                let ptr = crate::lookup_ordinal("gdiplus.dll", ordinal).unwrap();
                assert_eq!(crate::lookup("gdiplus.dll", name), Some(ptr));
            }
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn png_istream_roundtrip_owns_pixels_and_rewinds_the_stream() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut stream, mut src, mut dst) = (null, null, null);
            assert_eq!(
                crate::misc::ole32::CreateStreamOnHGlobal(null, 1, &mut stream),
                0
            );
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    2,
                    1,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    std::ptr::null_mut(),
                    &mut src
                ),
                STATUS_OK
            );
            assert_eq!(GdipBitmapSetPixel(src, 0, 0, 0xff00ff00), STATUS_OK);
            assert_eq!(
                GdipSaveImageToStream(src, stream, &[0; 16], null),
                STATUS_UNKNOWN_IMAGE_FORMAT
            );
            assert_eq!(
                GdipSaveImageToStream(src, stream, &CLSID_PNG_CODEC, null),
                STATUS_OK
            );
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            let bytes = read_stream(stream).unwrap();
            assert_eq!(bytes.get(..8), Some(&b"\x89PNG\r\n\x1a\n"[..]));
            assert_eq!(GdipCreateBitmapFromStreamICM(stream, &mut dst), STATUS_OK);
            assert_eq!(crate::com::com_call_release(stream), 0);
            let mut pixel = 0;
            assert_eq!(GdipBitmapGetPixel(dst, 0, 0, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0xff00ff00);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
