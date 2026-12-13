//! Image-list cell conversion based on Wine 12.0-rc2 dlls/comctl32/imagelist.c
//! (ImageList_Add, ImageList_AddMasked, add_dib_bits and ImageList_SetColorTable).
//! Copyright 1998 Eric Kohl, 2000 Jason Mawdsley, 2001 and 2004 Michael Stefaniuc,
//! 2001 Charles Loep, 2002 Dimitrie O. Paun, 2009 Owen Rudge. LGPL-2.1-or-later.

use super::drawing::pixels;
use super::image_stream::{bpp, default_table, nearest, ImageStorage, MAX_PIXELS};
use crate::misc::gdi32;
use crate::strings::{le_u16, le_u32};
use crate::types::FALSE;

const ILC_MASK: u32 = 1;
const CLR_DEFAULT: u32 = 0xff00_0000;
type Bgra = [u8; 4];

pub(in crate::misc) fn valid_size(cx: i32, cy: i32, count: usize) -> bool {
    cx > 0
        && cy > 0
        && count <= 65_536
        && (cx as usize)
            .checked_mul(cy as usize)
            .and_then(|pixels| pixels.checked_mul(count.max(1)))
            .is_some_and(|pixels| pixels <= MAX_PIXELS)
}

pub(in crate::misc) unsafe fn dimensions(hbm: usize) -> Option<(i32, i32, u16)> {
    let mut info = [0u8; 32];
    if gdi32::GetObjectType(hbm) != 7 || gdi32::GetObjectW(hbm, 32, info.as_mut_ptr()) != 32 {
        return None;
    }
    let width = le_u32(&info, 4)? as i32;
    let height = le_u32(&info, 8)? as i32;
    valid_size(width, height, 1).then_some((width, height, le_u16(&info, 18)?))
}

// A top-down BGRA snapshot avoids selecting a caller's bitmap out of an
// existing DC. It also lets every tile in a strip observe the same source.
pub(in crate::misc) struct Raster {
    pub width: i32,
    pub height: i32,
    depth: u16,
    data: Vec<Bgra>,
}

impl Raster {
    fn header(&self) -> [u32; 10] {
        [
            40,
            self.width as u32,
            (-self.height) as u32,
            0x0020_0001,
            0,
            0,
            0,
            0,
            0,
            0,
        ]
    }

    pub(in crate::misc) unsafe fn read(bitmap: usize) -> Option<Self> {
        let (width, height, depth) = dimensions(bitmap)?;
        let mut raster = Self {
            width,
            height,
            depth,
            data: Vec::new(),
        };
        let len = width as usize * height as usize;
        raster.data.try_reserve_exact(len).ok()?;
        raster.data.resize(len, [0; 4]);
        let mut header = raster.header();
        let read = gdi32::GetDIBits(
            0,
            bitmap,
            0,
            height as u32,
            raster.data.as_mut_ptr().cast(),
            header.as_mut_ptr().cast(),
            0,
        );
        (read == height).then_some(raster)
    }

    pub(in crate::misc) unsafe fn apply_key(&mut self, bitmap: usize, color: u32) -> Option<Self> {
        let key = if color == CLR_DEFAULT {
            self.data[0]
        } else {
            [(color >> 16) as u8, (color >> 8) as u8, color as u8, 0]
        };
        let mut mask = Vec::new();
        mask.try_reserve_exact(self.data.len()).ok()?;
        for pixel in &mut self.data {
            let transparent = pixel[..3] == key[..3];
            mask.push(if transparent {
                [255; 4]
            } else {
                [0, 0, 0, 255]
            });
            if transparent {
                *pixel = [0; 4];
            }
        }
        // Windows modifies the caller's non-paletted bitmap in place.
        if self.depth > 8
            && gdi32::SetDIBits(
                0,
                bitmap,
                0,
                self.height as u32,
                self.data.as_ptr().cast(),
                self.header().as_ptr().cast(),
                0,
            ) != self.height
        {
            return None;
        }
        Some(Self {
            width: self.width,
            height: self.height,
            depth: 1,
            data: mask,
        })
    }

    fn at(&self, x: usize, y: usize) -> Bgra {
        if x >= self.width as usize || y >= self.height as usize {
            return [0; 4];
        }
        self.data[y * self.width as usize + x]
    }

