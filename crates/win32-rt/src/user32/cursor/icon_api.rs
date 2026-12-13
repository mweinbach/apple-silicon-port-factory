//! Icon selection and resource APIs adapted from Wine 12.0-rc2
//! dlls/user32/cursoricon.c, include/winuser.h. LGPL-2.1-or-later.
//! Copyright 1995 Alexandre Julliard, 1996 Martin Von Loewis,
//! 1997 Alex Korobka, 1998 Turchanov Sergey, 2007 Henri Verbeet,
//! 2009 Vincent Povirk for CodeWeavers and 2016 Dmitry Timoshkov.

use super::*;
use crate::kernel32::memory::{inaccessible, read_guest_io_bytes};

#[derive(Clone, Debug)]
pub(super) struct Origin {
    pub(super) module: String,
    pub(super) resource: IconResId,
}

impl Origin {
    pub(super) fn stock(id: u16) -> Self {
        Self {
            module: format!(r"{}\user32.dll", crate::kernel32::sysinfo::SYSTEM_DIR),
            resource: IconResId::Int(id),
        }
    }

    pub(super) fn new(module: usize, resource: &IconResId) -> Self {
        let module = crate::try_loader()
            .and_then(|loader| loader.module_path(Some(module)))
            .unwrap_or_default();
        Self {
            module,
            resource: resource.clone(),
        }
    }
}

unsafe fn read_resource(src: *const u8, count: usize) -> Option<Vec<u8>> {
    // The decoder accepts at most a 4096x4096 image. Even a 32-bpp DIB at
    // that size, including mask, fits in this budget. Bound copies of padding.
    if src.is_null()
        || count == 0
        || count > 80 * 1024 * 1024
        || inaccessible(src as usize, count, false).is_some()
        || crate::heap::size(src.cast_mut().cast()).is_some_and(|len| count > len)
    {
        return None;
    }
    let mut result = vec![0; count];
    read_guest_io_bytes(src, &mut result).ok()?;
    Some(result)
}

pub unsafe extern "win64" fn LookupIconIdFromDirectory(directory: *const u8, icon: BOOL) -> i32 {
    LookupIconIdFromDirectoryEx(directory, icon, 0, 0, u32::from(icon == FALSE))
}

pub unsafe extern "win64" fn LookupIconIdFromDirectoryEx(
    directory: *const u8,
    icon: BOOL,
    width: i32,
    height: i32,
    flags: u32,
) -> i32 {
    // NEWHEADER is packed. The following RESDIR entries are 14 bytes
    // each (the last field is a resource ID, not an ICO file offset).
    let Some(header) = read_resource(directory, 6) else {
        return 0;
    };
    let count = u16::from_le_bytes([header[4], header[5]]) as usize;
    if header[0..2] != [0, 0] || header[2] & 3 == 0 || count == 0 {
        return 0;
    }
    let Some(bytes) = read_resource(directory, 6 + count * 14) else {
        return 0;
    };
    let metric = if icon != FALSE { 11 } else { 13 };
    let width = if width != 0 {
        width
    } else {
        super::super::misc::GetSystemMetrics(metric)
    };
    let height = if height != 0 {
        height
    } else {
        super::super::misc::GetSystemMetrics(metric + 1)
    };
    let depth = if flags & 1 != 0 { 1u16 } else { 32u16 };
    let entries = bytes[6..].chunks_exact(14).map(|entry| {
        let (w, h) = if icon != FALSE {
            if entry[0] == 0 && entry[1] == 0 {
                (256, 256)
            } else {
                (entry[0] as i32, entry[1] as i32)
            }
        } else {
            let w = u16::from_le_bytes([entry[0], entry[1]]) as i32;
            let h = u16::from_le_bytes([entry[2], entry[3]]) as i32;
            (w, if h == 2 * w { w } else { h })
        };
        let bits = u16::from_le_bytes([entry[6], entry[7]]);
        let id = u16::from_le_bytes([entry[12], entry[13]]) as i32;
        (w, h, bits, id)
    });
    select_entry(entries, icon != FALSE, width, height, depth)
}

