//! Wine 12 dlls/wined3d/palette.c, LGPL-2.1-or-later. The guest format
//! uses PALETTEENTRY order, while a DIB color table requires RGBQUAD.
use super::*;

pub(super) struct Palette {
    flags: u32,
    count: u32,
    pub colors: [[u8; 4]; 256],
}
impl Palette {
    unsafe fn transfer(&mut self, start: u32, count: u32, ptr: usize, set: bool) -> i32 {
        let indexed = self.flags & 1 != 0;
        if start > self.count
            || count > self.count - start
            || !valid(ptr, count as usize * if indexed { 1 } else { 4 }, !set)
        {
            return INVALID;
        }
        for i in 0..count as usize {
            let entry = &mut self.colors[start as usize + i];
            if indexed {
                let p = (ptr + i) as *mut u8;
                if set {
                    entry[0] = p.read_unaligned();
                } else {
                    p.write_unaligned(entry[0]);
                }
            } else {
                let p = (ptr + 4 * i) as *mut [u8; 4];
                if set {
                    *entry = p.read_unaligned();
                } else {
                    p.write_unaligned(*entry);
                }
            }
        }
        if set && !indexed && self.flags & 2 == 0 {
            self.colors[0][..3].fill(0);
            self.colors[255][..3].fill(255);
        }
        S_OK
    }
}

pub unsafe extern "win64" fn wined3d_palette_create(
    dev: usize,
    flags: u32,
    count: u32,
    entries: usize,
    dst: usize,
) -> i32 {
    if !is::<Device>(dev) || count > 256 || !output::<usize>(dst) {
        return INVALID;
    }
    let mut p = Palette {
        flags,
        count,
        colors: [[0; 4]; 256],
    };
    let hr = p.transfer(0, count, entries, true);
    if hr < 0 {
        return hr;
    }
    write(dst, create(p));
    S_OK
}
// names: wined3d_palette_incref wined3d_palette_decref
ref_pair!(Palette, wined3d_palette_incref, wined3d_palette_decref);
pub unsafe extern "win64" fn wined3d_palette_get_entries(
    palette: usize,
    flags: u32,
    start: u32,
    count: u32,
    dst: usize,
) -> i32 {
    if flags != 0 {
        return INVALID;
    }
    access::<Palette, _>(palette, |p| p.transfer(start, count, dst, false)).unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_palette_set_entries(
    palette: usize,
    _flags: u32,
    start: u32,
    count: u32,
    src: usize,
) -> i32 {
    access::<Palette, _>(palette, |p| p.transfer(start, count, src, true)).unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_palette_apply_to_dc(palette: usize, dc: usize) {
    if let Some(mut entries) = access::<Palette, _>(palette, |p| p.colors) {
        for e in &mut entries {
            e.swap(0, 2);
        }
        crate::misc::gdi32::SetDIBColorTable(dc, 0, 256, entries.as_ptr().cast());
    }
}
