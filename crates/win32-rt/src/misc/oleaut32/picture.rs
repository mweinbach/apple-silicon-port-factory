//! OLE picture entry points. Loading and error mapping adapted from Wine
//! 12.0-rc2 dlls/oleaut32/olepicture.c and tests/olepicture.c, with local
//! file streams and IPicture::SaveAsFile for the native implementation.
//! Copyright 2000 Huw D M Davies for CodeWeavers, 2001 Marcus Meissner,
//! 2008 Kirill K. Smirnov. LGPL-2.1-or-later.

use super::VT_BSTR;
use crate::com::{com_call_qi, com_call_slot, com_call_slot_raw, ComPtr, Guid, IID_IDispatch};
use crate::misc::{coml2::STATSTG, ole32, olepro32, shcore::SHCreateStreamOnFileW, shell32};
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT,
    TRUE,
};
use std::ffi::c_void;
use std::ptr::null_mut;

const CTL_E_FILENOTFOUND: HRESULT = 0x800a_0035_u32 as i32;
const CTL_E_PATHFILEACCESSERROR: HRESULT = 0x800a_004b_u32 as i32;
const CTL_E_INVALIDPICTURE: HRESULT = 0x800a_01e1_u32 as i32;
const INET_E_UNKNOWN_PROTOCOL: HRESULT = 0x800c_000d_u32 as i32;
const INET_E_RESOURCE_NOT_FOUND: HRESULT = 0x800c_0005_u32 as i32;

const STGM_SHARE_EXCLUSIVE: u32 = 0x10;
const STGM_WRITE_CREATE: u32 = 0x1001;
const MAX_PATH_UNITS: usize = u16::MAX as usize / 2;

unsafe fn stat_size(stream: &ComPtr) -> Result<u64, HRESULT> {
    let mut stat = STATSTG::default();
    let hr = com_call_slot(stream.as_ptr(), 12, &mut stat as *mut _ as u64, 1, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(stat.cb_size)
    }
}

// Size and palette hints select icon variants. Decoding/resampling requested
// icon sizes is outside the existing IPicture implementation. Reject these
// explicitly instead of silently picking the first image in an icon group.
pub unsafe extern "win64" fn OleLoadPictureEx(
    stream: *mut c_void,
    size: i32,
    run: i32,
    iid: *const Guid,
    width: u32,
    height: u32,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if stream.is_null() || iid.is_null() {
        return E_POINTER;
    }
    if flags & !7 != 0 {
        return E_INVALIDARG;
    }
    if width != 0 || height != 0 || flags != 0 {
        log::warn!("OleLoadPictureEx: icon size and palette selection are unsupported");
        return E_NOTIMPL;
    }
    olepro32::OleLoadPicture(stream, size, run, iid, out)
}

unsafe fn open_picture(filename: *const u16) -> Result<ComPtr, HRESULT> {
    let mut stream = null_mut();
    let hr = SHCreateStreamOnFileW(filename, STGM_SHARE_EXCLUSIVE, &mut stream);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(stream).ok_or(E_FAIL)
}

unsafe fn load_local(
    stream: ComPtr,
    iid: *const Guid,
    width: u32,
    height: u32,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    // File paths have a known logical length. Do not accept a truncated
    // 64 MiB prefix as a complete picture when loading a larger file.
    let size = match stat_size(&stream) {
        Ok(n) if n > 64 * 1024 * 1024 => return E_OUTOFMEMORY,
        Ok(n) => n as i32,
        Err(hr) => return hr,
    };
    OleLoadPictureEx(stream.as_ptr(), size, FALSE, iid, width, height, flags, out)
}

// include/olectl.h declares VARIANT by value. A Win64 VARIANT is a 24-byte
// aggregate, so RCX contains the address of the caller's temporary copy.
// The BSTR inside it is borrowed; clearing that copy would free caller data.
pub unsafe extern "win64" fn OleLoadPictureFile(
    filename: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    OleLoadPictureFileEx(filename, 0, 0, 0, out)
}