/// Resource IDs and file indices share the same size and depth selection.
pub(super) fn select_entry(
    entries: impl Iterator<Item = (i32, i32, u16, i32)> + Clone,
    icon: bool,
    width: i32,
    height: i32,
    depth: u16,
) -> i32 {
    if icon {
        // Match the first best pair of axis differences, then choose the
        // closest color depth among entries with exactly those differences.
        let diff = |w: i32, h: i32| (width.abs_diff(w), height.abs_diff(h));
        let (x, y) = entries
            .clone()
            .map(|(w, h, _, _)| diff(w, h))
            .min_by_key(|&(x, y)| u64::from(x) + u64::from(y))
            .unwrap();
        return entries
            .filter(|&(w, h, _, _)| diff(w, h) == (x, y))
            .min_by_key(|&(_, _, bits, _)| depth.abs_diff(bits))
            .map_or(0, |e| e.3);
    }
    // LookupIconIdFromDirectoryEx passes LR_DEFAULTSIZE to the cursor
    // selector, which prefers higher bit depth when sizes are equal.
    for larger in [false, true] {
        let mut best = None;
        let mut bounds = if larger { (255, 255, 0) } else { (0, 0, 0) };
        for (w, h, bits, id) in entries.clone() {
            if if larger {
                w > bounds.0 || h > bounds.1
            } else {
                w > width || h > height || w < bounds.0 || h < bounds.1
            } {
                continue;
            }
            if (w, h) == (bounds.0, bounds.1) && bits <= bounds.2 {
                continue;
            }
            best = Some(id);
            bounds = (w, h, bits);
        }
        if let Some(id) = best {
            return id;
        }
    }
    entries.into_iter().next().map_or(0, |e| e.3)
}

pub unsafe extern "win64" fn CreateIconFromResource(
    bits: *const u8,
    size: u32,
    icon: BOOL,
    version: u32,
) -> usize {
    CreateIconFromResourceEx(bits, size, icon, version, 0, 0, LR_DEFAULTSIZE | LR_SHARED)
}

