//! CopyImage. Bitmap selection and image reload adapted from Wine 12.0-rc2,
//! dlls/user32/cursoricon.c and dlls/user32/tests/cursoricon.c.
//! Copyright 1995 Alexandre Julliard, 1996 Martin Von Loewis,
//! 1997 Alex Korobka, 1998 Turchanov Sergey, 2007 Henri Verbeet,
//! 2009 Vincent Povirk for CodeWeavers and 2016 Dmitry Timoshkov.
//! Tests copyright 2006 Michael Kaufmann, 2007 Dmitry Timoshkov,
//! 2007-2008 Andrew Riedi.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//! LR_COPYRETURNORG follows the Win32 contract, including precedence over
//! LR_COPYDELETEORG. Wine 12 does not yet implement that flag.

use super::*;
use crate::misc::gdi32 as gdi;
use crate::types::err::{ERROR_INVALID_HANDLE, ERROR_NOT_ENOUGH_MEMORY};

const IMAGE_BITMAP: u32 = 0;
const IMAGE_ICON: u32 = 1;
const IMAGE_CURSOR: u32 = 2;
const LR_MONOCHROME: u32 = 1;
const LR_COLOR: u32 = 2;
const LR_COPYRETURNORG: u32 = 4;
const LR_COPYDELETEORG: u32 = 8;
const LR_CREATEDIBSECTION: u32 = 0x2000;
const LR_COPYFROMRESOURCE: u32 = 0x4000;
const COPY_FLAGS: u32 = LR_MONOCHROME
    | LR_COLOR
    | LR_COPYRETURNORG
    | LR_COPYDELETEORG
    | LR_DEFAULTSIZE
    | LR_CREATEDIBSECTION
    | LR_COPYFROMRESOURCE;

// BITMAPINFOHEADER plus the largest legal RGBQUAD table. Neither a
// guest-supplied size nor a caller-controlled pixel address is retained.
type BitmapInfo = [u32; 10 + 256];

unsafe fn stretch(
    bitmap: usize,
    width: i32,
    height: i32,
    source: &BitmapInfo,
    bits: &[u8],
) -> bool {
    let dc = gdi::CreateCompatibleDC(0);
    if dc == 0 {
        return false;
    }
    let old = gdi::SelectObject(dc, bitmap);
    let copied = old != 0
        && (source[3] >> 16 == 1 || gdi::SetStretchBltMode(dc, 4 /* HALFTONE */) != 0)
        && gdi::StretchDIBits(
            dc,
            0,
            0,
            width,
            height,
            0,
            0,
            source[1] as i32,
            source[2] as i32,
            bits.as_ptr(),
            source.as_ptr().cast(),
            0,
            0x00cc_0020,
        ) == source[2] as i32;
    if old != 0 {
        gdi::SelectObject(dc, old);
    }
    gdi::DeleteDC(dc);
    copied
}