pub unsafe extern "win64" fn OleLoadPictureFileEx(
    filename: *const u8,
    width: u32,
    height: u32,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if filename.is_null() || out.is_null() {
        return E_POINTER;
    }
    if filename.cast::<u16>().read_unaligned() != VT_BSTR {
        return CTL_E_FILENOTFOUND;
    }
    let name = filename.add(8).cast::<*const u16>().read_unaligned();
    if name.is_null() {
        return CTL_E_FILENOTFOUND;
    }
    let chars = crate::strings::read_wide_units_z(name, MAX_PATH_UNITS);
    if chars.len() == MAX_PATH_UNITS || chars.iter().skip(2).any(|&u| u == b':' as u16) {
        // OleLoadPictureFile accepts DOS filenames, unlike OleLoadPicturePath.
        return CTL_E_PATHFILEACCESSERROR;
    }
    let stream = match open_picture(name) {
        Ok(file) => file,
        Err(hr) if hr == 0x8007_0002_u32 as i32 => return CTL_E_FILENOTFOUND,
        Err(_) => return CTL_E_PATHFILEACCESSERROR,
    };
    load_local(stream, &IID_IDispatch, width, height, flags, out)
}

pub unsafe extern "win64" fn OleLoadPicturePath(
    name: *const u16,
    _caller: *mut c_void,
    _reserved: u32,
    _color: u32,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if name.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let chars = crate::strings::read_wide_units_z(name, MAX_PATH_UNITS);
    if chars.is_empty() {
        return INET_E_UNKNOWN_PROTOCOL;
    }
    if chars.len() == MAX_PATH_UNITS {
        return INET_E_RESOURCE_NOT_FOUND;
    }
    let mut file_url;
    let local = if chars.len() >= 5
        && String::from_utf16_lossy(&chars[..5]).eq_ignore_ascii_case("file:")
    {
        let mut size = (chars.len() + 1) as u32;
        file_url = vec![0; size as usize];
        let hr = shell32::PathCreateFromUrlW(name, file_url.as_mut_ptr(), &mut size, 0);
        if hr < 0 {
            return hr;
        }
        file_url.as_ptr()
    } else if chars.iter().skip(2).any(|&c| c == b':' as u16) {
        // No network or protocol activation from this file loader.
        return INET_E_UNKNOWN_PROTOCOL;
    } else {
        name
    };
    match open_picture(local) {
        Ok(file) => load_local(file, iid, 0, 0, 0, out),
        Err(_) => INET_E_RESOURCE_NOT_FOUND,
    }
}

