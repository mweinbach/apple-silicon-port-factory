//! Legacy image-list storage and IStream layout adapted from Wine 12.0-rc2
//! dlls/comctl32/imagelist.c and its tests/imagelist.c.
//! Copyright 1998 Eric Kohl, 2000 Jason Mawdsley, 2001 and 2004 Michael Stefaniuc,
//! 2001 Charles Loep, 2002 Dimitrie O. Paun, 2009 Owen Rudge. LGPL-2.1-or-later.
//! Stream tests and color tables also follow dlls/comctl32/tests/imagelist.c
//! and dlls/gdi32/tests/dib.c. Copyright 2002 Mike McCormack, 2007 Dmitry
//! Timoshkov and 2011 Huw Davies.

use super::{drawing::pixels, streams::Stream};
use crate::misc::{comctl32_v6 as v6, gdi32};
use crate::strings::{le_u16, le_u32};
use crate::types::{BOOL, FALSE};
use std::ffi::c_void;
use std::ptr::null_mut;

const ILHEAD: usize = 28;
const BMP_HEADER: usize = 14 + 40;
const ILC_MASK: u32 = 1;
const TILE_COUNT: usize = 4;
// Keep the decoded grid within the same 64 MiB allocation budget as the
// image-list renderer, even when a small 1-bit input describes a huge DIB.
pub(in crate::misc) const MAX_PIXELS: usize = 16 * 1024 * 1024;

// The native list holds a bitmap per cell. Wine's serialized grid capacity
// follows the image-list growth policy, not the Rust vector capacity.
#[derive(Clone)]
pub(in crate::misc) struct ImageStorage {
    pub initial: usize,
    pub max: usize,
    pub grow: u16,
    pub palette: Vec<[u8; 4]>,
}

impl ImageStorage {
    pub(in crate::misc) fn new(initial: i32, grow: i32) -> Self {
        let initial = initial.clamp(0, u16::MAX as i32) as usize;
        let grow = ((grow.max(1) as u32 + 3) as u16 & !3).min(256);
        Self {
            initial,
            max: initial + 1,
            grow,
            palette: Vec::new(),
        }
    }

    pub(in crate::misc) fn expand(&mut self, used: usize, added: usize) {
        if used.saturating_add(added) >= self.max {
            self.max = self
                .max
                .saturating_add(added.max(self.grow as usize))
                .saturating_add(1);
        }
    }
}

pub(in crate::misc) struct Snapshot {
    pub cx: i32,
    pub cy: i32,
    pub flags: u32,
    pub bk: u32,
    pub overlays: [i32; 4],
    pub storage: ImageStorage,
    pub cells: Vec<(usize, usize)>,
}

#[derive(Clone, Copy)]
struct Grid {
    cx: usize,
    cy: usize,
    width: usize,
    height: usize,
}

impl Grid {
    fn new(cx: i32, cy: i32, capacity: usize) -> Option<Self> {
        let cx = u16::try_from(cx).ok()? as usize;
        let cy = u16::try_from(cy).ok()? as usize;
        let capacity = u16::try_from(capacity).ok()? as usize;
        let width = cx * TILE_COUNT;
        let height = cy * capacity.div_ceil(TILE_COUNT);
        (1..=MAX_PIXELS)
            .contains(&width.checked_mul(height)?)
            .then_some(Self {
                cx,
                cy,
                width,
                height,
            })
    }

    fn origin(self, index: usize) -> (usize, usize) {
        (index % TILE_COUNT * self.cx, index / TILE_COUNT * self.cy)
    }
}

pub(in crate::misc) fn bpp(flags: u32) -> Option<usize> {
    match flags & 0xfe {
        0 | 4 => Some(4),
        8 | 16 | 24 | 32 => Some((flags & 0xfe) as usize),
        0xfe => Some(32), // ILC_COLORDDB uses the display depth.
        _ => None,
    }
}

type Bgra = [u8; 4];

