// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{surface,volume,texture,util}.c.
// Copyright 2009-2010 Tony Wasserka, 2010 Christian Costa, Owen Rudge and
// Matteo Bruni for CodeWeavers, 2012 Józef Kucia. See LICENSE-LGPL-2.1.
//! File saves go through the Win32 filesystem. Finish the image, release
//! resource locks, and only then open the destination for replacement.

use super::surface_load::{run, Hr, Name, Palette};
use super::{
    D3DXSaveSurfaceToFileInMemory, D3DXSaveTextureToFileInMemory, D3DXSaveVolumeToFileInMemory,
    D3DBOX,
};
use crate::d3d12::{blob::Blob, com::Obj};
use crate::kernel32::{file, string::mb_to_wide, threads::CloseHandle};
use crate::types::{E_FAIL, HRESULT, INVALID_HANDLE_VALUE};
use crate::user32::RECT;
use std::ffi::c_void;
use std::ptr::null_mut;

fn file_error(error: u32) -> HRESULT {
    if error == 0 {
        E_FAIL
    } else if (error as i32) < 0 {
        error as i32
    } else {
        (0x8007_0000 | (error & 0xffff)) as i32
    }
}

/// Snapshot before the first guest callback. An unaligned UTF-16 name
/// can straddle pages, and guest COM calls may invalidate the original.
pub(super) struct Destination(Vec<u16>);

impl Destination {
    pub(super) unsafe fn new(name: Name) -> Hr<Self> {
        name.check()?;
        let mut wide = match name {
            Name::Wide(p) => crate::strings::wide_vec_unaligned(p),
            Name::Ansi(p) => mb_to_wide(0, 0, crate::strings::cstr_slice(p)).map_err(file_error)?,
        };
        wide.push(0);
        Ok(Self(wide))
    }

    pub(super) unsafe fn write(&self, mut bytes: &[u8]) -> Hr<()> {
        let file = file::CreateFileW(
            self.0.as_ptr(),
            0x4000_0000,
            0,
            null_mut(),
            2,
            0x80,
            null_mut(),
        );
        if file == INVALID_HANDLE_VALUE || file.is_null() {
            return Err(file_error(crate::teb::last_error()));
        }
        let result = (|| {
            while !bytes.is_empty() {
                let n = bytes.len().min(u32::MAX as usize) as u32;
                let mut written = 0;
                if file::WriteFile(file, bytes.as_ptr().cast(), n, &mut written, null_mut()) == 0 {
                    return Err(file_error(crate::teb::last_error()));
                }
                if written == 0 || written > n {
                    return Err(file_error(29)); // ERROR_WRITE_FAULT
                }
                bytes = &bytes[written as usize..];
            }
            Ok(())
        })();
        CloseHandle(file);
        result
    }
}

unsafe fn save(name: Name, encode: impl FnOnce(*mut *mut c_void) -> HRESULT) -> HRESULT {
    run(|| {
        let dest = Destination::new(name)?;
        let mut buffer = null_mut();
        let hr = encode(&mut buffer);
        if hr < 0 {
            return Err(hr);
        }
        // Our in-memory encoders all return d3d12::blob::new with a single
        // owned reference, never a caller-provided object.
        let Some(blob) = Obj::<Blob>::from_iface(buffer) else {
            if !buffer.is_null() {
                crate::com::com_call_release(buffer);
            }
            return Err(E_FAIL);
        };
        let result = dest.write(&Obj::get(blob).0);
        Obj::release(blob);
        result
    })
}

macro_rules! file_saves {
    ($surface:ident, $texture:ident, $volume:ident, $name:ident, $char:ty) => {
        pub unsafe extern "win64" fn $surface(
            name: *const $char,
            format: u32,
            src: *mut c_void,
            palette: Palette,
            rect: *const RECT,
        ) -> HRESULT {
            save(Name::$name(name), |out| {
                D3DXSaveSurfaceToFileInMemory(out, format, src, palette, rect)
            })
        }

        pub unsafe extern "win64" fn $texture(
            name: *const $char,
            format: u32,
            src: *mut c_void,
            palette: Palette,
        ) -> HRESULT {
            save(Name::$name(name), |out| {
                D3DXSaveTextureToFileInMemory(out, format, src, palette)
            })
        }

        pub unsafe extern "win64" fn $volume(
            name: *const $char,
            format: u32,
            src: *mut c_void,
            palette: Palette,
            bbox: *const D3DBOX,
        ) -> HRESULT {
            save(Name::$name(name), |out| {
                D3DXSaveVolumeToFileInMemory(out, format, src, palette, bbox)
            })
        }
    };
}

