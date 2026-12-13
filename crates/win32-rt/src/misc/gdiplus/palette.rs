//! GDI+ indexed bitmap palettes and color quantization. Adapted from Wine
//! 12.0-rc2 dlls/gdiplus/{image,graphics,tests/image}.c and
//! dlls/windowscodecs/palette.c.
//! Copyright (C) 2007 Google (Evan Stade), 2009 Vincent Povirk for CodeWeavers,
//! 2012, 2016 Dmitry Timoshkov, 2016 Sebastian Lackner and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32::{self, guest_buffer};

mod decode;
mod encode;
mod gif;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod tiff;
pub(super) use decode::restore_indexed;
pub(super) use encode::{encode_indexed, encode_with_compression};
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) use tiff::{restore_tiff, tiff_indices};

type Handle = *mut c_void;

const GRAYSCALE: u32 = 2;
const HALFTONE: u32 = 4;
const BW: [u32; 2] = [0xff00_0000, 0xffff_ffff];
const INDEXED_16: [u32; 16] = [
    0xff00_0000,
    0xff80_0000,
    0xff00_8000,
    0xff80_8000,
    0xff00_0080,
    0xff80_0080,
    0xff00_8080,
    0xff80_8080,
    0xffc0_c0c0,
    0xffff_0000,
    0xff00_ff00,
    0xffff_ff00,
    0xff00_00ff,
    0xffff_00ff,
    0xff00_ffff,
    0xffff_ffff,
];

#[derive(Clone)]
pub(super) struct Palette {
    pub(super) flags: u32,
    pub(super) entries: Arc<Vec<u32>>,
}

static SCAN0_EIGHT: OnceLock<Palette> = OnceLock::new();

impl Palette {
    fn new(flags: u32, entries: Vec<u32>) -> Self {
        Self {
            flags,
            entries: Arc::new(entries),
        }
    }

    // Scan0 defaults differ from the fixed WIC palettes requested through
    // GdipInitializePalette. In particular indices 16..39 are transparent.
    pub(super) fn for_format(fmt: PixelFormat) -> Self {
        static ONE: OnceLock<Palette> = OnceLock::new();
        static FOUR: OnceLock<Palette> = OnceLock::new();
        static EMPTY: OnceLock<Palette> = OnceLock::new();
        match fmt {
            PIXEL_FORMAT_1BPP_INDEXED => ONE.get_or_init(|| Self::new(GRAYSCALE, BW.to_vec())),
            PIXEL_FORMAT_4BPP_INDEXED => FOUR.get_or_init(|| Self::new(0, INDEXED_16.to_vec())),
            PIXEL_FORMAT_8BPP_INDEXED => SCAN0_EIGHT.get_or_init(|| {
                let mut entries = Vec::with_capacity(256);
                entries.extend(INDEXED_16);
                entries.resize(40, 0);
                append_cube(&mut entries, 6, 6, 6);
                Self::new(HALFTONE, entries)
            }),
            _ => EMPTY.get_or_init(|| Self::new(0, Vec::new())),
        }
        .clone()
    }

    // Wine maps WIC 8bppGray to 8bppIndexed with FixedGray256. Preserve
    // the original intensity byte as the palette index.
    pub(super) fn grayscale256() -> Self {
        static GRAY: OnceLock<Palette> = OnceLock::new();
        GRAY.get_or_init(|| {
            let entries = (0..=255).map(|v| 0xff00_0000 | v * 0x0001_0101).collect();
            Self::new(GRAYSCALE, entries)
        })
        .clone()
    }