    pub(in crate::misc) fn resize(self, width: i32, height: i32) -> Option<Self> {
        if (width, height) == (self.width, self.height) {
            return Some(self);
        }
        if !valid_size(width, height, 1) {
            return None;
        }
        let mut data = Vec::new();
        data.try_reserve_exact(width as usize * height as usize)
            .ok()?;
        for y in 0..height as usize {
            let row = y * self.height as usize / height as usize;
            for x in 0..width as usize {
                data.push(self.at(x * self.width as usize / width as usize, row));
            }
        }
        Some(Self {
            width,
            height,
            depth: self.depth,
            data,
        })
    }

    pub(in crate::misc) unsafe fn cell(
        &self,
        index: usize,
        mask: Option<&Self>,
        size: (i32, i32),
        flags: u32,
        palette: &[Bgra],
    ) -> Option<(usize, usize)> {
        let (cx, cy) = size;
        let len = cx as usize * cy as usize;
        let mut color = Vec::new();
        let mut mono = Vec::new();
        color.try_reserve_exact(len).ok()?;
        if flags & ILC_MASK != 0 {
            mono.try_reserve_exact(len).ok()?;
        }
        let mut alpha = false;
        for y in 0..cy as usize {
            for x in 0..cx as usize {
                let x = x + index * cx as usize;
                let mut pixel = self.at(x, y);
                if self.depth != 32 {
                    pixel[3] = 0;
                }
                alpha |= pixel[3] != 0;
                if !palette.is_empty() {
                    pixel = palette[nearest(palette, pixel)];
                }
                color.push(pixel);
                if flags & ILC_MASK != 0 {
                    let hidden = mask.is_some_and(|m| m.at(x, y)[0] >= 128);
                    mono.push(if hidden { [255; 4] } else { [0, 0, 0, 255] });
                }
            }
        }
        for (pixel, bit) in color.iter_mut().zip(mono.iter_mut()) {
            if alpha && flags & 0xfe == 32 {
                if mask.is_some() {
                    *bit = if pixel[3] <= 25 {
                        [255; 4]
                    } else {
                        [0, 0, 0, 255]
                    };
                }
            } else if bit[0] != 0 {
                *pixel = [0; 4];
            }
        }
        let image = make_bitmap(cx, cy, &color)?;
        if mono.is_empty() {
            return Some((image, 0));
        }
        if let Some(bits) = make_bitmap(cx, cy, &mono) {
            return Some((image, bits));
        }
        gdi32::DeleteObject(image);
        None
    }
}

pub(in crate::misc) unsafe fn copy_cell(
    image: usize,
    mask: usize,
    size: (i32, i32),
    flags: u32,
    table: &[Bgra],
) -> Option<(usize, usize)> {
    if image == 0 {
        // A monochrome ICONINFO stores AND above XOR in a single bitmap.
        // As in ImageList_ReplaceIcon, split before resizing so the XOR
        // rows become color and the AND rows govern transparency.
        let mut and = Raster::read(mask)?;
        if and.depth != 1 || and.height % 2 != 0 {
            return None;
        }
        and.height /= 2;
        let count = and.data.len() / 2;
        let mut xor = Raster {
            width: and.width,
            height: and.height,
            depth: 1,
            data: Vec::new(),
        };
        xor.data.try_reserve_exact(count).ok()?;
        xor.data.extend(and.data.drain(count..));
        let image = xor.resize(size.0, size.1)?;
        let mask = if flags & ILC_MASK != 0 {
            Some(and.resize(size.0, size.1)?)
        } else {
            None
        };
        return image.cell(0, mask.as_ref(), size, flags, table);
    }
    let image = Raster::read(image)?.resize(size.0, size.1)?;
    let mask = if flags & ILC_MASK != 0 && mask != 0 {
        Some(Raster::read(mask)?.resize(size.0, size.1)?)
    } else {
        None
    };
    image.cell(0, mask.as_ref(), size, flags, table)
}

pub(in crate::misc) struct Layer {
    pub size: (i32, i32),
    pub cell: Option<(usize, usize)>,
}

