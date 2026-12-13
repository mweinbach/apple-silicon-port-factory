// Logical palette and indexed DIB semantics adapted from Wine 12.0-rc2
// dlls/gdi32/objects.c and dlls/win32u/{palette,dib,gdiobj,dibdrv/objects}.c.
// Copyright 1993-1994 Alexandre Julliard, 1996 Alex Korobka,
// 2011 Huw Davies, 2021 Jacek Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

pub(super) mod exports;
pub use exports::initialize_palette_exports;

// Packed PALETTEENTRY bytes on little-endian Windows are RR GG BB flags.
// The low 24 bits therefore have the same layout as COLORREF.
pub(super) const STOCK: [u32; 20] = [
    0x000000, 0x000080, 0x008000, 0x008080, 0x800000, 0x800080, 0x808000, 0xc0c0c0, 0xc0dcc0,
    0xf0caa6, 0xf0fbff, 0xa4a0a0, 0x808080, 0x0000ff, 0x00ff00, 0x00ffff, 0xff0000, 0xff00ff,
    0xffff00, 0xffffff,
];
const RGB_MASK: u32 = 0x00ff_ffff;
const PC_RESERVED: u32 = 1 << 24;
const SYSPAL_STATIC: u32 = 1;

fn halftone(index: usize) -> u32 {
    match index {
        0..10 => STOCK[index],
        246..=255 => STOCK[index - 236],
        i => (((i & 7) << 5) | ((i & 56) << 10) | ((i & 192) << 16)) as u32,
    }
}

pub(super) fn default_table(bpp: u16) -> Arc<[u32]> {
    match bpp {
        1 => Arc::from([0, RGB_MASK]),
        4 => Arc::from([
            0x000000, 0x000080, 0x008000, 0x008080, 0x800000, 0x800080, 0x808000, 0x808080,
            0xc0c0c0, 0x0000ff, 0x00ff00, 0x00ffff, 0xff0000, 0xff00ff, 0xffff00, 0xffffff,
        ]),
        8 => (0..256).map(halftone).collect(),
        _ => Arc::default(),
    }
}

#[derive(Debug, Clone)]
pub(super) struct LogicalPalette {
    pub(super) entries: Vec<u32>,
    // The display is true-color, so mapping to device RGB strips entry flags.
    // SetPaletteEntries, ResizePalette and UnrealizeObject invalidate this cache.
    mapped: Option<Box<[u32]>>,
}

fn insert(entries: Vec<u32>) -> usize {
    let handle = NEXT.fetch_add(4, Ordering::Relaxed);
    objs().lock().unwrap().insert(
        handle,
        Obj::Palette(LogicalPalette {
            entries,
            mapped: None,
        }),
    );
    handle
}

fn entries(m: &HashMap<usize, Obj>, hpal: usize) -> Option<&[u32]> {
    if hpal == stock_handle(DEFAULT_PALETTE) {
        return Some(&STOCK);
    }
    let Obj::Palette(pal) = m.get(&hpal)? else {
        return None;
    };
    Some(&pal.entries)
}

pub(super) fn mapped_colors(m: &HashMap<usize, Obj>, hpal: usize) -> Option<&[u32]> {
    if hpal == stock_handle(DEFAULT_PALETTE) {
        return Some(&STOCK);
    }
    let Obj::Palette(pal) = m.get(&hpal)? else {
        return None;
    };
    Some(pal.mapped.as_deref().unwrap_or(&pal.entries))
}

pub(crate) unsafe fn create_palette_internal(palette: *const u8, count: u32) -> usize {
    if count == 0
        || count > u16::MAX as u32
        || !guest_buffer(palette, 4 + count as usize * 4, false)
    {
        return 0;
    }
    let mut colors = Vec::new();
    if colors.try_reserve_exact(count as usize).is_err() {
        return 0;
    }
    let data = palette.add(4).cast::<u32>();
    for i in 0..count as usize {
        colors.push(data.add(i).read_unaligned());
    }
    insert(colors)
}

pub unsafe extern "win64" fn CreatePalette(palette: *const u8) -> usize {
    if !guest_buffer(palette, 4, false) {
        return 0;
    }
    let count = palette.add(2).cast::<u16>().read_unaligned();
    create_palette_internal(palette, count as u32)
}

