//! Nine-slice drawing for the theme bitmap command. ABI checked against
//! Wine 12.0-rc2 include/ntgdi.h and the GDI_DRAW_STREAM declaration in
//! ReactOS sdk/include/reactos/undocgdi.h. The stream is a single Win64
//! structure with two pointer-sized handles and 32-bit rectangles.

use super::*;

const TILE: u32 = 2;
const ALPHA: u32 = 4;
const KEY: u32 = 8;
const TRUE_SIZE: u32 = 32;
const SIGNATURE: u32 = 0x4472_7753;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Command {
    signature: u32,
    reserved: u32,
    dc: usize,
    dst: GdiRect,
    version: u32,
    image: usize,
    operation: u32,
    clip: GdiRect,
    src: GdiRect,
    flags: u32,
    left: u32,
    right: u32,
    top: u32,
    bottom: u32,
    transparent: u32,
}
const _: () = assert!(std::mem::size_of::<Command>() == 112);

struct Axis {
    src: i64,
    dst: i64,
    start: i64,
    end: i64,
    tile: bool,
}

impl Axis {
    fn new(src: i32, dst: i32, start: u32, end: u32, flags: u32) -> Option<Self> {
        let (src, dst, start, end) = (src as i64, dst as i64, start as i64, end as i64);
        if src <= 0 || dst <= 0 || start + end > src || (start + end == src && dst > src) {
            return None;
        }
        Some(Self {
            src,
            dst,
            start,
            end,
            tile: flags & TILE != 0,
        })
    }
    fn at(&self, pos: i64) -> i32 {
        // If both margins do not fit, proportionally shrink the two
        // border pieces without sampling outside the source image.
        let Self {
            src,
            dst,
            start,
            end,
            tile,
        } = *self;
        if start + end > dst {
            let cut = start * dst / (start + end);
            return if pos < cut {
                (pos * start / cut) as i32
            } else {
                (src - end + (pos - cut) * end / (dst - cut)) as i32
            };
        }
        if pos < start {
            return pos as i32;
        }
        if pos >= dst - end {
            return (src - (dst - pos)) as i32;
        }
        let center = src - start - end;
        let offset = if tile {
            (pos - start) % center
        } else {
            (pos - start) * center / (dst - start - end)
        };
        (start + offset) as i32
    }
}

fn reject(e: u32) -> BOOL {
    crate::teb::set_last_error(e);
    FALSE
}