// Bounds and offsets must be computed before allocating either destination.
// Negative displacements move the first image, not the second one.
pub(in crate::misc) unsafe fn merge(
    first: Layer,
    second: Layer,
    dx: i32,
    dy: i32,
) -> Option<(i32, i32, usize, usize)> {
    let axis = |a: i32, b: i32, offset: i32| {
        let first = offset.min(0).checked_neg()?;
        let second = offset.max(0);
        let extent = first.checked_add(a)?.max(second.checked_add(b)?);
        Some((extent, first, second))
    };
    let (cx, x1, x2) = axis(first.size.0, second.size.0, dx)?;
    let (cy, y1, y2) = axis(first.size.1, second.size.1, dy)?;
    if !valid_size(cx, cy, 1) {
        return None;
    }
    let count = cx as usize * cy as usize;
    let mut color = Vec::new();
    let mut mono = Vec::new();
    color.try_reserve_exact(count).ok()?;
    mono.try_reserve_exact(count).ok()?;
    color.resize(count, [0; 4]);
    mono.resize(count, [255; 4]);
    for (layer, x0, y0) in [(first, x1, y1), (second, x2, y2)] {
        let Some((image, mask)) = layer.cell else {
            continue;
        };
        let (w, h) = layer.size;
        let source = pixels(image, w, h)?;
        let mask = if mask != 0 {
            Some(pixels(mask, w, h)?)
        } else {
            None
        };
        for (i, pixel) in source.into_iter().enumerate() {
            if mask.as_ref().is_some_and(|m| m[i][0] >= 128) {
                continue;
            }
            let x = x0 as usize + i % w as usize;
            let y = y0 as usize + i / w as usize;
            let dest = y * cx as usize + x;
            color[dest] = pixel;
            mono[dest] = [0, 0, 0, 255];
        }
    }
    let image = make_bitmap(cx, cy, &color)?;
    if let Some(mask) = make_bitmap(cx, cy, &mono) {
        return Some((cx, cy, image, mask));
    }
    gdi32::DeleteObject(image);
    None
}

pub(in crate::misc) unsafe fn make_bitmap(cx: i32, cy: i32, data: &[Bgra]) -> Option<usize> {
    if !valid_size(cx, cy, 1) || data.len() != cx as usize * cy as usize {
        return None;
    }
    let bitmap = gdi32::CreateCompatibleBitmap(0, cx, cy);
    if bitmap == 0 {
        return None;
    }
    let size = (data.len() * 4) as u32;
    if gdi32::SetBitmapBits(bitmap, size, data.as_ptr().cast()) != size as i32 {
        gdi32::DeleteObject(bitmap);
        return None;
    }
    Some(bitmap)
}

// CreateIconIndirect needs a monochrome, WORD-aligned AND mask even when
// the original image list had no mask. A cleared bit means opaque.
pub(in crate::misc) unsafe fn icon_mask(cx: i32, cy: i32, mask: usize) -> Option<usize> {
    if !valid_size(cx, cy, 1) {
        return None;
    }
    let stride = (cx as usize).div_ceil(16) * 2;
    let mut bits = vec![0u8; stride * cy as usize];
    if mask != 0 {
        let source = pixels(mask, cx, cy)?;
        for (i, px) in source.iter().enumerate() {
            if px[0] >= 128 {
                let (x, y) = (i % cx as usize, i / cx as usize);
                bits[y * stride + x / 8] |= 0x80 >> (x & 7);
            }
        }
    }
    let bitmap = gdi32::CreateBitmap(cx, cy, 1, 1, bits.as_ptr());
    (bitmap != 0).then_some(bitmap)
}

pub(in crate::misc) fn palette(storage: &ImageStorage, flags: u32) -> Vec<Bgra> {
    let depth = bpp(flags).unwrap_or(0);
    if !storage.palette.is_empty() && matches!(depth, 4 | 8) && storage.palette.len() == 1 << depth
    {
        return storage.palette.clone();
    }
    default_table(depth)
}