pub unsafe extern "win64" fn CreateHalftonePalette(_hdc: usize) -> usize {
    // The true-color halftone table is independent of the selected bitmap.
    insert((0..256).map(halftone).collect())
}

pub unsafe extern "win64" fn SelectPalette(hdc: usize, hpal: usize, background: BOOL) -> usize {
    if let Some(result) = exports::hook(true, hdc, hpal, background as u16) {
        return result;
    }
    // A true-color display has no foreground system palette to replace.
    let mut m = objs().lock().unwrap();
    let Some(colors) = entries(&m, hpal) else { return 0 };
    if let Some(Obj::Dc(dc)) = m.get(&hdc) {
        if dc.meta.as_ref().is_some_and(|r| !r.select_palette(hpal, colors)) {
            return 0;
        }
    }
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return 0;
    };
    std::mem::replace(&mut dc.palette, hpal)
}

pub unsafe extern "win64" fn RealizePalette(hdc: usize) -> u32 {
    if let Some(result) = exports::hook(false, hdc, 0, 0) {
        return result as u32;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };
    let hpal = dc.palette;
    if hpal != stock_handle(DEFAULT_PALETTE) && !dc.emf_attr(52, &[]) {
        return u32::MAX;
    }
    if let Some(Obj::Palette(pal)) = m.get_mut(&hpal) {
        if pal.mapped.is_none() {
            pal.mapped = Some(pal.entries.iter().map(|c| c & RGB_MASK).collect());
        }
    }
    // Count hardware palette entries changed, which is zero on this display.
    0
}

pub unsafe extern "win64" fn UnrealizeObject(handle: usize) -> BOOL {
    if is_stock(handle) {
        return (GetObjectType(handle) != 0) as BOOL;
    }
    match objs().lock().unwrap().get_mut(&handle) {
        Some(Obj::Palette(pal)) => {
            pal.mapped = None;
            TRUE
        }
        // Other object types are resolved from their logical data on each use.
        Some(_) => TRUE,
        None => FALSE,
    }
}

pub unsafe extern "win64" fn GetPaletteEntries(
    hpal: usize,
    start: u32,
    count: u32,
    out: *mut u8,
) -> u32 {
    let m = objs().lock().unwrap();
    let Some(colors) = entries(&m, hpal) else {
        return 0;
    };
    if count == 0 {
        return colors.len() as u32;
    }
    let Some(colors) = colors.get(start as usize..) else {
        return 0;
    };
    let n = colors.len().min(count as usize);
    if !out.is_null() {
        if !guest_buffer(out, n * 4, true) {
            return 0;
        }
        std::ptr::copy_nonoverlapping(colors.as_ptr().cast::<u8>(), out, n * 4);
    }
    n as u32
}

unsafe fn change_entries(
    hpal: usize,
    start: u32,
    count: u32,
    data: *const u8,
    animate: bool,
) -> u32 {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Palette(pal)) = m.get_mut(&hpal) else {
        return 0;
    };
    let Some(colors) = pal.entries.get_mut(start as usize..) else {
        return 0;
    };
    if colors.is_empty() {
        return 0;
    }
    let n = colors.len().min(count as usize);
    if !guest_buffer(data, n * 4, false) {
        return 0;
    }
    for (i, color) in colors[..n].iter_mut().enumerate() {
        if !animate || *color & PC_RESERVED != 0 {
            *color = data.cast::<u32>().add(i).read_unaligned();
        }
    }
    pal.mapped = None;
    if animate {
        1
    } else {
        n as u32
    }
}

/// Correct a range of logical PALETTEENTRY values with the source color
/// space and target profile selected into this DC, preserving entry flags.
/// A PC_EXPLICIT entry holds a palette index rather than three channels.
pub unsafe extern "win64" fn ColorCorrectPalette(
    hdc: usize,
    hpal: usize,
    first: u32,
    count: u32,
) -> BOOL {
    let Some(end) = first.checked_add(count).filter(|&end| end > first) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(mapper) = icm::selected_mapper(hdc) else {
        return FALSE;
    };
    let mut m = objs().lock().unwrap();
    let Some(Obj::Palette(pal)) = m.get_mut(&hpal) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(range) = pal.entries.get_mut(first as usize..end as usize) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    for color in range {
        if *color & 0x0200_0000 == 0 {
            *color = (*color & !RGB_MASK) | (mapper.translate(*color & RGB_MASK) & RGB_MASK);
        }
    }
    pal.mapped = None;
    TRUE
}