    pub(super) fn nearest(&self, argb: u32) -> usize {
        // GDI+ uses equal absolute differences for A, R, G and B. Keep the
        // first index on a tie, including duplicate entries in fixed palettes.
        let [a, r, g, b] = argb.to_be_bytes();
        let mut index = 0;
        let mut minimum = u16::MAX;
        let distance = |entry: u32| {
            let [ea, er, eg, eb] = entry.to_be_bytes();
            u16::from(a.abs_diff(ea))
                + u16::from(r.abs_diff(er))
                + u16::from(g.abs_diff(eg))
                + u16::from(b.abs_diff(eb))
        };
        // Only the default Scan0 table has a known cube layout. The nearest
        // point in that cube minimizes each of R, G and B independently.
        // Compare the 16 base entries and first transparent entry on ties.
        let prefix = if self.entries.len() == 256
            && SCAN0_EIGHT
                .get()
                .is_some_and(|p| Arc::ptr_eq(&self.entries, &p.entries))
        {
            let level = |v: u8| (usize::from(v) + 25) / 51;
            index = 40 + level(r) * 36 + level(g) * 6 + level(b);
            minimum = distance(self.entries[index]);
            &self.entries[..17]
        } else {
            self.entries.as_slice()
        };
        for (i, &entry) in prefix.iter().enumerate() {
            if entry == argb {
                return i;
            }
            let delta = distance(entry);
            if delta < minimum || (delta == minimum && i < index) {
                minimum = delta;
                index = i;
            }
        }
        index
    }

    // ColorPalette consists of UINT Flags, UINT Count and Count ARGBs.
    pub(super) unsafe fn read(ptr: *const u32) -> Result<Self, GpStatus> {
        if !guest_buffer(ptr, 2, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let flags = ptr.read_unaligned();
        let count = ptr.add(1).read_unaligned() as usize;
        if count > 256 || !guest_buffer(ptr, 2 + count, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(count)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        for i in 0..count {
            entries.push(ptr.add(2 + i).read_unaligned());
        }
        Ok(Self::new(flags, entries))
    }

    unsafe fn write(&self, out: *mut u32) -> GpStatus {
        if !guest_buffer(out, 2 + self.entries.len(), true) {
            return STATUS_INVALID_PARAMETER;
        }
        out.write_unaligned(self.flags);
        out.add(1).write_unaligned(self.entries.len() as u32);
        for (i, &color) in self.entries.iter().enumerate() {
            out.add(2 + i).write_unaligned(color);
        }
        STATUS_OK
    }
}

pub unsafe extern "win64" fn GdipGetImagePaletteSize(image: Handle, size: *mut i32) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(size, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        if metafile::get(image).is_some() {
            size.write_unaligned(0);
            return STATUS_GENERIC_ERROR;
        }
        return STATUS_INVALID_PARAMETER;
    };
    let count = entry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .palette
        .entries
        .len();
    // For an empty palette Windows reports sizeof(ColorPalette), which
    // includes Entries[1], although GetImagePalette writes only the header.
    size.write_unaligned((8 + 4 * count.max(1)) as i32);
    STATUS_OK
}

// GetImagePaletteSize deliberately rejects metafiles. The two operations
// on the palette itself address GpImage's table for either image type.
fn with_palette(image: Handle, op: impl FnOnce(&mut Palette) -> GpStatus) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if let Some(entry) = get_image(image) {
        let mut bitmap = entry.lock().unwrap_or_else(|e| e.into_inner());
        op(&mut bitmap.palette)
    } else if let Some(meta) = metafile::get(image) {
        let mut palette = meta.palette.lock().unwrap_or_else(|e| e.into_inner());
        op(&mut palette)
    } else {
        STATUS_INVALID_PARAMETER
    }
}

pub unsafe extern "win64" fn GdipGetImagePalette(
    image: Handle,
    out: *mut u32,
    size: i32,
) -> GpStatus {
    with_palette(image, |palette| {
        if out.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        if size < 8 + 4 * palette.entries.len() as i32 {
            return STATUS_INSUFFICIENT_BUFFER;
        }
        palette.write(out)
    })
}