unsafe fn bitmap(original: usize, width: i32, height: i32, flags: u32) -> Result<usize, u32> {
    let mut section = [0u8; 104]; // Win64 DIBSECTION
    if gdi::GetObjectType(original) != 7 {
        return Err(ERROR_INVALID_HANDLE);
    }
    let is_dib = match gdi::GetObjectW(original, 104, section.as_mut_ptr()) {
        32 => false,
        104 => true,
        _ => return Err(ERROR_INVALID_HANDLE),
    };
    let sw = i32::from_le_bytes(section[4..8].try_into().unwrap());
    let sh = i32::from_le_bytes(section[8..12].try_into().unwrap());
    let planes = u16::from_le_bytes(section[16..18].try_into().unwrap());
    let depth = u16::from_le_bytes(section[18..20].try_into().unwrap());
    if planes != 1 || !matches!(depth, 1 | 4 | 8 | 16 | 24 | 32) {
        log::warn!("CopyImage: unsupported bitmap layout {planes}x{depth} bpp");
        return Err(e::NOT_SUPPORTED);
    }
    let dw = if width == 0 { sw } else { width };
    let dh = if height == 0 { sh } else { height };
    // Bound work even if one axis is stretched while the other shrinks.
    if ![sw, sh, dw, dh]
        .into_iter()
        .all(|n| (1..=32768).contains(&n))
        || sw.max(dw) as u64 * sh.max(dh) as u64 > 1 << 26
    {
        return Err(e::INVALID_PARAMETER);
    }
    let mut source: BitmapInfo = [0; 266];
    source[0] = 40;
    source[1] = sw as u32;
    source[2] = sh as u32;
    source[3] = 1 | (u32::from(depth) << 16);
    if is_dib {
        source[4] = u32::from_le_bytes(section[48..52].try_into().unwrap());
    }
    // GetDIBits works when the original is already selected into another
    // memory DC. Its format query includes both palettes and RGB masks.
    if gdi::GetDIBits(
        0,
        original,
        0,
        sh as u32,
        std::ptr::null_mut(),
        source.as_mut_ptr().cast(),
        0,
    ) == 0
    {
        return Err(ERROR_INVALID_HANDLE);
    }
    let dib = flags & LR_CREATEDIBSECTION != 0;
    let black_white = matches!((source[10], source[11]), (0, 0xffffff) | (0xffffff, 0));
    let target_depth = if dib {
        depth // LR_CREATEDIBSECTION overrides LR_MONOCHROME
    } else if flags & LR_MONOCHROME != 0 || depth == 1 && (!is_dib || black_white) {
        1
    } else {
        32
    };
    if flags & LR_COPYRETURNORG != 0
        && (sw, sh, depth) == (dw, dh, target_depth)
        && (!dib || is_dib)
    {
        // A stock DC's empty bitmap sentinel has no readable backing.
        let mut byte = 0;
        return if gdi::GetBitmapBits(original, 1, &mut byte) == 1 {
            Ok(original)
        } else {
            Err(ERROR_INVALID_HANDLE)
        };
    }

    let bytes = source[5] as usize;
    if bytes == 0 || bytes > 256 << 20 {
        return Err(e::INVALID_DATA);
    }
    let mut bits = Vec::new();
    bits.try_reserve_exact(bytes)
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    bits.resize(bytes, 0u8);
    if gdi::GetDIBits(
        0,
        original,
        0,
        sh as u32,
        bits.as_mut_ptr(),
        source.as_mut_ptr().cast(),
        0,
    ) != sh
    {
        return Err(ERROR_INVALID_HANDLE);
    }
    let new = if dib {
        let mut dest = source;
        dest[1] = dw as u32;
        dest[2] = dh as u32;
        dest[5] = 0;
        let mut pixels = std::ptr::null_mut();
        gdi::CreateDIBSection(
            0,
            dest.as_ptr().cast(),
            0,
            &mut pixels,
            std::ptr::null_mut(),
            0,
        )
    } else {
        gdi::CreateBitmap(dw, dh, 1, target_depth.into(), std::ptr::null())
    };
    if new == 0 {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    // Avoid palette re-quantization on same-size copies. Equal RGB entries
    // can represent distinct pixel indices in an indexed DIB.
    let copied = if (sw, sh) == (dw, dh) {
        gdi::SetDIBits(
            0,
            new,
            0,
            sh as u32,
            bits.as_ptr(),
            source.as_ptr().cast(),
            0,
        ) == sh
    } else {
        stretch(new, dw, dh, &source, &bits)
    };
    if !copied {
        gdi::DeleteObject(new);
        return Err(e::INVALID_DATA);
    }
    Ok(new)
}

fn resource_instance(original: usize, origin: &icon_api::Origin) -> Option<usize> {
    // Preserve tagged LoadLibraryEx data-file handles. Looking up just a
    // module name would lose the mapping type and fail for data files.
    let cached = shared_pe_resources()
        .lock()
        .unwrap()
        .iter()
        .find_map(|(key, &handle)| (handle == original).then_some(key.inst));
    if cached.is_some() {
        return cached;
    }
    if origin.module.is_empty() {
        return None;
    }
    if origin.module.eq_ignore_ascii_case(&format!(
        r"{}\user32.dll",
        crate::kernel32::sysinfo::SYSTEM_DIR
    )) {
        return Some(0);
    }
    crate::try_loader()?.get_module_handle(Some(&origin.module))
}

fn choose_entry(
    entries: &[GrpIconDirEntry],
    icon: bool,
    w: i32,
    h: i32,
    mono: bool,
) -> Option<&GrpIconDirEntry> {
    if entries.is_empty() || w == 0 && h == 0 {
        return entries.first();
    }
    let ranked = entries.iter().enumerate().map(|(i, entry)| {
        // The ordinary cursor selector prefers greater bit depth on
        // equal sizes. LR_MONOCHROME reverses that tie break.
        let depth = if mono && !icon {
            u16::MAX - entry.bpp
        } else {
            entry.bpp
        };
        (entry.width as i32, entry.height as i32, depth, i as i32)
    });
    let i = icon_api::select_entry(ranked, icon, w, h, if mono { 1 } else { 32 });
    entries.get(i as usize)
}

unsafe fn reload(
    instance: usize,
    name: &IconResId,
    icon: bool,
    width: i32,
    height: i32,
    mono: bool,
) -> Result<usize, u32> {
    if instance == 0 || icon && extract::builtin_shell_base(instance).is_some() {
        let IconResId::Int(id) = name else {
            return Err(e::RESOURCE_NAME_NOT_FOUND);
        };
        let name = *id as usize as *const u16;
        let fresh = if icon {
            load_icon_impl(instance, name, false, width, height, 0)
        } else {
            load_cursor_impl(
                instance,
                name,
                false,
                width,
                height,
                if mono { LR_MONOCHROME } else { 0 },
            )
        };
        return (fresh != 0)
            .then_some(fresh)
            .ok_or(e::RESOURCE_NAME_NOT_FOUND);
    }
    let pe = PeImageView::from_hinstance(instance).ok_or(e::RESOURCE_TYPE_NOT_FOUND)?;
    let group = if icon { RT_GROUP_ICON } else { RT_GROUP_CURSOR };
    let directory = pe
        .find_resource_data(group, name)
        .ok_or(e::RESOURCE_NAME_NOT_FOUND)?;
    let entries = if icon {
        parse_group_icon_dir(directory)
    } else {
        parse_group_cursor_dir(directory)
    };
    let entry = choose_entry(&entries, icon, width, height, mono).ok_or(e::INVALID_DATA)?;
    let ty = if icon { RT_ICON } else { RT_CURSOR };
    let bytes = pe
        .find_resource_data(ty, &IconResId::Int(entry.icon_id))
        .ok_or(e::RESOURCE_NAME_NOT_FOUND)?;
    // CreateIconFromResourceEx's decoder also handles cursor LOCALHEADER
    // hotspots, packed monochrome planes, alpha, and PNG resources.
    let fresh = icon_api::from_resource(
        bytes.as_ptr(),
        bytes.len() as u32,
        BOOL::from(icon),
        0x0003_0000,
        width,
        height,
        0,
    );
    (fresh != 0).then_some(fresh).ok_or(e::INVALID_DATA)
}

unsafe fn icon_or_cursor(
    original: usize,
    kind: u32,
    mut width: i32,
    mut height: i32,
    flags: u32,
) -> Result<usize, u32> {
    stock_cursor::ensure(original);
    if flags & LR_DEFAULTSIZE != 0 {
        let metric = if kind == IMAGE_ICON { 11 } else { 13 };
        if width == 0 {
            width = super::super::misc::GetSystemMetrics(metric);
        }
        if height == 0 {
            height = super::super::misc::GetSystemMetrics(metric + 1);
        }
    }
    let mono = flags & LR_MONOCHROME != 0;
    // Read dimensions and pixels from one table snapshot. A concurrent
    // system cursor replacement can change both the hotspot and the size.
    let (mut data, mut dw, mut dh) = {
        let table = icons().lock().unwrap();
        let data = table.get(&original).ok_or(e::INVALID_CURSOR_HANDLE)?;
        let dw = if width == 0 { data.width } else { width as u32 };
        let dh = if height == 0 {
            data.height
        } else {
            height as u32
        };
        let same_size = (data.width, data.height) == (dw, dh);
        if !same_size && (!(1..=1024).contains(&dw) || !(1..=1024).contains(&dh)) {
            return Err(e::INVALID_PARAMETER);
        }
        if flags & LR_COPYRETURNORG != 0 && same_size && (!mono || data.mono_xor.is_some()) {
            return Ok(original);
        }
        (data.clone(), dw, dh)
    };
    if flags & LR_COPYFROMRESOURCE != 0 && data.shared {
        if let Some(origin) = &data.origin {
            if let Some(instance) = resource_instance(original, origin) {
                let fresh = reload(instance, &origin.resource, data.f_icon, width, height, mono)?;
                if !mono {
                    return Ok(fresh);
                }
                // A resource group need not contain a monochrome frame.
                // Use the chosen frame's actual dimensions when the caller
                // requested the first image by leaving both dimensions zero.
                data = {
                    let table = icons().lock().unwrap();
                    let frame = table.get(&fresh).ok_or(e::INVALID_CURSOR_HANDLE)?;
                    if frame.mono_xor.is_some() {
                        return Ok(fresh);
                    }
                    frame.clone()
                };
                destroy_icon_or_cursor(fresh);
                (dw, dh) = (data.width, data.height);
            }
        }
    }
    // As for CreateIconIndirect, private copies have no module or resource
    // identity. Keep actual monochrome XOR/AND planes distinct from color.
    data.shared = false;
    data.origin = None;
    let convert = mono && data.mono_xor.is_none();
    let resize = (data.width, data.height) != (dw, dh);
    if convert {
        stock_cursor::monochrome(&mut data);
    }
    if resize {
        resize_icon_data(&mut data, dw, dh);
    }
    if resize || convert {
        data.is_png = false;
        data.raw_data.clear();
    }
    Ok(icon_api::install_image(data))
}

pub(super) unsafe fn copy_image(
    original: usize,
    kind: u32,
    width: i32,
    height: i32,
    flags: u32,
) -> usize {
    let result = if width < 0 || height < 0 {
        Err(e::INVALID_PARAMETER)
    } else if flags & !COPY_FLAGS != 0
        || flags & (LR_MONOCHROME | LR_COLOR) == (LR_MONOCHROME | LR_COLOR)
    {
        Err(e::INVALID_FLAGS)
    } else {
        match kind {
            IMAGE_BITMAP => bitmap(original, width, height, flags),
            IMAGE_ICON | IMAGE_CURSOR => icon_or_cursor(original, kind, width, height, flags),
            _ => Err(e::INVALID_PARAMETER),
        }
    };
    let new = match result {
        Ok(new) => new,
        Err(error) => {
            set_error(error);
            return 0;
        }
    };
    if new != original && flags & LR_COPYDELETEORG != 0 {
        if kind == IMAGE_BITMAP {
            gdi::DeleteObject(original);
        } else {
            destroy_icon_or_cursor(original);
        }
    }
    new
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn check_bitmap(handle: usize, size: (i32, i32), depth: u16, dib: bool) {
        let mut object = [0xa5; 106];
        assert_ne!(handle, 0);
        assert_eq!(
            gdi::GetObjectW(handle, 104, object.as_mut_ptr().add(1)),
            if dib { 104 } else { 32 }
        );
        assert_eq!(i32::from_le_bytes(object[5..9].try_into().unwrap()), size.0);
        assert_eq!(
            i32::from_le_bytes(object[9..13].try_into().unwrap()),
            size.1
        );
        assert_eq!(
            u16::from_le_bytes(object[19..21].try_into().unwrap()),
            depth
        );
        let bits = usize::from_le_bytes(object[25..33].try_into().unwrap());
        assert_eq!(bits != 0, dib);
        assert_eq!((object[0], object[105]), (0xa5, 0xa5));
    }

    unsafe fn read<const N: usize>(handle: usize) -> [u8; N] {
        let mut data = [0u8; N];
        assert_eq!(
            gdi::GetBitmapBits(handle, N as i32, data.as_mut_ptr()),
            N as i32
        );
        data
    }

    #[test]
    fn selected_bitmap_clones_alpha_and_transfers_ownership_only_on_success() {
        unsafe {
            let pixels = [0x80402010u32, 0x7f304060, 0xaabbccdd, 0x00808080];
            let src = gdi::CreateBitmap(2, 2, 1, 32, pixels.as_ptr().cast());
            let dc = gdi::CreateCompatibleDC(0);
            let old = gdi::SelectObject(dc, src);
            assert_ne!(old, 0);
            assert_eq!(
                CopyImage(src, IMAGE_BITMAP, 0, 0, LR_COPYRETURNORG | LR_COPYDELETEORG),
                src
            );
            let dib = CopyImage(
                src,
                IMAGE_BITMAP,
                0,
                0,
                LR_CREATEDIBSECTION | LR_MONOCHROME | LR_COPYRETURNORG,
            );
            assert_ne!(src, dib);
            check_bitmap(dib, (2, 2), 32, true);
            assert_eq!(read::<16>(dib), read::<16>(src));
            assert_eq!(gdi::SelectObject(dc, old), src);
            assert_eq!(gdi::DeleteDC(dc), TRUE);
            for invalid in [-1, i32::MAX] {
                assert_eq!(
                    CopyImage(src, IMAGE_BITMAP, invalid, 0, LR_COPYDELETEORG),
                    0
                );
            }
            assert_eq!(CopyImage(src, IMAGE_ICON, 0, 0, LR_COPYDELETEORG), 0);
            assert_eq!(
                CopyImage(src, IMAGE_BITMAP, 0, 0, LR_COPYDELETEORG | 0x40000000),
                0
            );
            assert_eq!(read::<4>(src), pixels[0].to_le_bytes());
            let copy = CopyImage(src, IMAGE_BITMAP, 4, 0, LR_COPYDELETEORG);
            check_bitmap(copy, (4, 2), 32, false);
            assert_eq!(gdi::GetObjectType(src), 0);
            let expanded = read::<32>(copy);
            assert_eq!(&expanded[..4], &pixels[0].to_le_bytes());
            assert_eq!(&expanded[12..16], &pixels[1].to_le_bytes());
            assert_eq!(&expanded[28..], &pixels[3].to_le_bytes());
            assert_eq!(read::<4>(dib), pixels[0].to_le_bytes());
            assert_eq!(gdi::DeleteObject(copy), TRUE);
            assert_eq!(gdi::DeleteObject(dib), TRUE);
        }
    }

    #[test]
    fn indexed_and_bitfield_sections_keep_their_original_pixel_format() {
        unsafe {
            for (depth, compression, table, bits) in [
                (1, 0, [0xff0000, 0x00ff00, 0], [0x40, 0, 0, 0]),
                (4, 0, [0, 0x113355, 0x113355], [0x21, 0, 0, 0]),
                (8, 0, [0, 0x113355, 0x113355], [1, 2, 0, 0]),
                (16, 3, [0xf800, 0x07e0, 0x001f], [0xff, 0xff, 0x12, 0x03]),
            ] {
                let mut info: BitmapInfo = [0; 266];
                info[0..5].copy_from_slice(&[40, 2, 1, (depth << 16) | 1, compression]);
                info[10..13].copy_from_slice(&table);
                let mut address = std::ptr::null_mut();
                let src = gdi::CreateDIBSection(
                    0,
                    info.as_ptr().cast(),
                    0,
                    &mut address,
                    std::ptr::null_mut(),
                    0,
                );
                assert_ne!(src, 0);
                address.cast::<[u8; 4]>().write_unaligned(bits);
                let copy = CopyImage(src, IMAGE_BITMAP, 0, 0, LR_CREATEDIBSECTION);
                check_bitmap(copy, (2, 1), depth as u16, true);
                let mut output = info;
                output[10..13].fill(0);
                assert_ne!(
                    gdi::GetDIBits(
                        0,
                        copy,
                        0,
                        1,
                        std::ptr::null_mut(),
                        output.as_mut_ptr().cast(),
                        0
                    ),
                    0
                );
                assert_eq!(&output[10..13], &table);
                assert_eq!(read::<2>(copy), [bits[0], bits[1]]);
                if depth == 1 {
                    let color = CopyImage(src, IMAGE_BITMAP, 0, 0, 0);
                    check_bitmap(color, (2, 1), 32, false);
                    let raw = read::<8>(color);
                    assert_eq!(&raw[..3], &[0, 0, 255]);
                    assert_eq!(&raw[4..7], &[0, 255, 0]);
                    assert_eq!(gdi::DeleteObject(color), TRUE);
                }
                let mono = CopyImage(src, IMAGE_BITMAP, 0, 0, LR_MONOCHROME);
                check_bitmap(mono, (2, 1), 1, false);
                for h in [src, copy, mono] {
                    assert_eq!(gdi::DeleteObject(h), TRUE);
                }
            }
            // NtGdiCreateBitmap rounds a 2-bpp request up to 4 bpp.
            // Copy the actual indexed layout, then expand white and black
            // to a color DDB only after checking failure retains the source.
            let indices = [0xf0u8, 0];
            let src = gdi::CreateBitmap(2, 1, 1, 2, indices.as_ptr());
            check_bitmap(src, (2, 1), 4, false);
            let indexed = CopyImage(src, IMAGE_BITMAP, 2, 1, LR_CREATEDIBSECTION);
            check_bitmap(indexed, (2, 1), 4, true);
            assert_eq!(read::<1>(indexed), [indices[0]]);
            assert_eq!(CopyImage(src, IMAGE_BITMAP, 32769, 1, LR_COPYDELETEORG), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(read::<2>(src), indices);
            let color = CopyImage(src, IMAGE_BITMAP, 2, 1, LR_COPYDELETEORG);
            check_bitmap(color, (2, 1), 32, false);
            assert_eq!(gdi::GetObjectType(src), 0);
            let raw = read::<8>(color);
            assert_eq!(&raw[..3], &[255; 3]);
            assert_eq!(&raw[4..7], &[0; 3]);
            assert_eq!(gdi::DeleteObject(color), TRUE);
            assert_eq!(gdi::DeleteObject(indexed), TRUE);
        }
    }

    #[test]
    fn resized_monochrome_cursor_retains_both_planes_and_scaled_hotspot() {
        unsafe {
            // Transparent and inverse on the top row, black and white below.
            let and = [0xc0u8, 0, 0, 0];
            let xor = [0x40u8, 0, 0x40, 0];
            let src = CreateCursor(std::ptr::null_mut(), 1, 1, 2, 2, and.as_ptr(), xor.as_ptr());
            assert_ne!(src, 0);
            assert_eq!(
                CopyImage(src, IMAGE_CURSOR, 0, 0, LR_COPYDELETEORG | LR_COPYRETURNORG),
                src
            );
            assert_eq!(CopyImage(src, IMAGE_CURSOR, 1025, 2, LR_COPYDELETEORG), 0);
            let default = CopyImage(src, IMAGE_CURSOR, 0, 0, LR_DEFAULTSIZE);
            let size = (
                crate::user32::misc::GetSystemMetrics(13) as u32,
                crate::user32::misc::GetSystemMetrics(14) as u32,
            );
            assert_eq!(icon_dimensions(default), Some(size));
            assert_eq!(DestroyCursor(default), TRUE);
            let copy = CopyImage(
                src,
                IMAGE_CURSOR,
                4,
                6,
                LR_COPYFROMRESOURCE | LR_COPYDELETEORG,
            );
            assert_ne!(copy, 0);
            assert!(icon_dimensions(src).is_none());
            let mut ii = std::mem::MaybeUninit::<ICONINFO>::uninit();
            assert_eq!(GetIconInfo(copy, ii.as_mut_ptr()), TRUE);
            let ii = ii.assume_init();
            assert_eq!(
                (ii.f_icon, ii.x_hotspot, ii.y_hotspot, ii.hbm_color),
                (FALSE, 2, 3, 0)
            );
            check_bitmap(ii.hbm_mask, (4, 12), 1, false);
            let planes = read::<24>(ii.hbm_mask);
            let rows: Vec<_> = planes.chunks_exact(2).map(|row| row[0]).collect();
            assert_eq!(
                rows,
                [0xf0, 0xf0, 0xf0, 0, 0, 0, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30]
            );
            assert_eq!(gdi::DeleteObject(ii.hbm_mask), TRUE);
            assert_eq!(DestroyCursor(copy), TRUE);
        }
    }

    #[test]
    fn stock_image_reload_rasterizes_at_the_requested_size_and_keeps_shared_source() {
        unsafe {
            let id = 32514usize as *const u16;
            let src = LoadImageW(std::ptr::null_mut(), id, IMAGE_ICON, 4, 4, LR_SHARED);
            assert_ne!(src, 0);
            let expected = LoadImageW(std::ptr::null_mut(), id, IMAGE_ICON, 32, 32, 0);
            let stretched = CopyImage(src, IMAGE_ICON, 32, 32, 0);
            let private_src = LoadImageW(std::ptr::null_mut(), id, IMAGE_ICON, 4, 4, 0);
            let private = CopyImage(
                private_src,
                IMAGE_ICON,
                32,
                32,
                LR_COPYFROMRESOURCE | LR_COPYDELETEORG,
            );
            assert!(same_icon_data(private, stretched));
            assert_eq!(DestroyIcon(private), TRUE);
            let reloaded = CopyImage(
                src,
                IMAGE_ICON,
                32,
                32,
                LR_COPYFROMRESOURCE | LR_COPYDELETEORG,
            );
            assert_ne!(reloaded, 0);
            assert_ne!(reloaded, expected);
            assert!(same_icon_data(expected, reloaded));
            assert!(!same_icon_data(stretched, reloaded));
            assert_eq!(icon_dimensions(src), Some((4, 4)));
            let mut ii = std::mem::MaybeUninit::<ICONINFO>::uninit();
            assert_eq!(GetIconInfo(reloaded, ii.as_mut_ptr()), TRUE);
            let ii = ii.assume_init();
            assert_eq!((ii.f_icon, ii.x_hotspot, ii.y_hotspot), (TRUE, 16, 16));
            check_bitmap(ii.hbm_mask, (32, 32), 1, false);
            check_bitmap(ii.hbm_color, (32, 32), 32, false);
            assert_eq!(gdi::DeleteObject(ii.hbm_color), TRUE);
            assert_eq!(gdi::DeleteObject(ii.hbm_mask), TRUE);
            for h in [expected, stretched, reloaded] {
                assert_eq!(DestroyIcon(h), TRUE);
            }
        }
    }
    #[test]
    fn shared_pe_resource_reload_selects_a_new_frame_instead_of_stretching() {
        let pe = super::super::tests::build_test_pe_with_icons();
        unsafe {
            let src = LoadImageW(
                pe.as_ptr() as HINSTANCE,
                101usize as *const u16,
                IMAGE_ICON,
                16,
                16,
                LR_SHARED,
            );
            assert_ne!(src, 0);
            let private = CopyImage(src, IMAGE_ICON, 32, 32, 0);
            let selected = CopyImage(src, IMAGE_ICON, 32, 32, LR_COPYFROMRESOURCE);
            let first = CopyImage(src, IMAGE_ICON, 0, 0, LR_COPYFROMRESOURCE);
            // The fixture uses distinct solid colors for #1 (16px), #2 (32px).
            assert_eq!(icon_dimensions(private), Some((32, 32)));
            assert_eq!(
                &icon_frame(private).unwrap().2[..4],
                &[0x11, 0x22, 0x33, 0xff]
            );
            assert_eq!(icon_dimensions(selected), Some((32, 32)));
            assert_eq!(
                &icon_frame(selected).unwrap().2[..4],
                &[0xaa, 0xbb, 0xcc, 0xff]
            );
            assert_eq!(icon_dimensions(first), Some((16, 16)));
            assert!(same_icon_data(src, first));
            for h in [private, selected, first] {
                assert_eq!(DestroyIcon(h), TRUE);
            }
            // Remove this fixture's non-loader mapping before its Vec drops.
            shared_pe_resources()
                .lock()
                .unwrap()
                .retain(|_, h| *h != src);
            icons().lock().unwrap().remove(&src);
        }
    }

    #[test]
    fn monochrome_color_icon_honors_source_alpha_and_ignores_legacy_and_mask() {
        unsafe {
            let mask = [0xf0u8, 0];
            let pixels = [0xff000000u32, 0xffffffff, 0x7fffffff, 0x80ffffff];
            let icon = CreateIcon(
                std::ptr::null_mut(),
                4,
                1,
                1,
                32,
                mask.as_ptr(),
                pixels.as_ptr().cast(),
            );
            assert_ne!(icon, 0);
            let mono = CopyImage(icon, IMAGE_ICON, 0, 0, LR_COPYRETURNORG | LR_MONOCHROME);
            assert_ne!(mono, 0);
            assert_ne!(mono, icon);
            let mut info = std::mem::zeroed::<ICONINFO>();
            assert_eq!(GetIconInfo(mono, &mut info), TRUE);
            assert_eq!((info.f_icon, info.hbm_color), (TRUE, 0));
            check_bitmap(info.hbm_mask, (4, 2), 1, false);
            assert_eq!(read::<4>(info.hbm_mask), [0x20, 0, 0x50, 0]);
            assert_eq!(gdi::DeleteObject(info.hbm_mask), TRUE);
            assert_eq!(GetIconInfo(icon, &mut info), TRUE);
            assert_eq!(read::<2>(info.hbm_mask), mask);
            assert_eq!(
                read::<16>(info.hbm_color),
                pixels.map(u32::to_le_bytes).as_flattened()
            );
            assert_eq!(gdi::DeleteObject(info.hbm_mask), TRUE);
            assert_eq!(gdi::DeleteObject(info.hbm_color), TRUE);
            assert_eq!(DestroyIcon(icon), TRUE);
            assert_eq!(DestroyIcon(mono), TRUE);

            // The sole stock frame is color, so COPYFROMRESOURCE must
            // still produce a monochrome icon after reloading the frame.
            let source = LoadImageW(
                std::ptr::null_mut(),
                32514usize as *const u16,
                IMAGE_ICON,
                4,
                4,
                LR_SHARED,
            );
            let mono = CopyImage(
                source,
                IMAGE_ICON,
                16,
                8,
                LR_COPYFROMRESOURCE | LR_MONOCHROME,
            );
            assert_ne!(mono, 0);
            assert_eq!(GetIconInfo(mono, &mut info), TRUE);
            assert_eq!((info.f_icon, info.hbm_color), (TRUE, 0));
            check_bitmap(info.hbm_mask, (16, 16), 1, false);
            assert_eq!(gdi::DeleteObject(info.hbm_mask), TRUE);
            assert_eq!(DestroyIcon(mono), TRUE);
            assert_eq!(icon_dimensions(source), Some((4, 4)));
        }
    }

    #[test]
    fn legacy_color_cursor_preserves_inversion_in_private_and_system_copies() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mask = [0xc0u8, 0];
            let pixels = [0u32, 0xffffff, 0, 0xffffff];
            let src = ICONINFO {
                f_icon: FALSE,
                x_hotspot: 1,
                y_hotspot: 0,
                hbm_mask: gdi::CreateBitmap(4, 1, 1, 1, mask.as_ptr()),
                hbm_color: gdi::CreateBitmap(4, 1, 1, 32, pixels.as_ptr().cast()),
            };
            let cursor = CreateIconIndirect(&src);
            assert_ne!(cursor, 0);
            assert_eq!(gdi::DeleteObject(src.hbm_mask), TRUE);
            assert_eq!(gdi::DeleteObject(src.hbm_color), TRUE);
            let private = CopyImage(cursor, IMAGE_CURSOR, 0, 0, LR_MONOCHROME);
            assert_ne!(private, 0);
            let id = 32649; // OCR_HAND
            let shared = LoadCursorW(std::ptr::null_mut(), id as *const u16);
            let original = icon_frame(shared).unwrap();
            assert_eq!(SetSystemCursor(cursor, id), TRUE);
            let reloaded = CopyImage(
                shared,
                IMAGE_CURSOR,
                4,
                1,
                LR_COPYFROMRESOURCE | LR_MONOCHROME,
            );
            stock_cursor::reset();
            assert_eq!(icon_frame(shared).unwrap(), original);
            for handle in [private, reloaded] {
                let mut info = std::mem::zeroed::<ICONINFO>();
                assert_eq!(GetIconInfo(handle, &mut info), TRUE);
                assert_eq!((info.f_icon, info.hbm_color), (FALSE, 0));
                assert_eq!((info.x_hotspot, info.y_hotspot), (1, 0));
                // transparent, invert, black, white
                assert_eq!(read::<4>(info.hbm_mask), [0xc0, 0, 0x50, 0]);
                assert_eq!(gdi::DeleteObject(info.hbm_mask), TRUE);
                assert_eq!(DestroyCursor(handle), TRUE);
            }
        }
    }

    #[test]
    fn system_cursor_refresh_honors_monochrome_and_shared_ownership() {
        unsafe {
            let arrow = LoadCursorW(std::ptr::null_mut(), 32512usize as *const u16);
            assert_ne!(arrow, 0);
            let copy = CopyImage(
                arrow,
                IMAGE_CURSOR,
                16,
                16,
                LR_COPYFROMRESOURCE | LR_MONOCHROME | LR_COPYDELETEORG,
            );
            assert_ne!(copy, 0);
            assert_ne!(copy, arrow);
            assert!(icon_dimensions(arrow).is_some());
            let mut info = std::mem::MaybeUninit::<ICONINFO>::uninit();
            assert_eq!(GetIconInfo(copy, info.as_mut_ptr()), TRUE);
            let info = info.assume_init();
            assert_eq!((info.f_icon, info.hbm_color), (FALSE, 0));
            check_bitmap(info.hbm_mask, (16, 32), 1, false);
            assert_eq!(gdi::DeleteObject(info.hbm_mask), TRUE);
            assert_eq!(DestroyCursor(copy), TRUE);
        }
    }

    #[test]
    fn resource_selector_prefers_matching_depth_and_handles_an_empty_group() {
        let entries = [1, 32].map(|bpp| GrpIconDirEntry {
            width: 16,
            height: 16,
            bpp,
            icon_id: bpp,
        });
        for icon in [false, true] {
            assert!(choose_entry(&[], icon, 16, 16, false).is_none());
            assert_eq!(
                choose_entry(&entries, icon, 16, 16, true).unwrap().icon_id,
                1
            );
            assert_eq!(
                choose_entry(&entries, icon, 16, 16, false).unwrap().icon_id,
                32
            );
            assert_eq!(
                choose_entry(&entries, icon, 0, 0, false).unwrap().icon_id,
                1
            );
        }
    }
}