pub unsafe extern "win64" fn SetPaletteEntries(
    hpal: usize,
    start: u32,
    count: u32,
    data: *const u8,
) -> u32 {
    change_entries(hpal, start, count, data, false)
}

pub unsafe extern "win64" fn AnimatePalette(
    hpal: usize,
    start: u32,
    count: u32,
    data: *const u8,
) -> BOOL {
    if hpal == stock_handle(DEFAULT_PALETTE) {
        return TRUE;
    }
    change_entries(hpal, start, count, data, true) as BOOL
}

pub unsafe extern "win64" fn ResizePalette(hpal: usize, count: u32) -> BOOL {
    if count == 0 || count > u16::MAX as u32 {
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Palette(pal)) = m.get_mut(&hpal) else {
        return FALSE;
    };
    let n = count as usize;
    if pal
        .entries
        .try_reserve(n.saturating_sub(pal.entries.len()))
        .is_err()
    {
        return FALSE;
    }
    pal.entries.resize(n, 0);
    pal.mapped = None;
    TRUE
}

pub(super) fn nearest_index(colors: &[u32], rgb: u32) -> usize {
    let mut best = u32::MAX;
    let mut result = 0;
    let [r, g, b, _] = rgb.to_le_bytes();
    for (i, &color) in colors.iter().enumerate() {
        let [red, green, blue, _] = color.to_le_bytes();
        let distance = (red.abs_diff(r) as u32).pow(2)
            + (green.abs_diff(g) as u32).pow(2)
            + (blue.abs_diff(b) as u32).pow(2);
        if distance < best {
            result = i;
            if distance == 0 {
                break;
            }
            best = distance;
        }
    }
    result
}

pub unsafe extern "win64" fn GetNearestPaletteIndex(hpal: usize, color: u32) -> u32 {
    let m = objs().lock().unwrap();
    entries(&m, hpal).map_or(0, |pal| nearest_index(pal, color) as u32)
}

impl DcState {
    pub(super) fn resolve_color(&self, m: &HashMap<usize, Obj>, color: u32) -> u32 {
        if color & 0x0100_0000 != 0 {
            let Some(colors) = mapped_colors(m, self.palette) else {
                return 0;
            };
            return self.icm_color(
                colors
                    .get(color as u16 as usize)
                    .or_else(|| colors.first())
                    .copied()
                    .unwrap_or(0)
                    & RGB_MASK,
            );
        }
        if color >> 16 == 0x10ff {
            let Some(Obj::Bitmap(bm)) = m.get(&self.bitmap) else {
                return 0;
            };
            return bm
                .colors
                .get(color as u16 as usize)
                .or_else(|| bm.colors.first())
                .copied()
                .unwrap_or(0);
        }
        self.icm_color(color & RGB_MASK)
    }
}

pub unsafe extern "win64" fn GetNearestColor(hdc: usize, color: u32) -> u32 {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return CLR_INVALID;
    };
    let rgb = dc.resolve_color(&m, color);
    match m.get(&dc.bitmap) {
        Some(Obj::Bitmap(bm)) if !bm.colors.is_empty() => bm.colors[nearest_index(&bm.colors, rgb)],
        Some(Obj::Bitmap(BitmapData {
            masks: Some(masks), ..
        })) => rgba_to_colorref(masks.unpack(masks.pack(colorref_to_rgba(rgb)))),
        Some(Obj::Bitmap(bm)) if bm.bpp == 16 => {
            let [r, g, b, _] = rgb.to_le_bytes();
            let project = |x: u8| ((x as u16 >> 3) * 255 / 31) as u8;
            u32::from_le_bytes([project(r), project(g), project(b), 0])
        }
        _ if dc.window == 0
            && hdc != WINDOW_DC_BASE
            && dc.bitmap == stock_handle(DEFAULT_STOCK_BITMAP) =>
        {
            [0, RGB_MASK][nearest_index(&[0, RGB_MASK], rgb)]
        }
        _ => rgb,
    }
}