pub unsafe extern "win64" fn GdipSetImagePalette(image: Handle, ptr: *const u32) -> GpStatus {
    with_palette(image, |current| {
        let palette = match Palette::read(ptr) {
            Ok(palette) => palette,
            Err(status) => return status,
        };
        // Non-indexed bitmaps may also carry an explicit palette. Changing
        // the table leaves the stored pixel indices untouched.
        *current = palette;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipCreateHalftonePalette() -> usize {
    if !is_initialized() {
        return 0;
    }
    // The true-color GDI backend creates a device-independent, caller-owned
    // HPALETTE. Its lifetime ends at DeleteObject, not GdiplusShutdown.
    gdi32::CreateHalftonePalette(0)
}

fn append_cube(colors: &mut Vec<u32>, red: u32, green: u32, blue: u32) {
    let level = |i: u32, n: u32| (i * 255 + (n - 1) / 2) / (n - 1);
    for r in 0..red {
        for g in 0..green {
            let rg = 0xff00_0000 | (level(r, red) << 16) | (level(g, green) << 8);
            for b in 0..blue {
                colors.push(rg | level(b, blue));
            }
        }
    }
}

pub(super) fn fixed(kind: u32, transparent: bool) -> Result<Palette, GpStatus> {
    const EXTRA: [u32; 8] = [
        0xffc0_c0c0,
        0xff80_8080,
        0xff80_0000,
        0xff00_8000,
        0xff00_0080,
        0xff80_8000,
        0xff80_0080,
        0xff00_8080,
    ];
    let mut colors = Vec::with_capacity(257);
    match kind {
        2 => colors.extend(BW),
        3..=7 => {
            let n = kind - 1;
            append_cube(&mut colors, n, n, n);
            // Odd-sized cubes already include the half-intensity colors.
            colors.extend_from_slice(if n % 2 == 0 { &EXTRA[..] } else { &EXTRA[..1] });
        }
        8 => append_cube(&mut colors, 6, 7, 6),
        9 => append_cube(&mut colors, 8, 8, 4),
        _ => return Err(STATUS_INVALID_PARAMETER),
    }
    // GDI+ obtains the opaque WIC table first, then appends transparency.
    if transparent {
        colors.push(0);
    }
    Ok(Palette::new(kind << 8, colors))
}

// WIC median cut quantizes input to RGB565 and weights the extents of the
// color boxes by 2, 3, 1. Compact occupied bins so subsequent splits never
// rescan an empty part of the histogram.
struct Bin {
    rgb: [u8; 3],
    pixels: u32,
}

struct ColorBox {
    start: usize,
    end: usize,
    low: [u8; 3],
    high: [u8; 3],
    span: [u32; 3],
}

impl ColorBox {
    fn new(bins: &[Bin], start: usize, end: usize) -> Self {
        let mut low = [u8::MAX; 3];
        let mut high = [0; 3];
        for bin in &bins[start..end] {
            for c in 0..3 {
                low[c] = low[c].min(bin.rgb[c]);
                high[c] = high[c].max(bin.rgb[c]);
            }
        }
        let span = std::array::from_fn(|i| u32::from(high[i] - low[i]) * [16, 12, 8][i]);
        Self {
            start,
            end,
            low,
            high,
            span,
        }
    }

    fn score(&self) -> u32 {
        self.span.iter().map(|s| s * s).sum()
    }

    fn split(&self, bins: &mut [Bin]) -> (Self, Self) {
        // Prefer green, then red, then blue when weighted extents tie.
        let mut axis = if self.span[0] > self.span[1] { 0 } else { 1 };
        if self.span[2] > self.span[axis] {
            axis = 2;
        }
        let cut = (self.low[axis] + self.high[axis]) / 2;
        let mut middle = self.start;
        for i in self.start..self.end {
            if bins[i].rgb[axis] > cut {
                bins.swap(i, middle);
                middle += 1;
            }
        }
        // The chosen axis has a nonzero extent, so both halves are occupied.
        (
            Self::new(bins, self.start, middle),
            Self::new(bins, middle, self.end),
        )
    }

    fn representative(&self, bins: &[Bin]) -> u32 {
        let mut sums = [0u64; 3];
        let mut total = 0u64;
        for bin in &bins[self.start..self.end] {
            let weight = u64::from(bin.pixels);
            total += weight;
            for (i, value) in sums.iter_mut().enumerate() {
                let step = [8, 4, 8][i];
                *value += (u64::from(bin.rgb[i]) * step + step / 2) * weight;
            }
        }
        let [r, g, b] = sums.map(|v| ((v + total / 2) / total) as u32);
        0xff00_0000 | (r << 16) | (g << 8) | b
    }
}

fn histogram(image: &GpImageObj) -> Result<Vec<u32>, GpStatus> {
    if image.lock_state.is_some() {
        return Err(STATUS_WRONG_STATE);
    }
    let bpp = pixel_format_bpp(image.format).ok_or(STATUS_INVALID_PARAMETER)?;
    let bytes = min_row_bytes(image.width, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
    let mut row = Vec::new();
    row.try_reserve_exact(bytes)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    row.resize(bytes, 0);
    let mut counts = Vec::<u32>::new();
    counts
        .try_reserve_exact(65536)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    counts.resize(65536, 0);
    for y in 0..image.height {
        if !read_scanline(image, y, bytes, &mut row) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        for x in 0..image.width as usize {
            let color = decode_image_pixel(image, &row, x).ok_or(STATUS_INVALID_PARAMETER)?;
            // GDI+ requests 24bpp BGR for quantization. Alpha is discarded,
            // and an optional transparent entry is allocated separately.
            let index = ((color >> 8) & 0xf800) | ((color >> 5) & 0x07e0) | ((color >> 3) & 0x1f);
            counts[index as usize] += 1;
        }
    }
    Ok(counts)
}

// Acquires the image lock only while accumulating the histogram.
pub(super) fn optimal(
    bitmap: Handle,
    desired: usize,
    transparent: bool,
) -> Result<Palette, GpStatus> {
    if !(2..=256).contains(&desired) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let entry = get_image(bitmap).ok_or(STATUS_INVALID_PARAMETER)?;
    let counts = histogram(&entry.lock().unwrap_or_else(|e| e.into_inner()))?;
    let mut bins = Vec::new();
    bins.try_reserve_exact(counts.iter().filter(|&&n| n != 0).count())
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    for (i, pixels) in counts.into_iter().enumerate() {
        if pixels != 0 {
            bins.push(Bin {
                rgb: [(i >> 11) as u8, ((i >> 5) & 63) as u8, (i & 31) as u8],
                pixels,
            });
        }
    }
    if bins.is_empty() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let target = desired - usize::from(transparent);
    let mut boxes = Vec::with_capacity(target);
    boxes.push(ColorBox::new(&bins, 0, bins.len()));
    while boxes.len() < target {
        // The first half of the splits favor distinct colors. The rest
        // favor the largest weighted extent. Ties use the earlier box.
        let mut best = None;
        let mut highest = 0;
        for (i, region) in boxes.iter().enumerate() {
            let score = if boxes.len() <= target / 2 {
                if region.end - region.start <= 1 {
                    continue;
                }
                (region.end - region.start) as u32
            } else {
                region.score()
            };
            if score > highest {
                best = Some(i);
                highest = score;
            }
        }
        let Some(i) = best else { break };
        let (upper, lower) = boxes[i].split(&mut bins);
        boxes[i] = upper;
        boxes.push(lower);
    }
    let mut colors = Vec::with_capacity(desired);
    colors.extend(boxes.iter().map(|region| region.representative(&bins)));
    if transparent {
        colors.push(0);
    }
    Ok(Palette::new(0, colors))
}

pub unsafe extern "win64" fn GdipInitializePalette(
    palette: *mut u32,
    kind: u32,
    desired: i32,
    transparent: BOOL,
    bitmap: Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(palette, 2, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let capacity = palette.add(1).read_unaligned() as usize;
    let result = match kind {
        // PaletteTypeCustom explicitly preserves the caller's flags,
        // capacity and entries (tests/image.c, test_GdipInitializePalette).
        0 => return STATUS_OK,
        1 => {
            if bitmap.is_null() || !(2..=256).contains(&desired) {
                return STATUS_INVALID_PARAMETER;
            }
            if capacity < desired as usize {
                return STATUS_GENERIC_ERROR;
            }
            optimal(bitmap, desired as usize, transparent != 0)
        }
        _ => fixed(kind, transparent != 0),
    };
    match result {
        Ok(value) if value.entries.len() <= capacity => value.write(palette),
        Ok(_) => STATUS_GENERIC_ERROR,
        Err(status) => status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn startup() -> usize {
        let input = [2u64, 0, 0];
        let mut token = 0;
        assert_eq!(
            GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()),
            STATUS_OK
        );
        token
    }

    #[test]
    fn indexed_defaults_match_packed_indices_and_argb_readback() {
        unsafe {
            let token = startup();
            let mut bitmap = null_mut();
            for (format, flags, count, color, packed) in [
                (PIXEL_FORMAT_1BPP_INDEXED, GRAYSCALE, 2, 0xffff_ffff, 0x80),
                (PIXEL_FORMAT_4BPP_INDEXED, 0, 16, 0xffff_00ff, 0xd0),
                (PIXEL_FORMAT_8BPP_INDEXED, HALFTONE, 256, 0xffcc_cccc, 0xd4),
            ] {
                let mut scan = [0u8; 4];
                assert_eq!(
                    GdipCreateBitmapFromScan0(2, 1, 4, format, scan.as_mut_ptr(), &mut bitmap),
                    STATUS_OK
                );
                let mut size = 0;
                assert_eq!(GdipGetImagePaletteSize(bitmap, &mut size), STATUS_OK);
                assert_eq!(size, 8 + 4 * count);
                let mut words = [0xdead_beef; 259];
                assert_eq!(
                    GdipGetImagePalette(bitmap, words.as_mut_ptr(), size),
                    STATUS_OK
                );
                assert_eq!((words[0], words[1]), (flags, count as u32));
                assert_eq!(words[2 + count as usize], 0xdead_beef);
                if count == 256 {
                    assert_eq!(words[2..18], INDEXED_16);
                    assert!(words[18..42].iter().all(|v| *v == 0));
                    assert_eq!(
                        (words[42], words[43], words[257]),
                        (0xff00_0000, 0xff00_0033, 0xffff_ffff)
                    );
                }
                assert_eq!(GdipBitmapSetPixel(bitmap, 0, 0, color), STATUS_OK);
                assert_eq!(scan, [packed, 0, 0, 0]);
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(bitmap, 0, 0, &mut pixel), STATUS_OK);
                assert_eq!(pixel, color);
                assert_eq!(GdipBitmapGetPixel(bitmap, 1, 0, &mut pixel), STATUS_OK);
                assert_eq!(pixel, 0xff00_0000);
                assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn fixed_gray256_keeps_each_source_byte_as_its_own_index() {
        let palette = Palette::grayscale256();
        assert_eq!((palette.flags, palette.entries.len()), (2, 256));
        for v in 0u8..=255 {
            let argb = u32::from_be_bytes([255, v, v, v]);
            assert_eq!(palette.entries[v as usize], argb);
            assert_eq!(palette.nearest(argb), v as usize);
        }
    }

    #[test]
    fn image_palette_round_trips_unaligned_and_survives_external_snapshot() {
        unsafe {
            let token = startup();
            let (mut bitmap, mut snapshot) = (null_mut(), null_mut());
            let mut scan = [0u8, 1, 2, 0];
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    3,
                    1,
                    4,
                    PIXEL_FORMAT_8BPP_INDEXED,
                    scan.as_mut_ptr(),
                    &mut bitmap
                ),
                STATUS_OK
            );
            let mut bytes = [0x7eu8; 22];
            let ptr = bytes.as_mut_ptr().add(1).cast::<u32>();
            let original = [12345, 3, 0xff11_2233, 0x0011_2233, 0x8088_8888];
            ptr.cast::<[u32; 5]>().write_unaligned(original);
            assert_eq!(GdipSetImagePalette(bitmap, ptr), STATUS_OK);
            assert_eq!(GdipCloneImage(bitmap, &mut snapshot), STATUS_OK);
            ptr.add(3).write_unaligned(0xff00_ff00);
            assert_eq!(GdipSetImagePalette(bitmap, ptr), STATUS_OK);
            assert_eq!(scan, [0, 1, 2, 0]);
            let mut pixel = 0;
            assert_eq!(GdipBitmapGetPixel(bitmap, 1, 0, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0xff00_ff00);
            assert_eq!(GdipBitmapGetPixel(snapshot, 1, 0, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0x0011_2233);
            ptr.add(1).write_unaligned(257);
            assert_eq!(GdipSetImagePalette(snapshot, ptr), STATUS_INVALID_PARAMETER);
            assert_eq!(
                GdipGetImagePalette(snapshot, ptr, 19),
                STATUS_INSUFFICIENT_BUFFER
            );
            assert_eq!(ptr.add(1).read_unaligned(), 257);
            assert_eq!(GdipGetImagePalette(snapshot, ptr, 20), STATUS_OK);
            assert_eq!(ptr.cast::<[u32; 5]>().read_unaligned(), original);
            assert_eq!((bytes[0], bytes[21]), (0x7e, 0x7e));
            assert_eq!(GdipBitmapSetPixel(snapshot, 0, 0, 0x0211_2233), STATUS_OK);
            assert_eq!(GdipBitmapGetPixel(snapshot, 0, 0, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0x0011_2233);
            assert_eq!(GdipDisposeImage(snapshot), STATUS_OK);
            assert_eq!(
                GdipGetImagePaletteSize(snapshot, &mut 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn nonindexed_empty_palette_reports_struct_size_and_accepts_custom_table() {
        unsafe {
            let token = startup();
            let mut bitmap = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    1,
                    1,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null_mut(),
                    &mut bitmap
                ),
                STATUS_OK
            );
            let mut size = 0;
            assert_eq!(GdipGetImagePaletteSize(bitmap, &mut size), STATUS_OK);
            assert_eq!(size, 12);
            let mut words = [0xabcd_1234; 5];
            assert_eq!(
                GdipGetImagePalette(bitmap, words.as_mut_ptr(), 8),
                STATUS_OK
            );
            assert_eq!(words[..3], [0, 0, 0xabcd_1234]);
            let custom = [1, 3, 0, 0x1234_5678, 0xffff_ffff];
            assert_eq!(GdipSetImagePalette(bitmap, custom.as_ptr()), STATUS_OK);
            assert_eq!(GdipGetImagePaletteSize(bitmap, &mut size), STATUS_OK);
            assert_eq!(size, 20);
            assert_eq!(
                GdipGetImagePalette(bitmap, words.as_mut_ptr(), size),
                STATUS_OK
            );
            assert_eq!(words, custom);
            assert_eq!(
                GdipSetImagePalette(bitmap, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetImagePalette(bitmap, null_mut(), size),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn fixed_palettes_have_their_own_order_transparency_and_capacity_rules() {
        unsafe {
            let token = startup();
            let mut bytes = [0x11u8; 1038];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            out.write_unaligned(9999);
            out.add(1).write_unaligned(256);
            assert_eq!(GdipInitializePalette(out, 0, 16, 0, null_mut()), STATUS_OK);
            assert_eq!(
                out.cast::<[u32; 3]>().read_unaligned(),
                [9999, 256, 0x1111_1111]
            );
            for (kind, n) in [
                (2, 2),
                (3, 16),
                (4, 28),
                (5, 72),
                (6, 126),
                (7, 224),
                (8, 252),
                (9, 256),
            ] {
                out.add(1).write_unaligned(n);
                assert_eq!(
                    GdipInitializePalette(out, kind, 1, 1, null_mut()),
                    STATUS_GENERIC_ERROR
                );
                assert_eq!(out.add(1).read_unaligned(), n);
                out.add(1).write_unaligned(n + 1);
                assert_eq!(
                    GdipInitializePalette(out, kind, 1, 1, null_mut()),
                    STATUS_OK
                );
                assert_eq!(out.read_unaligned(), kind << 8);
                assert_eq!(out.add(1).read_unaligned(), n + 1);
                let color = |i| out.add(2 + i).read_unaligned();
                assert_eq!(color(0), 0xff00_0000);
                assert_eq!(color(n as usize), 0);
                match kind {
                    3 => assert_eq!(
                        (color(1), color(8), color(15)),
                        (0xff00_00ff, 0xffc0_c0c0, 0xff00_8080)
                    ),
                    5 => assert_eq!(
                        (color(8), color(15), color(32)),
                        (0xff00_aa00, 0xff00_ffff, 0xffaa_0000)
                    ),
                    8 => assert_eq!((color(128), color(251)), (0xff99_0066, 0xffff_ffff)),
                    9 => assert_eq!((color(4), color(255)), (0xff00_2400, 0xffff_ffff)),
                    _ => {}
                }
            }
            assert_eq!((bytes[0], bytes[1037]), (0x11, 0x11));
            assert_eq!(
                GdipInitializePalette(null_mut(), 1, 2, 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn optimal_palette_uses_live_negative_stride_pixels_and_reserves_transparency() {
        unsafe {
            let token = startup();
            let mut bitmap = null_mut();
            let mut bgr = [0xffu8, 0xff, 0xff, 0, 0, 0, 0, 0];
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    1,
                    2,
                    -4,
                    PIXEL_FORMAT_24BPP_RGB,
                    bgr.as_mut_ptr().add(4),
                    &mut bitmap
                ),
                STATUS_OK
            );
            let mut words = [0xdead_beef, 2, 0, 0];
            let out = words.as_mut_ptr();
            assert_eq!(
                GdipInitializePalette(out, 1, 2, 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipInitializePalette(out, 1, 1, 0, bitmap),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipInitializePalette(out, 1, 3, 0, bitmap),
                STATUS_GENERIC_ERROR
            );
            assert_eq!(words[0], 0xdead_beef);
            assert_eq!(GdipInitializePalette(out, 1, 2, 0, bitmap), STATUS_OK);
            assert_eq!(words, [0, 2, 0xfffc_fefc, 0xff04_0204]);
            assert_eq!(GdipInitializePalette(out, 1, 2, 1, bitmap), STATUS_OK);
            assert_eq!(words, [0, 2, 0xff80_8080, 0]);
            bgr[..3].fill(0);
            assert_eq!(GdipInitializePalette(out, 1, 2, 0, bitmap), STATUS_OK);
            assert_eq!(words[..3], [0, 1, 0xff04_0204]);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn halftone_is_a_real_caller_owned_gdi_palette() {
        unsafe {
            let token = startup();
            let palette = GdipCreateHalftonePalette();
            assert_ne!(palette, 0);
            GdiplusShutdown(token);
            assert_eq!(gdi32::GetObjectType(palette), 5);
            assert_eq!(gdi32::GetPaletteEntries(palette, 0, 0, null_mut()), 256);
            let mut rgb = [0u8; 4];
            assert_eq!(
                gdi32::GetPaletteEntries(palette, 255, 1, rgb.as_mut_ptr()),
                1
            );
            assert_eq!(rgb, [255, 255, 255, 0]);
            assert_ne!(gdi32::DeleteObject(palette), 0);
            assert_eq!(gdi32::GetPaletteEntries(palette, 0, 0, null_mut()), 0);
        }
    }

    #[test]
    fn metafiles_have_a_palette_but_no_bitmap_property_list() {
        unsafe {
            let token = startup();
            let mut words = vec![0xcdd7u16, 0x9ac6, 0, 0, 0, 12, 10, 1440, 0, 0];
            words.push(words.iter().fold(0, |a, b| a ^ b));
            words.extend_from_slice(&[
                1, 9, 0x300, 19, 0, 0, 7, 0, 0, 7, 0, 0x041b, 10, 12, 0, 0, 3, 0, 0,
            ]);
            let bytes = words.into_iter().flat_map(u16::to_le_bytes).collect();
            let (mut image, mut duplicate) = (null_mut(), null_mut());
            assert_eq!(metafile::load(bytes, &mut image), STATUS_OK);
            let mut size = 17;
            assert_eq!(
                GdipGetImagePaletteSize(image, &mut size),
                STATUS_GENERIC_ERROR
            );
            assert_eq!(size, 0);
            let values = [0, 2, 0xff33_4455, 0xffaa_5500];
            assert_eq!(GdipSetImagePalette(image, values.as_ptr()), STATUS_OK);
            assert_eq!(GdipCloneImage(image, &mut duplicate), STATUS_OK);
            assert_eq!(GdipSetImagePalette(image, [0, 0].as_ptr()), STATUS_OK);
            let mut output = [0u32; 4];
            assert_eq!(
                GdipGetImagePalette(duplicate, output.as_mut_ptr(), 16),
                STATUS_OK
            );
            assert_eq!(output, values);
            let mut count = 1;
            assert_eq!(GdipGetPropertyCount(image, &mut count), STATUS_OK);
            assert_eq!(count, 0);
            assert_eq!(
                GdipGetPropertyIdList(image, 0, output.as_mut_ptr()),
                STATUS_NOT_IMPLEMENTED
            );
            assert_eq!(
                GdipGetPropertySize(image, output.as_mut_ptr(), &mut count),
                STATUS_NOT_IMPLEMENTED
            );
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            assert_eq!(GdipDisposeImage(duplicate), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