pub(in crate::misc) fn default_table(depth: usize) -> Vec<Bgra> {
    let mut table: Vec<Bgra> = match depth {
        1 => return vec![[0; 4], [255, 255, 255, 0]],
        4 | 8 => vec![[0; 4]; 1 << depth],
        _ => return Vec::new(),
    };
    for i in 0..8 {
        table[i] = [
            (i as u8 & 4) << 5,
            (i as u8 & 2) << 6,
            (i as u8 & 1) << 7,
            0,
        ];
        let last = table.len() - 8 + i;
        table[last] = [
            if i & 4 != 0 { 255 } else { 0 },
            if i & 2 != 0 { 255 } else { 0 },
            if i & 1 != 0 { 255 } else { 0 },
            0,
        ];
    }
    if depth == 4 {
        table[8] = [192, 192, 192, 0];
        // ImageList_CreateImage swaps the two gray entries of the GDI table.
        table.swap(7, 8);
    } else {
        table[7] = [192, 192, 192, 0];
        table[8] = [192, 220, 192, 0];
        table[9] = [240, 202, 166, 0];
        for i in 10..246u8 {
            table[i as usize] = [i & 0xc0, (i & 0x38) << 2, (i & 7) << 5, 0];
        }
        table[246] = [240, 251, 255, 0];
        table[247] = [164, 160, 160, 0];
        table[248] = [128, 128, 128, 0];
    }
    table
}

pub(in crate::misc) fn nearest(table: &[Bgra], color: Bgra) -> usize {
    let mut best = 0;
    let mut min = u32::MAX;
    for (i, entry) in table.iter().enumerate() {
        let distance = (0..3)
            .map(|c| (entry[c].abs_diff(color[c]) as u32).pow(2))
            .sum();
        if distance < min {
            best = i;
            min = distance;
            if min == 0 {
                break;
            }
        }
    }
    best
}

struct Dib {
    bits: Vec<u8>,
    palette: Vec<Bgra>,
    grid: Grid,
    depth: usize,
    stride: usize,
    top_down: bool,
}

impl Dib {
    fn new(grid: Grid, depth: usize) -> Option<Self> {
        if !matches!(depth, 1 | 4 | 8 | 16 | 24 | 32) {
            return None;
        }
        let stride = (grid.width * depth).div_ceil(32) * 4;
        let size = stride.checked_mul(grid.height)?;
        let mut bits = Vec::new();
        bits.try_reserve_exact(size).ok()?;
        bits.resize(size, 0);
        Some(Self {
            bits,
            palette: default_table(depth),
            grid,
            depth,
            stride,
            top_down: false,
        })
    }

    unsafe fn read(stream: &Stream, grid: Grid, mask: bool) -> Option<Self> {
        let mut header = [0; BMP_HEADER];
        stream.read_exact(&mut header)?;
        Self::read_pixels(header, grid, mask, |buf| stream.read_exact(buf))
    }

    fn read_pixels(
        header: [u8; BMP_HEADER],
        grid: Grid,
        mask: bool,
        mut read: impl FnMut(&mut [u8]) -> Option<()>,
    ) -> Option<Self> {
        let height = le_u32(&header, 22)? as i32;
        let depth = le_u16(&header, 28)? as usize;
        if &header[..2] != b"BM"
            || le_u32(&header, 14)? != 40
            || le_u32(&header, 18)? as usize != grid.width
            || height.unsigned_abs() as usize != grid.height
            || le_u16(&header, 26)? != 1
            || le_u32(&header, 30)? != 0
            || (mask && depth != 1)
        {
            return None;
        }
        let mut dib = Self::new(grid, depth)?;
        dib.top_down = height < 0;
        let palette = dib.palette.as_flattened_mut();
        if le_u32(&header, 10)? as usize != BMP_HEADER + palette.len() {
            return None;
        }
        if !palette.is_empty() {
            read(palette)?;
        }
        read(&mut dib.bits)?;
        Some(dib)
    }