pub unsafe extern "win64" fn GetSystemPaletteEntries(
    _hdc: usize,
    start: u32,
    count: u32,
    out: *mut u8,
) -> u32 {
    // GDI32 fills the static entries even on non-palette displays or an
    // invalid HDC. The return value is the physical palette size copied.
    let n = count.min(256u32.saturating_sub(start)) as usize;
    if !guest_buffer(out, n * 4, true) {
        return 0;
    }
    for i in 0..n {
        let entry = match start as usize + i {
            k @ 0..10 => STOCK[k],
            k @ 246..=255 => STOCK[k - 236],
            _ => 0,
        };
        out.cast::<u32>().add(i).write_unaligned(entry);
    }
    0
}

static SYSTEM_USE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(SYSPAL_STATIC);

pub unsafe extern "win64" fn GetSystemPaletteUse(hdc: usize) -> u32 {
    dc_attr(hdc, 0, |_| SYSTEM_USE.load(Ordering::Relaxed))
}

pub unsafe extern "win64" fn SetSystemPaletteUse(hdc: usize, mode: u32) -> u32 {
    // SIZEPALETTE and RC_PALETTE describe the device, not an indexed DIB.
    if !matches!(mode, 1..=3)
        || !dc_attr(hdc, false, |_| true)
        || GetDeviceCaps(hdc, 38) & 0x0100 == 0
    {
        return 0; // SYSPAL_ERROR
    }
    SYSTEM_USE.swap(mode, Ordering::Relaxed)
}

// BITMAPINFO colors are BGR triples or BGR0 quads. DIB_PAL_COLORS supplies
// WORD indices into the logical palette and snapshots their colors at creation.
pub(super) unsafe fn read_color_table(
    hdc: usize,
    info: *const u8,
    size: usize,
    bpp: u16,
    usage: u32,
) -> Option<Arc<[u32]>> {
    if !matches!(bpp, 1 | 4 | 8) {
        return Some(Arc::default());
    }
    if usage > 1 || !guest_buffer(info, size, false) || (size != 12 && size < 40) {
        return None;
    }
    let full = 1usize << bpp;
    let count = if size == 12 {
        full
    } else {
        match info.add(32).cast::<u32>().read_unaligned() {
            0 => full,
            n => (n as usize).min(full),
        }
    };
    let stride = if usage == 1 {
        2
    } else if size == 12 {
        3
    } else {
        4
    };
    if !guest_buffer(info, size.checked_add(stride * count)?, false) {
        return None;
    }
    let data = info.add(size);
    let mut colors = vec![0u32; full];
    if usage == 1 {
        let m = objs().lock().unwrap();
        let Obj::Dc(dc) = m.get(&hdc)? else {
            return None;
        };
        let entries = mapped_colors(&m, dc.palette)?;
        let available = entries.len().min(count);
        if available == 0 {
            return None;
        }
        for (i, out) in colors[..count].iter_mut().enumerate() {
            let idx = data.cast::<u16>().add(i).read_unaligned() as usize;
            *out = entries[idx % available] & RGB_MASK;
        }
    } else {
        for (i, out) in colors[..count].iter_mut().enumerate() {
            let [b, g, r] = data.add(i * stride).cast::<[u8; 3]>().read_unaligned();
            *out = u32::from_le_bytes([r, g, b, 0]);
        }
    }
    Some(colors.into())
}

pub unsafe extern "win64" fn GetDIBColorTable(
    hdc: usize,
    start: u32,
    count: u32,
    out: *mut u8,
) -> u32 {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return 0;
    };
    if !bm.is_dib {
        return 0;
    }
    let Some(colors) = bm.colors.get(start as usize..) else {
        return 0;
    };
    let n = colors.len().min(count as usize);
    if !guest_buffer(out, n * 4, true) {
        return 0;
    }
    for (i, &entry) in colors[..n].iter().enumerate() {
        let [r, g, b, _] = entry.to_le_bytes();
        out.cast::<[u8; 4]>().add(i).write_unaligned([b, g, r, 0]);
    }
    n as u32
}