pub unsafe extern "win64" fn OleSavePictureFile(
    dispatch: *mut c_void,
    filename: *const u16,
) -> HRESULT {
    if dispatch.is_null() || filename.is_null() {
        return E_POINTER;
    }
    let mut ptr = null_mut();
    let hr = com_call_qi(dispatch, &olepro32::IID_IPicture, &mut ptr);
    if hr < 0 {
        return hr;
    }
    let Some(picture) = ComPtr::from_raw(ptr) else {
        return E_NOINTERFACE;
    };
    // Ask the object to serialize *before* opening the destination. A failed
    // encoder, invalid object, or zero-byte response must not truncate a file.
    let Some(memory) = ComPtr::from_raw(ole32::memory_stream(&[])) else {
        return E_OUTOFMEMORY;
    };
    let mut size = 0i32;
    let hr = com_call_slot(
        picture.as_ptr(),
        15,
        memory.as_usize() as u64,
        TRUE as u64,
        &mut size as *mut i32 as u64,
    );
    if hr < 0 {
        return hr;
    }
    if size <= 0 || stat_size(&memory) != Ok(size as u64) {
        return CTL_E_INVALIDPICTURE;
    }
    let hr = com_call_slot(memory.as_ptr(), 5, 0, 0, 0);
    if hr < 0 {
        return hr;
    }
    let mut file = null_mut();
    let hr = SHCreateStreamOnFileW(
        filename,
        STGM_WRITE_CREATE | STGM_SHARE_EXCLUSIVE,
        &mut file,
    );
    if hr < 0 {
        return CTL_E_PATHFILEACCESSERROR;
    }
    let Some(file) = ComPtr::from_raw(file) else {
        return E_FAIL;
    };
    let mut written = 0u64;
    let hr = com_call_slot_raw(
        memory.as_ptr(),
        7,
        &[
            file.as_usize() as u64,
            size as u64,
            0,
            &mut written as *mut u64 as u64,
        ],
    )
    .map_or(E_NOTIMPL, |value| value as i32);
    if hr < 0 || written != size as u64 {
        return CTL_E_PATHFILEACCESSERROR;
    }
    com_call_slot(file.as_ptr(), 8, 0, 0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::S_OK;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    #[test]
    fn picture_file_variants_and_file_urls_use_vfs_streams() {
        // A complete 1x1 GIF, including its image data and trailer.
        let gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0;";
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let leaf = format!("ole-picture-{}-{now}", std::process::id());
        let dir = std::env::temp_dir().join(&leaf);
        std::fs::create_dir(&dir).unwrap();
        let mount = format!("S:\\{leaf}");
        crate::path::add_mount(&mount, &dir);
        std::fs::write(dir.join("sample.gif"), gif).unwrap();
        let name = to_wide_z(&format!("{mount}\\sample.gif"));
        let target = to_wide_z(&format!("{mount}\\copy.gif"));
        let url = to_wide_z(&format!("file:///S:/{leaf}/sample.gif"));
        let missing = to_wide_z(&format!("{mount}\\missing.gif"));
        unsafe {
            let mut bytes = [0x5au8; 35];
            let v = bytes.as_mut_ptr().add(1);
            let out = v.add(24).cast::<*mut c_void>();
            v.cast::<u16>().write_unaligned(super::super::VT_INT);
            assert_eq!(OleLoadPictureFile(v, out), CTL_E_FILENOTFOUND);
            assert_eq!(bytes[25], 0x5a);
            v.cast::<u16>().write_unaligned(VT_BSTR);
            let field = v.add(8).cast::<*const u16>();
            field.write_unaligned(missing.as_ptr());
            assert_eq!(OleLoadPictureFile(v, out), CTL_E_FILENOTFOUND);
            field.write_unaligned(url.as_ptr());
            assert_eq!(OleLoadPictureFile(v, out), CTL_E_PATHFILEACCESSERROR);
            let bstr = super::super::SysAllocString(name.as_ptr());
            field.write_unaligned(bstr);
            assert_eq!(OleLoadPictureFile(v, out), S_OK);
            let disp = ComPtr::from_raw(out.read_unaligned()).unwrap();
            assert_eq!(super::super::SysStringLen(bstr) as usize, name.len() - 1);
            super::super::SysFreeString(bstr);
            assert_eq!(OleSavePictureFile(disp.as_ptr(), target.as_ptr()), S_OK);
            assert_eq!(std::fs::read(dir.join("copy.gif")).unwrap(), gif);
            let iid = &olepro32::IID_IPicture;
            assert_eq!(
                OleLoadPicturePath(url.as_ptr(), null_mut(), 0, 0, iid, out),
                S_OK
            );
            let pic = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let mut width = 0i32;
            assert_eq!(
                com_call_slot(pic.as_ptr(), 6, &mut width as *mut i32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(width, 26);
            assert_eq!(
                OleLoadPicturePath(null(), null_mut(), 0, 0, iid, out),
                E_INVALIDARG
            );
            assert_eq!(out.read_unaligned(), pic.as_ptr());
            assert_eq!(
                OleLoadPicturePath(missing.as_ptr(), null_mut(), 0, 0, iid, out),
                INET_E_RESOURCE_NOT_FOUND
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                OleLoadPicturePath([0u16].as_ptr(), null_mut(), 0, 0, null(), out),
                INET_E_UNKNOWN_PROTOCOL
            );
            assert_eq!(bytes[33], 0x5a);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn picture_stream_entry_points_and_unsupported_options() {
        unsafe {
            let stream = ComPtr::from_raw(ole32::memory_stream(b"not a picture")).unwrap();
            let mut out = 1usize as *mut c_void;
            let load: unsafe extern "win64" fn(
                *mut c_void,
                i32,
                i32,
                *const Guid,
                u32,
                u32,
                u32,
                *mut *mut c_void,
            ) -> HRESULT = OleLoadPictureEx;
            assert_eq!(
                crate::lookup_ordinal("oleaut32.dll", 401),
                Some(load as *const ())
            );
            assert_eq!(
                load(
                    stream.as_ptr(),
                    0,
                    0,
                    &olepro32::IID_IPicture,
                    1,
                    0,
                    0,
                    &mut out
                ),
                E_NOTIMPL
            );
            assert!(out.is_null());
            assert_eq!(
                load(
                    stream.as_ptr(),
                    0,
                    0,
                    &olepro32::IID_IPicture,
                    0,
                    0,
                    0,
                    &mut out
                ),
                CTL_E_INVALIDPICTURE
            );
            assert!(out.is_null());
            assert_eq!(OleSavePictureFile(null_mut(), null()), E_POINTER);
        }
    }
}