pub unsafe extern "win64" fn GdiDrawStream(hdc: usize, size: u32, stream: *const u8) -> BOOL {
    if size as usize != std::mem::size_of::<Command>()
        || !guest_buffer(stream, size as usize, false)
    {
        return reject(ERROR_INVALID_PARAMETER);
    }
    let c = stream.cast::<Command>().read_unaligned();
    if c.signature != SIGNATURE
        || c.version != 1
        || c.operation != 9
        || c.reserved != 0
        || c.dc != hdc
        || c.flags & !(TILE | ALPHA | KEY | TRUE_SIZE) != 0
        || c.flags & (ALPHA | KEY) == (ALPHA | KEY)
    {
        return reject(ERROR_INVALID_PARAMETER);
    }
    let objects = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
        return reject(ERROR_INVALID_HANDLE);
    };
    let Some(Obj::Bitmap(src)) = objects.get(&c.image) else {
        return reject(ERROR_INVALID_HANDLE);
    };
    let Some(Obj::Bitmap(dst)) = objects.get(&dc.bitmap) else {
        return reject(err::ERROR_NOT_SUPPORTED);
    };
    if !src.valid_pixels(false)
        || !dst.valid_pixels(true)
        || (c.flags & ALPHA != 0 && src.bpp != 32)
        || c.src.left < 0
        || c.src.top < 0
        || c.src.right <= c.src.left
        || c.src.bottom <= c.src.top
        || c.src.right as usize > src.width
        || c.src.bottom as usize > src.height
    {
        return reject(ERROR_INVALID_PARAMETER);
    }
    let (Some(w), Some(h)) = (
        c.dst.right.checked_sub(c.dst.left),
        c.dst.bottom.checked_sub(c.dst.top),
    ) else {
        return reject(ERROR_INVALID_PARAMETER);
    };
    let (sw, sh) = (c.src.right - c.src.left, c.src.bottom - c.src.top);
    let (w, h) = if c.flags & TRUE_SIZE != 0 {
        (sw, sh)
    } else {
        (w, h)
    };
    let (Some(x), Some(y)) = (
        Axis::new(sw, w, c.left, c.right, c.flags),
        Axis::new(sh, h, c.top, c.bottom, c.flags),
    ) else {
        return reject(ERROR_INVALID_PARAMETER);
    };

    let Some((x0, y0, dw, dh)) = dc.device_transfer(c.dst.left, c.dst.top, w, h) else {
        return FALSE;
    };
    let left = x0 as i64 + dw.min(0) as i64;
    let top = y0 as i64 + dh.min(0) as i64;
    let width = dw.unsigned_abs() as i64;
    let height = dh.unsigned_abs() as i64;
    let mut l = left.max(0);
    let mut t = top.max(0);
    let mut r = (left + width).min(dst.width as i64);
    let mut b = (top + height).min(dst.height as i64);
    if c.clip.right > c.clip.left && c.clip.bottom > c.clip.top {
        let a = dc.device_edge(POINT {
            x: c.clip.left,
            y: c.clip.top,
        });
        let z = dc.device_edge(POINT {
            x: c.clip.right,
            y: c.clip.bottom,
        });
        l = l.max(a.x.min(z.x) as i64);
        t = t.max(a.y.min(z.y) as i64);
        r = r.min(a.x.max(z.x) as i64);
        b = b.min(a.y.max(z.y) as i64);
    }
    if l >= r || t >= b {
        return TRUE;
    }
    let Some(count) = (r - l).checked_mul(b - t).filter(|&n| n <= 1 << 24) else {
        return reject(err::ERROR_NOT_ENOUGH_MEMORY);
    };
    let mut pixels = Vec::new();
    if pixels.try_reserve_exact(count as usize).is_err() {
        return reject(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    // Snapshot before modifying the target. A caller may have selected the
    // same bitmap as both source and destination.
    for row in t..b {
        let v = if dh < 0 {
            height - 1 - (row - top)
        } else {
            row - top
        };
        let sy = c.src.top + y.at(v * h as i64 / height);
        for col in l..r {
            let (dx, dy) = (col as i32, row as i32);
            if !dc.accepts(dx, dy) {
                continue;
            }
            let u = if dw < 0 {
                width - 1 - (col - left)
            } else {
                col - left
            };
            let sx = c.src.left + x.at(u * w as i64 / width);
            let Some(mut pixel) = src.get_rgba(sx, sy) else {
                return reject(ERROR_INVALID_PARAMETER);
            };
            if c.flags & KEY != 0 && rgba_to_colorref(pixel) == (c.transparent & 0xffffff) {
                continue;
            }
            if c.flags & ALPHA != 0 {
                let Some(old) = dst.get_rgba(dx, dy) else {
                    return reject(ERROR_INVALID_PARAMETER);
                };
                let inverse = 255 - pixel[3] as u32;
                for i in 0..4 {
                    pixel[i] =
                        pixel[i].saturating_add(((old[i] as u32 * inverse + 127) / 255) as u8);
                }
            }
            pixels.push((dx, dy, pixel));
        }
    }
    for (dx, dy, rgba) in pixels {
        if !dc.bounds.write_pixel(dst, dx, dy, rgba) {
            return reject(ERROR_INVALID_PARAMETER);
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins_tile_transparency_and_unaligned_command() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let src = CreateBitmap(
                4,
                1,
                1,
                32,
                [0xffff0000u32, 0xff00ff00, 0xff0000ff, 0xffffffff]
                    .as_ptr()
                    .cast(),
            );
            let dst = CreateBitmap(7, 1, 1, 32, std::ptr::null());
            let old = SelectObject(dc, dst);
            assert_ne!(old, 0);
            let mut command = Command {
                signature: SIGNATURE,
                version: 1,
                operation: 9,
                dc,
                image: src,
                src: GdiRect {
                    right: 4,
                    bottom: 1,
                    ..Default::default()
                },
                dst: GdiRect {
                    right: 7,
                    bottom: 1,
                    ..Default::default()
                },
                flags: TILE | KEY,
                left: 1,
                right: 1,
                transparent: 0x00ff00,
                ..Default::default()
            };
            let mut data = [0u8; 113];
            let p = data.as_mut_ptr().add(1);
            p.cast::<Command>().write_unaligned(command);
            assert_eq!(GdiDrawStream(dc, 111, p), FALSE);
            assert_eq!(GdiDrawStream(dc, 112, p), TRUE);
            assert_eq!(
                [0, 1, 2, 3, 4, 5, 6].map(|x| GetPixel(dc, x, 0)),
                [0xff, 0, 0xff0000, 0, 0xff0000, 0, 0xffffff]
            );
            command.left = 5;
            p.cast::<Command>().write_unaligned(command);
            assert_eq!(GdiDrawStream(dc, 112, p), FALSE);
            assert_eq!(GetPixel(dc, 6, 0), 0xffffff);
            SelectObject(dc, old);
            DeleteObject(src);
            DeleteObject(dst);
            DeleteDC(dc);
        }
    }
}
