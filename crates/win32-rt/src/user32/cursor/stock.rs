//! Original geometric artwork for the seven public IDI_* stock icons.
//! Native views can use their platform representations. A memory DC,
//! GetIconInfo or DrawCaption needs a stable BGRA image and AND mask.

use super::*;

const INK: u32 = 0x203851;
const BLUE: u32 = 0x2467ba;
const SKY: u32 = 0x7ec5ef;
const WHITE: u32 = 0xf8fbff;
const RED: u32 = 0xd13c46;
const GOLD: u32 = 0xfbc045;

// Pixel centers are sampled on a 64-unit logical canvas. None means
// completely transparent. RGB samples are averaged before applying alpha.
fn pixel(id: u16, x: i32, y: i32) -> Option<u32> {
    let rect = |l, t, r, b| x >= l && x < r && y >= t && y < b;
    let disk = |cx: i32, cy: i32, r: i32| (x - cx).pow(2) + (y - cy).pow(2) <= r * r;
    let dx = (x - 32).abs();
    let dy = (y - 32).abs();
    match id {
        32512 => {
            // Application window with a title bar, sidebar and content.
            if !rect(2, 8, 62, 56) {
                return None;
            }
            if !rect(5, 11, 59, 53) {
                return Some(INK);
            }
            if y < 20 {
                return Some(if rect(48, 13, 56, 18) || rect(8, 13, 14, 18) {
                    WHITE
                } else {
                    BLUE
                });
            }
            if x < 19 {
                return Some(SKY);
            }
            if rect(23, 25, 53, 29) || rect(23, 34, 50, 37) || rect(23, 42, 40, 45) {
                Some(BLUE)
            } else {
                Some(WHITE)
            }
        }
        32513 | 32514 | 32516 => {
            if !disk(32, 32, 29) {
                return None;
            }
            if !disk(32, 32, 26) {
                return Some(if id == 32513 { 0x972c37 } else { 0x184777 });
            }
            let glyph = match id {
                32513 => dx <= 14 && dy <= 14 && (dx - dy).abs() <= 4,
                32514 => {
                    (disk(32, 25, 12) && !disk(32, 25, 5) && (y <= 25 || x >= 32))
                        || rect(29, 32, 36, 40)
                        || disk(32, 47, 4)
                }
                _ => {
                    disk(32, 17, 4)
                        || rect(29, 26, 36, 47)
                        || rect(23, 25, 36, 30)
                        || rect(23, 45, 42, 50)
                }
            };
            Some(if glyph {
                WHITE
            } else if id == 32513 {
                RED
            } else {
                BLUE
            })
        }
        32515 => {
            // Warning triangle and exclamation.
            if !(4..=57).contains(&y) || dx * 18 > (y - 3) * 10 {
                return None;
            }
            if y > 53 || dx * 18 > (y - 10) * 10 || rect(29, 22, 36, 40) || disk(32, 47, 4) {
                Some(INK)
            } else {
                Some(GOLD)
            }
        }
        32517 => {
            if !rect(6, 6, 58, 58) || (30..34).contains(&x) || (30..34).contains(&y) {
                return None;
            }
            Some(match (x < 32, y < 32) {
                (true, true) => BLUE,
                (false, true) => SKY,
                (true, false) => 0x1e497d,
                (false, false) => 0x348dca,
            })
        }
        32518 => {
            let edge = |inset: i32| {
                dx + inset < 25 && y >= 4 + dx / 4 + inset && y <= 60 - (dx * dx) / 20 - inset
            };
            if !edge(0) {
                return None;
            }
            Some(if !edge(3) {
                INK
            } else if (x < 32) == (y < 30) {
                BLUE
            } else {
                GOLD
            })
        }
        _ => None,
    }
}