pub unsafe extern "win64" fn SetDIBColorTable(
    hdc: usize,
    start: u32,
    count: u32,
    data: *const u8,
) -> u32 {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };
    let bitmap = dc.bitmap;
    let Some(Obj::Bitmap(bm)) = m.get_mut(&bitmap) else {
        return 0;
    };
    if !bm.is_dib || start as usize >= bm.colors.len() {
        return 0;
    }
    let n = (bm.colors.len() - start as usize).min(count as usize);
    if !guest_buffer(data, n * 4, false) {
        return 0;
    }
    let colors = &mut Arc::make_mut(&mut bm.colors)[start as usize..];
    for (i, entry) in colors[..n].iter_mut().enumerate() {
        let [b, g, r, _] = data.cast::<[u8; 4]>().add(i).read_unaligned();
        *entry = u32::from_le_bytes([r, g, b, 0]);
    }
    n as u32
}

impl BitmapData {
    pub(super) unsafe fn index_at(&self, x: usize, y: usize) -> Option<u8> {
        if x >= self.width || !matches!(self.bpp, 1 | 4 | 8) {
            return None;
        }
        let bpp = self.bpp as usize;
        let off = self.row_offset(y)?.checked_add(x * bpp / 8)?;
        if off >= self.byte_len {
            return None;
        }
        let shift = 8 - bpp - (x * bpp & 7);
        Some(((self.bits_ptr() as *const u8).add(off).read() >> shift) & (0xff >> (8 - bpp)))
    }

    pub(super) unsafe fn set_index(&self, x: usize, y: usize, index: u8) -> bool {
        if x >= self.width || !matches!(self.bpp, 1 | 4 | 8) {
            return false;
        }
        let bpp = self.bpp as usize;
        let Some(off) = self
            .row_offset(y)
            .and_then(|row| row.checked_add(x * bpp / 8))
        else {
            return false;
        };
        if off >= self.byte_len {
            return false;
        }
        let shift = 8 - bpp - (x * bpp & 7);
        let mask = (0xffu8 >> (8 - bpp)) << shift;
        let p = (self.bits_ptr() as *mut u8).add(off);
        p.write((p.read() & !mask) | ((index << shift) & mask));
        true
    }
}

/// UpdateColors operates on the system palette. Logical palettes and
/// indexed DIB color tables do not give a true-color display a system
/// palette. See Wine 12.0-rc2 dlls/win32u/palette.c, NtGdiUpdateColors.
pub unsafe extern "win64" fn UpdateColors(hdc: usize) -> BOOL {
    if !matches!(GetObjectType(hdc), OBJ_DC | OBJ_MEMDC) || GetDeviceCaps(hdc, 104) <= 0 {
        return FALSE;
    }
    let hwnd = crate::user32::misc::WindowFromDC(hdc);
    if hwnd.is_null() {
        return FALSE;
    }
    crate::user32::window::InvalidateRect(hwnd, std::ptr::null(), FALSE)
}

