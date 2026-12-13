//! PE image views shared with dbghelp. Native API differences follow Wine
//! 12.0-rc2 dlls/ntdll/loader.c. Copyright 1995, 2003 Alexandre Julliard
//! and 2002 Dmitry Timoshkov for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::misc::dbghelp;
use crate::types::{BOOL, LPCVOID, LPVOID};
use std::ptr::null_mut;

pub use crate::misc::dbghelp::{
    ImageRvaToSection as RtlImageRvaToSection, ImageRvaToVa as RtlImageRvaToVa,
};

pub unsafe extern "win64" fn RtlImageNtHeader(base: LPVOID) -> LPVOID {
    let saved = crate::teb::last_error();
    let result = dbghelp::ImageNtHeader(base);
    crate::teb::set_last_error(saved);
    result
}

pub unsafe extern "win64" fn RtlAddressInSectionTable(
    nt: LPCVOID,
    base: LPVOID,
    rva: u32,
) -> LPVOID {
    RtlImageRvaToVa(nt, base, rva, null_mut())
}

pub unsafe extern "win64" fn RtlImageDirectoryEntryToData(
    module: LPVOID,
    image: BOOL,
    directory: u16,
    size: *mut u32,
) -> LPVOID {
    if size.is_null() {
        return null_mut();
    }
    // A tagged data-file handle overrides the caller's mapping mode. The
    // second flag denotes an image resource and is also absent from the base.
    let address = module as usize;
    let mapped = image != 0 && address & 1 == 0;
    let saved = crate::teb::last_error();
    let result = dbghelp::image_directory_data(
        (address & !3) as LPVOID,
        mapped as u8,
        directory,
        size,
        null_mut(),
    );
    crate::teb::set_last_error(saved);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_mapping_honors_tag_bits_and_preserves_size_on_invalid_entry() {
        unsafe {
            // A uniformly aligned image with one section and one directory.
            let mut words = [0u32; 0x500];
            let base = words.as_mut_ptr().cast::<u8>();
            base.cast::<u16>().write_unaligned(0x5a4d);
            base.add(0x3c).cast::<u32>().write_unaligned(0x80);
            let nt = base.add(0x80);
            nt.cast::<u32>().write_unaligned(0x4550);
            nt.add(6).cast::<u16>().write_unaligned(1);
            nt.add(20).cast::<u16>().write_unaligned(240);
            let opt = nt.add(24);
            opt.cast::<u16>().write_unaligned(0x20b);
            opt.add(60).cast::<u32>().write_unaligned(0x200);
            opt.add(108).cast::<u32>().write_unaligned(1);
            opt.add(112).cast::<u32>().write_unaligned(0x1020);
            opt.add(116).cast::<u32>().write_unaligned(36);
            let section = opt.add(240);
            section.add(12).cast::<u32>().write_unaligned(0x1000);
            section.add(16).cast::<u32>().write_unaligned(0x200);
            section.add(20).cast::<u32>().write_unaligned(0x200);
            let mut size = 0xaaaa;
            let last = crate::teb::last_error();
            assert!(RtlImageNtHeader(null_mut()).is_null());
            assert_eq!(crate::teb::last_error(), last);
            assert_eq!(RtlImageNtHeader(base.cast()), nt.cast());
            assert_eq!(
                RtlImageRvaToSection(nt.cast(), base.cast(), 0x1020),
                section.cast()
            );
            assert_eq!(
                RtlAddressInSectionTable(nt.cast(), base.cast(), 0x1020),
                base.add(0x220).cast()
            );
            assert!(RtlImageDirectoryEntryToData(base.cast(), 1, 1, &mut size).is_null());
            assert_eq!(size, 0xaaaa);
            assert_eq!(
                RtlImageDirectoryEntryToData(base.add(1).cast(), 1, 0, &mut size),
                base.add(0x220).cast()
            );
            assert_eq!(size, 36);
            assert_eq!(
                RtlImageDirectoryEntryToData(base.add(2).cast(), 0x100, 0, &mut size),
                base.add(0x1020).cast()
            );
        }
    }
}