fn raster(id: u16, w: u32, h: u32, shared: bool) -> IconData {
    let (width, height) = (w as usize, h as usize);
    let stride = width.div_ceil(16) * 2;
    let mut bgra_pixels = vec![0u8; width * height * 4];
    let mut and_mask = vec![0u8; stride * height];
    for y in 0..height {
        for x in 0..width {
            let mut sums = [0u32; 3];
            let mut covered = 0;
            for v in [1, 3] {
                for u in [1, 3] {
                    let sx = ((4 * x + u) * 16 / width) as i32;
                    let sy = ((4 * y + v) * 16 / height) as i32;
                    if let Some(rgb) = pixel(id, sx, sy) {
                        for (i, sum) in sums.iter_mut().enumerate() {
                            *sum += (rgb >> (i * 8)) & 255;
                        }
                        covered += 1;
                    }
                }
            }
            if covered == 0 {
                and_mask[y * stride + x / 8] |= 0x80 >> (x % 8);
                continue;
            }
            let at = (y * width + x) * 4;
            for (i, sum) in sums.into_iter().enumerate() {
                bgra_pixels[at + i] = ((sum + covered / 2) / covered) as u8;
            }
            bgra_pixels[at + 3] = ((covered * 255 + 2) / 4) as u8;
        }
    }
    IconData {
        origin: Some(icon_api::Origin::stock(id)),
        alpha: true,
        mono_xor: None,
        f_icon: true,
        x_hotspot: w / 2,
        y_hotspot: h / 2,
        width: w,
        height: h,
        bpp: 32,
        is_png: false,
        raw_data: Vec::new(),
        bgra_pixels,
        and_mask,
        shared,
    }
}

pub(super) fn load(id: u16, cx: i32, cy: i32, flags: u32) -> usize {
    if !(0..=1024).contains(&cx) || !(0..=1024).contains(&cy) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let w = if cx == 0 { 32 } else { cx as u32 };
    let h = if cy == 0 { 32 } else { cy as u32 };
    let shared = flags & LR_SHARED != 0;
    if !shared {
        return icon_api::install_image(raster(id, w, h, false));
    }
    let key = SharedPeResourceKey {
        inst: 0,
        is_icon: true,
        res_id: SharedResKeyId::Int(id),
        want_w: w,
        want_h: h,
    };
    if let Some(cached) = shared_pe_resources().lock().unwrap().get(&key).copied() {
        return cached;
    }
    let data = raster(id, w, h, true);
    let mut cache = shared_pe_resources().lock().unwrap();
    *cache.entry(key).or_insert_with(|| {
        let handle = if w == 32 && h == 32 {
            SYSTEM_ICON_BASE + id as usize
        } else {
            NEXT_ICON.fetch_add(4, Ordering::Relaxed)
        };
        icons().lock().unwrap().insert(handle, data);
        handle
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_icon_rasters_have_distinct_pixels_masks_and_shared_ownership() {
        use std::collections::HashSet;
        use std::ptr::null_mut;
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut seen = HashSet::new();
        unsafe {
            for id in 32512u16..=32518 {
                let icon = LoadIconW(null_mut(), id as LPCWSTR);
                assert_ne!(icon, 0);
                assert_eq!(LoadIconA(null_mut(), id as LPCSTR), icon);
                let (w, h, bytes, mask, depth) = icon_frame(icon).unwrap();
                assert_eq!((w, h, depth), (32, 32, 32));
                assert!(bytes.chunks_exact(4).any(|p| p[3] == 255));
                for (i, p) in bytes.chunks_exact(4).enumerate() {
                    assert_eq!(mask[i / 8] & (0x80 >> (i % 8)) != 0, p[3] == 0);
                }
                assert!(seen.insert(bytes));
                let private = LoadImageW(null_mut(), id as LPCWSTR, 1, 32, 32, 0);
                assert_ne!(private, icon);
                assert_eq!(DestroyIcon(private), TRUE);
                assert!(icon_frame(private).is_none());
                assert_eq!(DestroyIcon(icon), TRUE);
                assert!(icon_frame(icon).is_some());
                let small = copy_icon_resized(icon, 13, 15);
                assert_eq!(icon_dimensions(small), Some((13, 15)));
                assert_eq!(DestroyIcon(small), TRUE);
            }
            assert_eq!(
                LoadImageW(null_mut(), 32512 as LPCWSTR, 1, 1025, 8, LR_SHARED),
                0
            );
        }
    }
}