pub(super) unsafe fn from_resource(
    bits: *const u8,
    size: u32,
    icon: BOOL,
    version: u32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> usize {
    if version == 0x0002_0000 || !(0..=1024).contains(&cx) || !(0..=1024).contains(&cy) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let Some(bytes) = read_resource(bits, size as usize) else {
        set_error(e::INVALID_PARAMETER);
        return 0;
    };
    if bytes.starts_with(b"RIFF") {
        log::warn!("CreateIconFromResourceEx: animated resources are unsupported");
        set_error(crate::types::err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let is_icon = icon != FALSE;
    let (image, hotspot) = if is_icon {
        (&bytes[..], None)
    } else if let Some((pos, payload)) = bytes.split_at_checked(4) {
        let x = u16::from_le_bytes([pos[0], pos[1]]) as u32;
        let y = u16::from_le_bytes([pos[2], pos[3]]) as u32;
        (payload, Some((x, y)))
    } else {
        set_error(e::INVALID_PARAMETER);
        return 0;
    };
    let default = if flags & LR_DEFAULTSIZE != 0 { 32 } else { 0 };
    let want_w = if cx > 0 { cx as u32 } else { default };
    let want_h = if cy > 0 { cy as u32 } else { default };
    let shared = flags & LR_SHARED != 0;
    let Some(mut data) = decode_icon_resource_bytes(image, is_icon, want_w, want_h, 32, shared)
    else {
        set_error(1812); // ERROR_RESOURCE_DATA_NOT_FOUND
        return 0;
    };
    if let Some((x, y)) = hotspot {
        data.x_hotspot = x;
        data.y_hotspot = y;
    }
    let w = if want_w != 0 { want_w } else { data.width };
    let h = if want_h != 0 { want_h } else { data.height };
    resize_icon_data(&mut data, w, h);
    install_image(data)
}

pub unsafe extern "win64" fn GetIconInfoExA(handle: usize, out: *mut u8) -> BOOL {
    icon_info_ex(handle, out, false)
}

pub unsafe extern "win64" fn GetIconInfoExW(handle: usize, out: *mut u8) -> BOOL {
    icon_info_ex(handle, out, true)
}

unsafe fn icon_info_ex(handle: usize, out: *mut u8, wide: bool) -> BOOL {
    // Both Win64 variants begin with the same naturally aligned header.
    // The first string starts at byte 34, immediately after the WORD ID.
    let size = if wide { 1080 } else { 560 };
    if out.is_null()
        || inaccessible(out as usize, 4, false).is_some()
        || out.cast::<u32>().read_unaligned() as usize != size
        || inaccessible(out as usize, size, true).is_some()
        || crate::heap::size(out.cast()).is_some_and(|allocated| allocated < size)
    {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut info = std::mem::MaybeUninit::<ICONINFO>::uninit();
    if GetIconInfo(handle, info.as_mut_ptr()) == FALSE {
        return FALSE;
    }
    let info = info.assume_init();
    let origin = icons()
        .lock()
        .unwrap()
        .get(&handle)
        .and_then(|data| data.origin.clone());
    let (module, id, name) = match origin {
        Some(Origin {
            module,
            resource: IconResId::Int(id),
        }) => (module, id, String::new()),
        Some(Origin {
            module,
            resource: IconResId::Str(name),
        }) => (module, 0, name),
        None if (SYSTEM_ICON_BASE..SYSTEM_ICON_BASE + 0x8000).contains(&handle) => (
            format!(r"{}\user32.dll", crate::kernel32::sysinfo::SYSTEM_DIR),
            (handle - SYSTEM_ICON_BASE) as u16,
            String::new(),
        ),
        None if (SYSTEM_BASE..SYSTEM_BASE + 0x10000).contains(&handle) => (
            format!(r"{}\user32.dll", crate::kernel32::sysinfo::SYSTEM_DIR),
            (handle - SYSTEM_BASE) as u16,
            String::new(),
        ),
        None => (String::new(), 0, String::new()),
    };
    out.add(4).cast::<BOOL>().write_unaligned(info.f_icon);
    out.add(8).cast::<u32>().write_unaligned(info.x_hotspot);
    out.add(12).cast::<u32>().write_unaligned(info.y_hotspot);
    out.add(16).cast::<usize>().write_unaligned(info.hbm_mask);
    out.add(24).cast::<usize>().write_unaligned(info.hbm_color);
    out.add(32).cast::<u16>().write_unaligned(id);
    for (i, text) in [module, name].iter().enumerate() {
        if wide {
            crate::strings::write_wide_trunc(text, out.add(34 + i * 520).cast(), 260);
        } else {
            let units: Vec<_> = text.encode_utf16().take(259).collect();
            let (bytes, _) =
                crate::kernel32::string::wide_to_mb(0, 0, &units, None).unwrap_or_default();
            let dst = out.add(34 + i * 260);
            let len = bytes.len().min(259);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, len);
            dst.add(len).write(0);
        }
    }
    TRUE
}

pub(super) fn install_image(data: IconData) -> usize {
    let handle = NEXT_ICON.fetch_add(4, Ordering::Relaxed);
    install_at(handle, data);
    handle
}

pub(super) fn install_at(handle: usize, data: IconData) {
    if !data.f_icon {
        let shape = shape_from_icon_data(&data);
        cursors().lock().unwrap().insert(handle, Cursor { shape });
    }
    icons().lock().unwrap().insert(handle, data);
}

pub(super) unsafe fn bitmap_dims(bitmap: usize) -> Option<(usize, usize, u16)> {
    use crate::misc::gdi32::{GetObjectType, GetObjectW};
    let mut bm = [0u8; 32];
    if GetObjectType(bitmap) != 7 || GetObjectW(bitmap, 32, bm.as_mut_ptr()) != 32 {
        return None;
    }
    let w = i32::from_le_bytes(bm[4..8].try_into().unwrap());
    let h = i32::from_le_bytes(bm[8..12].try_into().unwrap());
    let depth = u16::from_le_bytes(bm[18..20].try_into().unwrap());
    if !(1..=4096).contains(&w) || !(1..=8192).contains(&h) {
        return None;
    }
    Some((w as usize, h as usize, depth))
}

unsafe fn copy_bitmap(bitmap: usize, size: usize) -> Option<Vec<u8>> {
    let mut data = vec![0; size];
    let result = crate::misc::gdi32::GetBitmapBits(bitmap, size as i32, data.as_mut_ptr());
    (result == size as i32).then_some(data)
}

pub(super) unsafe fn from_bitmaps(info: &ICONINFO) -> Option<usize> {
    decode_bitmaps(info).map(install_image)
}

pub(super) unsafe fn decode_bitmaps(info: &ICONINFO) -> Option<IconData> {
    let (mw, mh, mask_depth) = bitmap_dims(info.hbm_mask)?;
    if mask_depth != 1 {
        return None;
    }
    let mask_stride = mw.div_ceil(16) * 2;
    let mut mask = copy_bitmap(info.hbm_mask, mask_stride * mh)?;
    let (w, h, depth, mut bgra, mono) = if info.hbm_color == 0 {
        // Monochrome ICONINFO stores the AND plane above the XOR plane.
        if mh % 2 != 0 {
            return None;
        }
        let h = mh / 2;
        let xor = mask.split_off(h * mask_stride);
        let color = decode_monochrome_cursor_bgra(mw, h, &mask, &xor);
        (mw, h, 1, color, Some(xor))
    } else {
        let (w, h, depth) = bitmap_dims(info.hbm_color)?;
        if h > 4096 {
            return None;
        }
        if mw != w || mh != h {
            mask = scale_plane(&mask, mw, mh, w, h);
        }
        let color = if depth == 32 {
            copy_bitmap(info.hbm_color, w * h * 4)?
        } else {
            let (cw, ch, _, color) = crate::misc::gdi32::copy_bitmap_bgra_opaque(info.hbm_color)?;
            if (cw as usize, ch as usize) != (w, h) {
                return None;
            }
            color
        };
        (w, h, depth, color, None)
    };
    let alpha = depth == 32 && bgra.chunks_exact(4).any(|p| p[3] != 0);
    if !alpha && mono.is_none() {
        // Legacy XOR colors use the mask for native cursor opacity, while
        // GDI consumes the original BGR and the separate binary mask.
        let stride = w.div_ceil(16) * 2;
        for (index, pixel) in bgra.chunks_exact_mut(4).enumerate() {
            let x = index % w;
            let mask_byte = mask[(index / w) * stride + x / 8];
            pixel[3] = if mask_byte & (0x80 >> (x % 8)) == 0 {
                255
            } else {
                0
            };
        }
    }
    let is_icon = info.f_icon != FALSE;
    Some(IconData {
        origin: None,
        alpha,
        mono_xor: mono,
        f_icon: is_icon,
        x_hotspot: if is_icon {
            w as u32 / 2
        } else {
            info.x_hotspot
        },
        y_hotspot: if is_icon {
            h as u32 / 2
        } else {
            info.y_hotspot
        },
        width: w as u32,
        height: h as u32,
        bpp: depth,
        is_png: false,
        raw_data: Vec::new(),
        bgra_pixels: bgra,
        and_mask: mask,
        shared: false,
    })
}

pub(super) fn scale_plane(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let src_stride = sw.div_ceil(16) * 2;
    let dst_stride = dw.div_ceil(16) * 2;
    let mut out = vec![0; dh * dst_stride];
    for dy in 0..dh {
        let sy = dy * sh / dh;
        for dx in 0..dw {
            let sx = dx * sw / dw;
            if src[sy * src_stride + sx / 8] & (0x80 >> (sx % 8)) != 0 {
                out[dy * dst_stride + dx / 8] |= 0x80 >> (dx % 8);
            }
        }
    }
    out
}

pub(super) unsafe fn from_planes(
    w: i32,
    h: i32,
    planes: u8,
    depth: u8,
    and: *const u8,
    xor: *const u8,
) -> Option<usize> {
    use crate::misc::gdi32::{CreateBitmap, DeleteObject};
    if !(1..=4096).contains(&w)
        || !(1..=4096).contains(&h)
        || planes != 1
        || !matches!(depth, 1 | 8 | 16 | 24 | 32)
    {
        return None;
    }
    let plane_size = |bits: u8| (w as usize * bits as usize).div_ceil(16) * 2 * h as usize;
    let mut mask = read_resource(and, plane_size(1))?;
    let color = read_resource(xor, plane_size(depth))?;
    let hbm_color = if depth == 1 {
        mask.extend_from_slice(&color);
        0
    } else {
        let bitmap = CreateBitmap(w, h, 1, u32::from(depth), color.as_ptr());
        if bitmap == 0 {
            return None;
        }
        bitmap
    };
    let hbm_mask = CreateBitmap(w, if depth == 1 { 2 * h } else { h }, 1, 1, mask.as_ptr());
    let result = if hbm_mask != 0 {
        let info = ICONINFO {
            f_icon: TRUE,
            x_hotspot: w as u32 / 2,
            y_hotspot: h as u32 / 2,
            hbm_mask,
            hbm_color,
        };
        let icon = from_bitmaps(&info);
        DeleteObject(hbm_mask);
        icon
    } else {
        None
    };
    if hbm_color != 0 {
        DeleteObject(hbm_color);
    }
    result
}

pub(super) unsafe fn load_bitmap(
    inst: usize,
    name: *const u16,
    ansi: bool,
    cx: i32,
    cy: i32,
    flags: u32,
) -> usize {
    if cx < 0 || cy < 0 || flags & 1 != 0 {
        set_error(crate::types::err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let bitmap = if flags & 0x10 != 0 {
        image_file::load_bmp(name.cast(), ansi)
    } else {
        load_bitmap_impl(inst, name, ansi)
    };
    if bitmap == 0 || (cx == 0 && cy == 0) {
        return bitmap;
    }
    let Some((w, h, _)) = bitmap_dims(bitmap) else {
        crate::misc::gdi32::DeleteObject(bitmap);
        return 0;
    };
    let target = (
        if cx == 0 { w } else { cx as usize },
        if cy == 0 { h } else { cy as usize },
    );
    if target == (w, h) {
        return bitmap;
    }
    let result = if target.0 <= 4096 && target.1 <= 4096 {
        if let Some(src) = copy_bitmap(bitmap, w * h * 4) {
            let mut pixels = vec![0; target.0 * target.1 * 4];
            for y in 0..target.1 {
                for x in 0..target.0 {
                    let input = ((y * h / target.1) * w + x * w / target.0) * 4;
                    let output = (y * target.0 + x) * 4;
                    pixels[output..output + 4].copy_from_slice(&src[input..input + 4]);
                }
            }
            create_icon_color_dib(target.0 as u32, target.1 as u32, &pixels)
        } else {
            0
        }
    } else {
        0
    };
    crate::misc::gdi32::DeleteObject(bitmap);
    result
}