    unsafe fn write(&self, stream: &Stream) -> Option<()> {
        let offset = (BMP_HEADER + self.palette.len() * 4) as u32;
        let mut header = [0u8; BMP_HEADER];
        header[..2].copy_from_slice(b"BM");
        // In an image-list stream bfSize is also the offset of the bits,
        // although a standalone BMP normally stores the entire file size.
        for (pos, value) in [
            (2, offset),
            (10, offset),
            (14, 40),
            (18, self.grid.width as u32),
            (22, self.grid.height as u32),
            (34, self.bits.len() as u32),
        ] {
            header[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
        }
        header[26..28].copy_from_slice(&1u16.to_le_bytes());
        header[28..30].copy_from_slice(&(self.depth as u16).to_le_bytes());
        stream.write_all(&header)?;
        if !self.palette.is_empty() {
            stream.write_all(self.palette.as_flattened())?;
        }
        stream.write_all(&self.bits)
    }

    fn offset(&self, x: usize, y: usize) -> usize {
        let row = if self.top_down {
            y
        } else {
            self.grid.height - 1 - y
        };
        self.stride * row + x * self.depth / 8
    }

    fn pixel(&self, x: usize, y: usize) -> Bgra {
        let i = self.offset(x, y);
        match self.depth {
            1 | 4 | 8 => {
                let shift = 8 - self.depth - x * self.depth % 8;
                let idx = (self.bits[i] as usize >> shift) & (self.palette.len() - 1);
                let [b, g, r, _] = self.palette[idx];
                [b, g, r, 255]
            }
            16 => {
                let word = u16::from_le_bytes([self.bits[i], self.bits[i + 1]]);
                let c = |n: u32| (((word >> n) & 31u16) * 255u16 / 31u16) as u8;
                [c(0), c(5), c(10), 255]
            }
            24 => [self.bits[i], self.bits[i + 1], self.bits[i + 2], 255],
            _ => [
                self.bits[i],
                self.bits[i + 1],
                self.bits[i + 2],
                self.bits[i + 3],
            ],
        }
    }

    fn set_pixel(&mut self, x: usize, y: usize, px: Bgra) {
        let i = self.offset(x, y);
        match self.depth {
            1 | 4 | 8 => {
                let shift = 8 - self.depth - x * self.depth % 8;
                let idx = nearest(&self.palette, px);
                self.bits[i] |= (idx as u8) << shift;
            }
            16 => {
                let c = |n: usize| (px[n] as u16 * 31 + 127) / 255;
                let word = c(0) | (c(1) << 5) | (c(2) << 10);
                self.bits[i..i + 2].copy_from_slice(&word.to_le_bytes());
            }
            _ => {
                let bytes = self.depth / 8;
                self.bits[i..i + bytes].copy_from_slice(&px[..bytes]);
            }
        }
    }

    unsafe fn store_cell(&mut self, index: usize, hbm: usize) -> Option<()> {
        let Grid { cx, cy, .. } = self.grid;
        let (x0, y0) = self.grid.origin(index);
        let src = pixels(hbm, cx as i32, cy as i32)?;
        for (i, px) in src.into_iter().enumerate() {
            self.set_pixel(x0 + i % cx, y0 + i / cx, px);
        }
        Some(())
    }

    unsafe fn load_cell(&self, index: usize, hbm: usize) -> Option<()> {
        let Grid { cx, cy, .. } = self.grid;
        let (x0, y0) = self.grid.origin(index);
        let mut cell = Vec::new();
        cell.try_reserve_exact(cx * cy).ok()?;
        for y in y0..y0 + cy {
            for x in x0..x0 + cx {
                cell.push(self.pixel(x, y));
            }
        }
        let bytes = (cx * cy * 4) as u32;
        (gdi32::SetBitmapBits(hbm, bytes, cell.as_ptr().cast()) == bytes as i32).then_some(())
    }
}

pub(in crate::misc) unsafe fn load_bitmap_file(name: *const u16) -> Option<usize> {
    use crate::kernel32::{file, threads::CloseHandle};
    use crate::types::{INVALID_HANDLE_VALUE, NULL};
    if name as usize <= u16::MAX as usize {
        return None;
    }
    let handle = file::CreateFileW(
        name,
        0x8000_0000,
        1,
        NULL,
        3,
        file::FILE_ATTRIBUTE_NORMAL,
        NULL,
    );
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let read_dib = || -> Option<Dib> {
        if file::get_file(handle)?.kind != file::FileKind::Disk {
            return None;
        }
        let read = |buf: &mut [u8]| {
            let mut got = 0;
            let ok = file::ReadFile(
                handle,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut got,
                NULL.cast(),
            );
            (ok != FALSE && got as usize == buf.len()).then_some(())
        };
        let mut header = [0; BMP_HEADER];
        read(&mut header)?;
        let width = le_u32(&header, 18)? as i32;
        let height = (le_u32(&header, 22)? as i32).checked_abs()?;
        if !super::bitmap::valid_size(width, height, 1) {
            return None;
        }
        let (width, height) = (width as usize, height as usize);
        let grid = Grid {
            width,
            height,
            cx: width,
            cy: height,
        };
        Dib::read_pixels(header, grid, false, read)
    };
    let dib = read_dib();
    CloseHandle(handle);
    let dib = dib?;
    let mut data = Vec::new();
    data.try_reserve_exact(dib.grid.width * dib.grid.height)
        .ok()?;
    for y in 0..dib.grid.height {
        for x in 0..dib.grid.width {
            let mut pixel = dib.pixel(x, y);
            if dib.depth != 32 {
                pixel[3] = 0;
            }
            data.push(pixel);
        }
    }
    super::bitmap::make_bitmap(dib.grid.width as i32, dib.grid.height as i32, &data)
}

unsafe fn write_list(himl: *mut c_void, stream: Stream) -> Option<()> {
    let list = v6::image_stream_snapshot(himl)?;
    let count = u16::try_from(list.cells.len()).ok()?;
    let max = u16::try_from(list.storage.max).ok()?;
    let grid = Grid::new(list.cx, list.cy, list.storage.max)?;
    if count > max {
        return None;
    }
    let mut color = Dib::new(grid, bpp(list.flags)?)?;
    if !list.storage.palette.is_empty() && list.storage.palette.len() == color.palette.len() {
        color.palette = list.storage.palette;
    }
    let mut mask = if list.flags & ILC_MASK != 0 {
        Some(Dib::new(grid, 1)?)
    } else {
        None
    };
    for (i, &(image, hmask)) in list.cells.iter().enumerate() {
        color.store_cell(i, image)?;
        if let Some(mask) = &mut mask {
            mask.store_cell(i, hmask)?;
        }
    }
    let mut header = [0u8; ILHEAD];
    let fields = [
        0x4c49,
        0x0101,
        count,
        max,
        list.storage.grow,
        grid.cx as u16,
        grid.cy as u16,
        list.bk as u16,
        (list.bk >> 16) as u16,
        list.flags as u16,
    ];
    for (word, field) in header.chunks_exact_mut(2).zip(
        fields
            .into_iter()
            .chain(list.overlays.map(|overlay| overlay as u16)),
    ) {
        word.copy_from_slice(&field.to_le_bytes());
    }
    // All pixels are owned by this snapshot before the guest receives control.
    stream.write_all(&header)?;
    color.write(&stream)?;
    if let Some(mask) = mask {
        mask.write(&stream)?;
    }
    Some(())
}

unsafe fn read_list(stream: Stream) -> Option<*mut c_void> {
    let mut header = [0; ILHEAD];
    stream.read_exact(&mut header)?;
    if &header[..4] != b"IL\x01\x01" {
        return None;
    }
    let count = le_u16(&header, 4)? as u32;
    let max = le_u16(&header, 6)? as usize;
    let grow = le_u16(&header, 8)? as i32;
    let cx = le_u16(&header, 10)? as i32;
    let cy = le_u16(&header, 12)? as i32;
    let bk = le_u32(&header, 14)?;
    let flags = le_u16(&header, 18)? as u32;
    if count as usize > max || bpp(flags).is_none() {
        return None;
    }
    let grid = Grid::new(cx, cy, max)?;
    let color = Dib::read(&stream, grid, false)?;
    let mask = if flags & ILC_MASK != 0 {
        Some(Dib::read(&stream, grid, true)?)
    } else {
        None
    };
    let list = v6::ImageList_Create(cx, cy, flags, max as i32, grow);
    if list.is_null() {
        return None;
    }
    let load = || -> Option<()> {
        if v6::ImageList_SetImageCount(list, count) == FALSE {
            return None;
        }
        for index in 0..count as usize {
            let mut info = v6::ImageInfo::default();
            if v6::ImageList_GetImageInfo(list, index as i32, &mut info) == FALSE {
                return None;
            }
            color.load_cell(index, info.hbm_image)?;
            if let Some(mask) = &mask {
                mask.load_cell(index, info.hbm_mask)?;
            }
        }
        let mut storage = ImageStorage::new(max as i32, grow);
        storage.max = max;
        storage.palette = color.palette;
        if !v6::restore_image_storage(list, storage) {
            return None;
        }
        v6::ImageList_SetBkColor(list, bk);
        for i in 0..4 {
            let overlay = le_u16(&header, 20 + i * 2)? as i16 as i32;
            if overlay >= 0 {
                v6::ImageList_SetOverlayImage(list, overlay, i as i32 + 1);
            }
        }
        Some(())
    };
    if load().is_none() {
        v6::ImageList_Destroy(list);
        return None;
    }
    Some(list)
}

pub unsafe extern "win64" fn ImageList_Read(stream: *mut c_void) -> *mut c_void {
    read_list(Stream(stream)).unwrap_or(null_mut())
}

pub unsafe extern "win64" fn ImageList_Write(himl: *mut c_void, stream: *mut c_void) -> BOOL {
    if stream.is_null() {
        return FALSE;
    }
    write_list(himl, Stream(stream)).is_some() as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::misc::shlwapi::SHCreateMemStream;
    use crate::types::{S_OK, TRUE};
    use std::ptr::null;

    unsafe fn serialize(list: *mut c_void) -> Vec<u8> {
        let stream = Stream(SHCreateMemStream(null(), 0));
        stream.write_all(&[0xa7; 3]).unwrap();
        assert_eq!(ImageList_Write(list, stream.0), TRUE);
        let mut data = vec![0u8; stream.position().unwrap() as usize];
        stream.seek(0).unwrap();
        stream.read_exact(&mut data).unwrap();
        assert_eq!(com_call_release(stream.0), 0);
        assert_eq!(&data[..3], &[0xa7; 3]);
        data.split_off(3)
    }

    unsafe fn decode(data: &[u8]) -> *mut c_void {
        let stream = Stream(SHCreateMemStream(data.as_ptr(), data.len() as u32));
        let list = ImageList_Read(stream.0);
        if !list.is_null() {
            assert_eq!(stream.position(), Ok(data.len() as u64));
        }
        assert_eq!(com_call_release(stream.0), 0);
        list
    }

    #[test]
    fn image_list_stream_preserves_tiled_alpha_masks_and_overlays() {
        unsafe {
            let list = v6::ImageList_Create(3, 2, 0x21, 2, 5);
            assert_eq!(v6::ImageList_SetImageCount(list, 5), TRUE);
            v6::ImageList_SetBkColor(list, 0x121314);
            assert_eq!(v6::ImageList_SetOverlayImage(list, 4, 2), TRUE);
            for i in 0..5 {
                let mut info = v6::ImageInfo::default();
                assert_eq!(v6::ImageList_GetImageInfo(list, i, &mut info), TRUE);
                let mut color = [[i as u8 + 1, 55, 32, 172]; 6];
                color[3] = [251, 252, 253, 254];
                let mut mask = [[0u8; 4]; 6];
                mask[0] = [255; 4];
                assert_eq!(
                    gdi32::SetBitmapBits(info.hbm_image, 24, color.as_ptr().cast()),
                    24
                );
                assert_eq!(
                    gdi32::SetBitmapBits(info.hbm_mask, 24, mask.as_ptr().cast()),
                    24
                );
            }
            let bytes = serialize(list);
            assert_eq!(v6::ImageList_Destroy(list), TRUE);
            assert_eq!(
                &bytes[..ILHEAD],
                &[
                    b'I', b'L', 1, 1, 5, 0, 6, 0, 8, 0, 3, 0, 2, 0, 0x14, 0x13, 0x12, 0, 0x21, 0,
                    255, 255, 4, 0, 255, 255, 255, 255,
                ]
            );
            let bmp = &bytes[ILHEAD..];
            assert_eq!(&bmp[..2], b"BM");
            assert_eq!(le_u32(bmp, 2), Some(54));
            assert_eq!(le_u32(bmp, 10), Some(54));
            assert_eq!(le_u32(bmp, 18), Some(12));
            assert_eq!(le_u32(bmp, 22), Some(4));
            assert_eq!(le_u16(bmp, 28), Some(32));
            assert_eq!(le_u32(bmp, 34), Some(192));
            assert_eq!(&bmp[54..58], &[251, 252, 253, 254]);
            assert_eq!(&bmp[102..106], &[5, 55, 32, 172]);
            let mask = &bmp[54 + 192..];
            assert_eq!(&mask[..2], b"BM");
            assert_eq!(le_u32(mask, 2), Some(62));
            assert_eq!(le_u16(mask, 28), Some(1));
            assert_eq!(&mask[74..], &[0x92, 0x40, 0, 0]);
            let loaded = decode(&bytes);
            assert!(!loaded.is_null());
            assert_eq!(serialize(loaded), bytes);
            assert_eq!(v6::ImageList_Destroy(loaded), TRUE);
        }
    }

    #[test]
    fn image_list_stream_reads_top_down_dibs_and_rejects_short_or_oversized_records() {
        unsafe {
            let list = v6::ImageList_Create(1, 2, 24, 1, 0);
            assert_eq!(v6::ImageList_SetImageCount(list, 1), TRUE);
            let mut data = serialize(list);
            assert_eq!(v6::ImageList_Destroy(list), TRUE);
            let at = ILHEAD + BMP_HEADER;
            assert_eq!(data.len(), at + 24);
            data[ILHEAD + 22..ILHEAD + 26].copy_from_slice(&(-2i32).to_le_bytes());
            data[at..at + 3].copy_from_slice(&[1, 2, 3]);
            data[at + 12..at + 15].copy_from_slice(&[4, 5, 6]);
            let loaded = decode(&data);
            let mut info = v6::ImageInfo::default();
            assert_eq!(v6::ImageList_GetImageInfo(loaded, 0, &mut info), TRUE);
            assert_eq!(
                pixels(info.hbm_image, 1, 2).unwrap(),
                [[1, 2, 3, 255], [4, 5, 6, 255]]
            );
            assert_eq!(v6::ImageList_Destroy(loaded), TRUE);
            for len in [0, 27, ILHEAD, at - 1, data.len() - 1] {
                assert!(decode(&data[..len]).is_null());
            }
            for (pos, value) in [
                (0, 0),
                (2, 6),
                (4, 3),
                (6, 0),
                (10, 0),
                (ILHEAD, 0),
                (ILHEAD + 10, 0),
                (ILHEAD + 14, 39),
                (ILHEAD + 18, 5),
                (ILHEAD + 26, 2),
                (ILHEAD + 28, 12),
                (ILHEAD + 30, 1),
            ] {
                let mut corrupt = data.clone();
                corrupt[pos] = value;
                assert!(decode(&corrupt).is_null(), "accepted corrupt byte {pos}");
            }
            data[6..14].fill(255);
            assert!(decode(&data).is_null());
            assert!(ImageList_Read(null_mut()).is_null());
            assert_eq!(ImageList_Write(null_mut(), null_mut()), FALSE);
        }
    }

    #[test]
    fn add_masked_uses_the_key_and_rejects_invalid_sources_without_growing() {
        unsafe {
            let list = v6::ImageList_Create(2, 1, 0x21, 1, 3);
            let source = gdi32::CreateCompatibleBitmap(0, 4, 1);
            let bgra = [0x00654321u32, 0x00abcdef, 0x00123456, 0x00654321];
            assert_eq!(gdi32::SetBitmapBits(source, 16, bgra.as_ptr().cast()), 16);
            assert_eq!(v6::ImageList_AddMasked(list, source, 0xff00_0000), 0);
            assert_eq!(v6::ImageList_GetImageCount(list), 2);
            let src = pixels(source, 4, 1).unwrap();
            assert_eq!(src[0], [0; 4]);
            assert_eq!(src[1], bgra[1].to_le_bytes());
            assert_eq!(src[3], [0; 4]);
            let mut info = v6::ImageInfo::default();
            for (i, hidden) in [(0, 0), (1, 1)] {
                assert_eq!(v6::ImageList_GetImageInfo(list, i, &mut info), TRUE);
                let mask = pixels(info.hbm_mask, 2, 1).unwrap();
                assert_eq!(mask[hidden][0], 255);
                assert_eq!(mask[1 - hidden][0], 0);
            }
            let bytes = serialize(list);
            assert_eq!(le_u16(&bytes, 6), Some(7)); // 2 initial + max(2,4) + spare
            assert_eq!(le_u16(&bytes, 8), Some(4));
            assert_eq!(v6::ImageList_Add(list, 0, 0), -1);
            assert_eq!(v6::ImageList_Add(list, source, usize::MAX), -1);
            assert_eq!(v6::ImageList_AddMasked(list, usize::MAX, 0), -1);
            assert_eq!(v6::ImageList_Replace(list, 0, 0, 0), FALSE);
            assert_eq!(v6::ImageList_SetImageCount(list, u32::MAX), FALSE);
            assert_eq!(v6::ImageList_GetImageCount(list), 2);
            assert_eq!(serialize(list), bytes);
            assert_eq!(gdi32::DeleteObject(source), TRUE);
            assert_eq!(v6::ImageList_Destroy(list), TRUE);
        }
    }

    #[test]
    fn image_list_palettes_change_live_pixels_and_survive_serialization() {
        unsafe {
            for depth in [4, 8, 16, 24, 32] {
                let list = v6::ImageList_Create(1, 1, depth, 1, 1);
                let source = gdi32::CreateCompatibleBitmap(0, 1, 1);
                let red = [0, 0, 255u8, 255];
                assert_eq!(gdi32::SetBitmapBits(source, 4, red.as_ptr()), 4);
                assert_eq!(v6::ImageList_Add(list, source, 0), 0);
                let mut table = [0u8; 5];
                table[1..].copy_from_slice(&[7, 23, 211, 0]);
                let rgb = table.as_ptr().add(1).cast::<u32>();
                let index = if depth == 4 { 9 } else { 249 };
                let updated = v6::ImageList_SetColorTable(list, index, 1, rgb);
                assert_eq!(updated, (depth <= 8) as u32);
                assert_eq!(v6::ImageList_SetColorTable(list, -1, 1, rgb), 0);
                assert_eq!(v6::ImageList_SetColorTable(list, index, 1, null()), 0);
                let data = serialize(list);
                let bmp = &data[ILHEAD..];
                assert_eq!(le_u16(bmp, 28), Some(depth as u16));
                if depth <= 8 {
                    let offset = BMP_HEADER + index as usize * 4;
                    assert_eq!(&bmp[offset..offset + 4], &table[1..]);
                }
                let restored = decode(&data);
                assert_eq!(serialize(restored), data);
                for handle in [list, restored] {
                    let mut info = v6::ImageInfo::default();
                    assert_eq!(v6::ImageList_GetImageInfo(handle, 0, &mut info), TRUE);
                    let result = pixels(info.hbm_image, 1, 1).unwrap();
                    let expected = if depth <= 8 {
                        [7, 23, 211]
                    } else {
                        [0, 0, 255]
                    };
                    assert_eq!(result[0][..3], expected);
                    assert_eq!(v6::ImageList_Destroy(handle), TRUE);
                }
                assert_eq!(gdi32::DeleteObject(source), TRUE);
            }
        }
    }

    #[test]
    fn image_list_rejects_successful_short_writes() {
        unsafe extern "win64" fn short_write(
            _this: *mut c_void,
            _src: *const u8,
            len: u32,
            written: *mut u32,
        ) -> i32 {
            written.write_unaligned(len - 1);
            S_OK
        }
        unsafe {
            let proc = short_write as *const () as usize;
            crate::register_native_va(proc as u64, proc);
            let mut table = [0usize; 5];
            table[4] = proc;
            let mut object = table.as_ptr();
            let stream = (&mut object as *mut *const usize).cast();
            let list = v6::ImageList_Create(1, 1, 0x20, 0, 1);
            assert_eq!(ImageList_Write(list, stream), FALSE);
            assert_eq!(v6::ImageList_Destroy(list), TRUE);
        }
    }
}