file_saves!(
    D3DXSaveSurfaceToFileA,
    D3DXSaveTextureToFileA,
    D3DXSaveVolumeToFileA,
    Ansi,
    u8
);
file_saves!(
    D3DXSaveSurfaceToFileW,
    D3DXSaveTextureToFileW,
    D3DXSaveVolumeToFileW,
    Wide,
    u16
);

#[cfg(test)]
mod tests {
    use super::super::image::{D3DERR_INVALIDCALL, D3DFMT_A8R8G8B8, D3DXIFF_DDS, D3DXIFF_TGA};
    use super::super::surface_load::tests::Fake;
    use super::*;
    use crate::types::S_OK;
    use std::ptr::null;

    #[test]
    fn file_saves_encode_before_opening_and_handle_odd_utf16_addresses() {
        for sdk in 24..=43 {
            let dll = format!("d3dx9_{sdk}.dll");
            for name in [
                "D3DXSaveSurfaceToFileA",
                "D3DXSaveSurfaceToFileW",
                "D3DXSaveTextureToFileA",
                "D3DXSaveTextureToFileW",
                "D3DXSaveVolumeToFileA",
                "D3DXSaveVolumeToFileW",
            ] {
                assert!(crate::lookup(&dll, name).is_some(), "{dll}!{name}");
            }
        }
        unsafe {
            let mut pixels = [7u8, 11, 23, 255, 5, 4, 3, 2];
            let src = Fake::new(2, 1, D3DFMT_A8R8G8B8, &mut pixels, 8);
            assert_eq!(
                D3DXSaveSurfaceToFileW(null(), D3DXIFF_DDS, src.object(), null(), null()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(src.reads.get(), 0);
            // Native unit tests do not run the loader's drive setup.
            // Use a scoped guest directory and let CREATE_NEW choose an
            // unused file. Restore the previous mount after deleting it.
            let dir = b"Q:\\D3DX9Save\0";
            let _mount =
                crate::path::tests::scoped_mount_for_test(r"Q:\D3DX9Save", &std::env::temp_dir());
            let mut file = [0u8; 260];
            assert_ne!(
                file::GetTempFileNameA(dir.as_ptr(), b"d9s\0".as_ptr(), 0, file.as_mut_ptr()),
                0
            );
            struct Temp(*const u8);
            impl Drop for Temp {
                fn drop(&mut self) {
                    unsafe {
                        file::DeleteFileA(self.0);
                    }
                }
            }
            let _cleanup = Temp(file.as_ptr());
            let path = Name::Ansi(file.as_ptr());
            let mut unaligned = [0u8; 521];
            for (i, &b) in file.iter().enumerate() {
                unaligned[2 * i + 1] = b;
            }
            let odd = unaligned.as_ptr().add(1).cast();
            assert_eq!(
                D3DXSaveSurfaceToFileW(odd, D3DXIFF_DDS, src.object(), null(), null()),
                S_OK
            );
            let dds = path.file().unwrap();
            assert_eq!(&dds[..4], b"DDS ");
            assert_eq!(&dds[128..], &pixels);
            assert_eq!(
                D3DXSaveTextureToFileW(odd, D3DXIFF_DDS, null_mut(), null()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXSaveVolumeToFileA(file.as_ptr(), D3DXIFF_DDS, null_mut(), null(), null()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(path.file().unwrap(), dds);
            assert_eq!(
                D3DXSaveSurfaceToFileA(file.as_ptr(), D3DXIFF_TGA, src.object(), null(), null()),
                S_OK
            );
            assert_eq!(path.file().unwrap().len(), 18 + pixels.len());
        }
    }
}