pub(in crate::misc) unsafe fn set_table(
    old: &[Bgra],
    bitmaps: impl Iterator<Item = usize>,
    size: (i32, i32),
    start: i32,
    len: i32,
    table: *const u32,
) -> Option<(Vec<Bgra>, u32)> {
    let first = usize::try_from(start).ok()?;
    let count = usize::try_from(len)
        .ok()?
        .min(old.len().checked_sub(first)?);
    if count == 0
        || table.is_null()
        || crate::kernel32::memory::IsBadReadPtr(table.cast(), count * 4) != FALSE
    {
        return None;
    }
    let mut new = old.to_vec();
    for i in 0..count {
        new[first + i] = table.add(i).read_unaligned().to_le_bytes();
    }
    // Native cells have 32-bit backing. Recolor each indexed pixel at the
    // same time as changing the table used for later adds and serialization.
    let mut cells = Vec::new();
    for bitmap in bitmaps {
        let mut data = pixels(bitmap, size.0, size.1)?;
        for px in &mut data {
            let i = nearest(old, *px);
            *px = new[i];
        }
        cells.push((bitmap, data));
    }
    for (bitmap, data) in cells {
        let bytes = (data.len() * 4) as u32;
        if gdi32::SetBitmapBits(bitmap, bytes, data.as_ptr().cast()) != bytes as i32 {
            return None;
        }
    }
    Some((new, count as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::comctl32_v6 as v6;
    use crate::types::{NULL, TRUE};
    use crate::user32::{cursor, POINT};
    use std::ffi::c_void;

    unsafe fn cell(list: *mut c_void, index: i32) -> Vec<Bgra> {
        let mut info = v6::ImageInfo::default();
        assert_eq!(v6::ImageList_GetImageInfo(list, index, &mut info), TRUE);
        pixels(
            info.hbm_image,
            info.rc_image.width(),
            info.rc_image.height(),
        )
        .unwrap()
    }

    #[test]
    fn image_list_rejects_inaccessible_descriptors_and_outputs_before_mutation() {
        unsafe {
            let list = v6::ImageList_Create(2, 1, 32, 1, 1);
            assert_eq!(v6::ImageList_SetImageCount(list, 1), TRUE);
            let bad = usize::MAX as *mut c_void;
            let mut cx = -1;
            assert_eq!(v6::ImageList_GetIconSize(list, &mut cx, bad.cast()), FALSE);
            assert_eq!(cx, -1);
            assert_eq!(v6::ImageList_GetImageInfo(list, 0, bad.cast()), FALSE);
            assert_eq!(v6::ImageList_GetImageRect(list, 0, bad.cast()), FALSE);
            assert_eq!(v6::ImageList_DrawIndirect(bad.cast()), FALSE);
            assert_eq!(v6::ImageList_SetIconSize(list, i32::MAX, 1), FALSE);
            assert_eq!(v6::ImageList_GetImageCount(list), 1);
            let mut packed = [0u8; 9];
            let px = packed.as_mut_ptr().add(1).cast::<i32>();
            let py = px.wrapping_add(1);
            assert_eq!(v6::ImageList_GetIconSize(list, px, py), TRUE);
            assert_eq!((px.read_unaligned(), py.read_unaligned()), (2, 1));
            assert_eq!(v6::ImageList_Destroy(list), TRUE);
        }
    }

    #[test]
    fn copied_swapped_merged_and_dragged_cells_have_independent_pixels() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let red = [0, 0, 255, 255];
            let green = [0, 255, 0, 255];
            let blue = [255, 0, 0, 255];
            let strip = make_bitmap(2, 1, &[red, green]).unwrap();
            let single = make_bitmap(2, 1, &[blue, blue]).unwrap();
            let a = v6::ImageList_Create(1, 1, 32, 0, 1);
            let b = v6::ImageList_Create(2, 1, 32, 0, 1);
            assert_eq!(v6::ImageList_Add(a, strip, 0), 0);
            assert_eq!(v6::ImageList_Add(b, single, 0), 0);
            gdi32::DeleteObject(strip);
            gdi32::DeleteObject(single);
            assert_eq!(v6::ImageList_Copy(b, 0, a, 0, 1), TRUE);
            assert_eq!(cell(a, 0), [blue]);
            assert_eq!(cell(b, 0), [red, red]);
            assert_eq!(v6::ImageList_Copy(b, 0, a, 1, 0), TRUE);
            assert_eq!(cell(b, 0), [green, green]);
            assert_eq!(v6::ImageList_Copy(b, 1, a, 0, 0), FALSE);
            let merged = v6::ImageList_Merge(a, 0, b, 0, -2, 0);
            assert_eq!(cell(merged, 0), [green, green, blue]);
            assert!(v6::ImageList_Merge(a, 0, b, 0, i32::MIN, 0).is_null());
            assert!(v6::ImageList_Merge(a, 0, b, 0, 0, i32::MAX).is_null());
            assert_eq!(v6::ImageList_Destroy(merged), TRUE);
            assert_eq!(v6::ImageList_BeginDrag(a, 0, 7, -8), TRUE);
            assert_eq!(v6::ImageList_BeginDrag(b, 0, 1, 1), FALSE);
            let base = v6::ImageList_GetDragImage(NULL.cast(), NULL.cast());
            assert_ne!(base, a);
            assert_eq!(v6::ImageList_Destroy(a), TRUE);
            assert_eq!(cell(base, 0), [blue]);
            assert_eq!(v6::ImageList_DragMove(34, 12), TRUE);
            assert_eq!(v6::ImageList_SetDragCursorImage(b, 0, 1, 0), TRUE);
            let mut pt = POINT::default();
            let mut hot = POINT::default();
            let combined = v6::ImageList_GetDragImage(&mut pt, &mut hot);
            assert_eq!(cell(combined, 0), [blue, green, green]);
            assert_eq!(pt, POINT { x: 34, y: 12 });
            assert_eq!(hot, POINT { x: 7, y: -8 });
            v6::ImageList_EndDrag();
            assert!(v6::ImageList_GetDragImage(NULL.cast(), NULL.cast()).is_null());
            assert_eq!(v6::ImageList_GetImageCount(combined), 0);
            assert_eq!(v6::ImageList_GetImageCount(base), 0);
            assert_eq!(v6::ImageList_Destroy(b), TRUE);
        }
    }

    #[test]
    fn image_list_get_icon_copies_color_and_word_aligned_and_mask() {
        unsafe {
            for has_mask in [false, true] {
                let list = v6::ImageList_Create(2, 1, 32 | has_mask as u32, 1, 1);
                let src = [[3, 17, 99, 255], [73, 44, 25, 255]];
                let image = make_bitmap(2, 1, &src).unwrap();
                let result = if has_mask {
                    v6::ImageList_AddMasked(list, image, 0xff00_0000)
                } else {
                    v6::ImageList_Add(list, image, 0)
                };
                assert_eq!(result, 0);
                gdi32::DeleteObject(image);
                let icon = v6::ImageList_GetIcon(list, 0, 0);
                assert_ne!(icon, 0);
                assert_eq!(v6::ImageList_Destroy(list), TRUE);
                let mut ii = cursor::ICONINFO {
                    f_icon: 0,
                    x_hotspot: 0,
                    y_hotspot: 0,
                    hbm_color: 0,
                    hbm_mask: 0,
                };
                assert_eq!(cursor::GetIconInfo(icon, &mut ii), TRUE);
                assert_eq!(cursor::DestroyIcon(icon), TRUE);
                assert_eq!(ii.f_icon, TRUE);
                let mut bgra = [[0u8; 4]; 2];
                let mut mask = [0xffu8; 2];
                assert_eq!(
                    gdi32::GetBitmapBits(ii.hbm_color, 8, bgra.as_mut_ptr().cast()),
                    8
                );
                assert_eq!(gdi32::GetBitmapBits(ii.hbm_mask, 2, mask.as_mut_ptr()), 2);
                assert_eq!(bgra[0], if has_mask { [0; 4] } else { src[0] });
                assert_eq!(bgra[1], src[1]);
                assert_eq!(mask, [if has_mask { 0x80 } else { 0 }, 0]);
                gdi32::DeleteObject(ii.hbm_color);
                gdi32::DeleteObject(ii.hbm_mask);
            }
        }
    }

    #[test]
    fn load_image_uses_virtual_files_and_preserves_bitmap_strip_geometry() {
        let dir = std::env::temp_dir().join(format!("comctl-strip-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\image-strip", &dir);
        let mut bytes = vec![0; 54];
        bytes[..2].copy_from_slice(b"BM");
        for (offset, value) in [(2, 66u32), (10, 54), (14, 40), (18, 4), (22, 1), (34, 12)] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[26] = 1;
        bytes[28] = 24;
        bytes.extend_from_slice(&[73, 12, 4, 123, 56, 3, 5, 0, 2, 1, 2, 4]);
        std::fs::write(dir.join("strip.bmp"), &bytes).unwrap();
        let file = crate::strings::to_wide_z(r"Q:\image-strip\strip.bmp");
        unsafe {
            let list = v6::ImageList_LoadImageW(NULL, file.as_ptr(), 2, 4, u32::MAX, 0, 0x10);
            assert_eq!(v6::ImageList_GetImageCount(list), 2);
            assert_eq!(cell(list, 0), [[73, 12, 4, 0], [123, 56, 3, 0]]);
            assert_eq!(cell(list, 1), [[5, 0, 2, 0], [1, 2, 4, 0]]);
            assert_eq!(v6::ImageList_Destroy(list), TRUE);
            std::fs::write(dir.join("strip.bmp"), &bytes[..65]).unwrap();
            assert!(
                v6::ImageList_LoadImageW(NULL, file.as_ptr(), 2, 4, u32::MAX, 0, 0x10).is_null()
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