/// The virtual display owns no hardware palette for USER to patch. Do
/// not silently mutate the selected logical palette or an indexed DIB.
pub unsafe extern "win64" fn SetMagicColors(hdc: usize, _entry: u32, index: u32) -> BOOL {
    if !matches!(GetObjectType(hdc), OBJ_DC | OBJ_MEMDC) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
    } else if index > 255 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
    } else {
        log::debug!("SetMagicColors: no mutable system palette on a true-color display");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
    }
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn palette_bytes() -> [u8; 14] {
        [
            0xad, 0, 3, 2, 0, 0x10, 0x20, 0x30, 1, 0xef, 0xa0, 0x60, 4, 0xad,
        ]
    }

    #[test]
    fn logical_palette_lifetime_copy_resize_animation_and_realization() {
        unsafe {
            type Create = unsafe extern "win64" fn(*const u8) -> usize;
            let create: Create =
                std::mem::transmute(crate::lookup("gdi32.dll", "CreatePalette").unwrap());
            assert_eq!(create(null()), 0);
            let mut data = palette_bytes();
            let pal = create(data.as_ptr().add(1));
            data.fill(0xad);
            assert_eq!(GetObjectType(pal), OBJ_PAL);
            assert_eq!(GetObjectA(pal, 0, null_mut()), 2);
            let buf = data.as_mut_ptr().add(1);
            assert_eq!(GetObjectW(pal, 4, buf), 2);
            assert_eq!(&data[..4], &[0xad, 2, 0, 0xad]);
            assert_eq!(GetPaletteEntries(pal, 0, 0, null_mut()), 2);
            assert_eq!(GetPaletteEntries(pal, 0, 3, buf), 2);
            assert_eq!(&data[1..9], &palette_bytes()[5..13]);
            assert_eq!(data[9], 0xad);
            assert_eq!(GetNearestPaletteIndex(pal, 0x60a0f0), 1);
            assert_eq!(GetPaletteEntries(pal, u32::MAX, 5, buf), 0);
            assert_eq!(SetPaletteEntries(pal, 1, 2, null()), 0);
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 3, 1);
            let original = SelectObject(dc, bm);
            let stock = GetStockObject(DEFAULT_PALETTE as i32);
            assert_eq!(SelectPalette(dc, bm, TRUE), 0);
            assert_eq!(SelectPalette(dc, pal, FALSE), stock);
            assert_eq!(GetCurrentObject(dc, OBJ_PAL), pal);
            assert_eq!(RealizePalette(dc), 0);
            assert_eq!(SetPixel(dc, 0, 0, 0x0100_0000), 0x302010);
            let update = [0x01, 2, 3, 0x07, 4, 5, 6, 7];
            assert_eq!(AnimatePalette(pal, 0, 2, update.as_ptr()), TRUE);
            assert_eq!(GetPaletteEntries(pal, 0, 2, buf), 2);
            assert_eq!(&data[1..5], &update[..4]);
            assert_eq!(&data[5..9], &palette_bytes()[9..13]);
            assert_eq!(SetPixel(dc, 1, 0, 0x0100_0000), 0x030201);
            assert_eq!(GetNearestColor(dc, 0x0100_ffff), 0x030201);
            assert_eq!(GetPixel(dc, 0, 0), 0x302010);
            assert_eq!(UnrealizeObject(pal), TRUE);
            assert_eq!(SetPaletteEntries(pal, 1, 99, update.as_ptr()), 1);
            assert_eq!(GetNearestPaletteIndex(pal, 0x030201), 0);
            assert_eq!(ResizePalette(pal, 0), FALSE);
            assert_eq!(ResizePalette(pal, u32::MAX), FALSE);
            assert_eq!(ResizePalette(pal, 3), TRUE);
            assert_eq!(GetPaletteEntries(pal, 0, 3, buf), 3);
            assert_eq!(&data[9..13], &[0; 4]);
            assert_eq!(data[13], 0xad);
            assert_eq!(ResizePalette(pal, 1), TRUE);
            assert_eq!(GetPaletteEntries(pal, 0, 3, buf), 1);
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(SelectPalette(dc, stock, FALSE), pal);
            assert_eq!(DeleteObject(pal), FALSE);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(GetCurrentObject(dc, OBJ_PAL), pal);
            assert_eq!(DeleteObject(pal), FALSE);
            assert_eq!(SelectPalette(dc, stock, TRUE), pal);
            assert_eq!(DeleteObject(pal), TRUE);
            assert_eq!(UnrealizeObject(pal), FALSE);
            assert_eq!(SelectPalette(dc, pal, TRUE), 0);
            SelectObject(dc, original);
            DeleteObject(bm);
            DeleteDC(dc);
        }
    }

    #[test]
    fn default_entries_and_true_color_halftone_cube() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let stock = GetStockObject(DEFAULT_PALETTE as i32);
            let palette = CreateHalftonePalette(dc);
            let mut data = [0xadu8; 1026];
            let out = data.as_mut_ptr().add(1);
            assert_eq!(GetPaletteEntries(stock, 0, 0, null_mut()), 20);
            assert_eq!(SetPaletteEntries(stock, 0, 1, out), 0);
            assert_eq!(GetPaletteEntries(palette, 0, 300, out), 256);
            assert_eq!(&data[1..5], &[0, 0, 0, 0]);
            assert_eq!(&data[41..45], &[0x40, 0x20, 0, 0]);
            assert_eq!(&data[253..257], &[0xe0, 0xe0, 0, 0]);
            assert_eq!(&data[257..261], &[0, 0, 0x40, 0]);
            assert_eq!(&data[1021..1025], &[255, 255, 255, 0]);
            assert_eq!(GetSystemPaletteEntries(0, 0, 500, out), 0);
            assert!(data[41..985].iter().all(|&b| b == 0));
            assert_eq!(&data[985..989], &[0xff, 0xfb, 0xf0, 0]);
            assert_eq!((data[0], data[1025]), (0xad, 0xad));
            assert_eq!(GetSystemPaletteUse(dc), SYSPAL_STATIC);
            assert_eq!(SetSystemPaletteUse(dc, 2), 0);
            assert_eq!(GetSystemPaletteUse(dc), SYSPAL_STATIC);
            assert_eq!(GetNearestColor(0, 0), CLR_INVALID);
            assert_eq!(DeleteObject(palette), TRUE);
            DeleteDC(dc);
        }
    }

    fn indexed_header(depth: u16) -> [u8; 58] {
        let mut header = [0u8; 58];
        header[1..5].copy_from_slice(&40u32.to_le_bytes());
        header[5..9].copy_from_slice(&4i32.to_le_bytes());
        header[9..13].copy_from_slice(&(-2i32).to_le_bytes());
        header[13..15].copy_from_slice(&1u16.to_le_bytes());
        header[15..17].copy_from_slice(&depth.to_le_bytes());
        header[33..37].copy_from_slice(&4u32.to_le_bytes());
        header
    }

    #[test]
    fn indexed_dib_preserves_bits_and_converts_rgbquad_and_palette_indices() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut raw = null_mut();
            for depth in [1, 4, 8] {
                let mut header = indexed_header(depth);
                header[41..49].copy_from_slice(&[3, 2, 1, 0, 6, 5, 4, 0]);
                let bm = CreateDIBSection(dc, header.as_ptr().add(1), 0, &mut raw, null_mut(), 0);
                assert_ne!(bm, 0);
                let original = SelectObject(dc, bm);
                let mut out = [0xadu8; 10];
                assert_eq!(GetDIBColorTable(dc, 0, 2, out.as_mut_ptr().add(1)), 2);
                assert_eq!(&out[1..9], &header[41..49]);
                assert_eq!(SetPixel(dc, 0, 0, 0x10ff_0001), 0x060504);
                assert_eq!(SetPixel(dc, 1, 0, 0x030201), 0x030201);
                assert_eq!(raw.cast::<u8>().read(), 1 << (8 - depth));
                assert_eq!(GetNearestColor(dc, 0x060505), 0x060504);
                let changed = [0xad, 9, 8, 7, 123];
                assert_eq!(SetDIBColorTable(dc, 1, 1, changed.as_ptr().add(1)), 1);
                assert_eq!(GetPixel(dc, 0, 0), 0x090807);
                assert_eq!(GetPixel(dc, 1, 0), 0x030201);
                assert_eq!(GetDIBColorTable(dc, 1, 1, out.as_mut_ptr().add(1)), 1);
                assert_eq!(&out[1..5], &[9, 8, 7, 0]);
                assert_eq!((out[0], out[9]), (0xad, 0xad));
                assert_eq!(GetDIBColorTable(dc, 1 << depth, 2, out.as_mut_ptr()), 0);
                assert_eq!(SetDIBColorTable(dc, 0, 1, null()), 0);
                SelectObject(dc, original);
                DeleteObject(bm);
            }
            let mut header = indexed_header(8);
            header[41..49].copy_from_slice(&[0, 0, 1, 0, 2, 0, 19, 0]);
            let pal = CreatePalette(palette_bytes().as_ptr().add(1));
            let stock = SelectPalette(dc, pal, FALSE);
            let bm = CreateDIBSection(dc, header.as_ptr().add(1), 1, &mut raw, null_mut(), 0);
            let old = SelectObject(dc, bm);
            assert_eq!(SetPixel(dc, 3, 1, 0x10ff_0003), 0x60a0ef);
            assert_eq!(raw.cast::<u8>().add(7).read(), 3);
            assert_eq!(SetPixel(dc, 0, 0, 0x10ff_0008), 0);
            assert_eq!(SetPixel(dc, 1, 0, 0x0100_0001), 0x60a0ef);
            assert_eq!(SelectPalette(dc, stock, FALSE), pal);
            assert_eq!(DeleteObject(pal), TRUE);
            assert_eq!(GetPixel(dc, 3, 1), 0x60a0ef);
            SelectObject(dc, old);
            DeleteObject(bm);
            DeleteDC(dc);
        }
    }
}
