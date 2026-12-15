//! Cursors: system/custom HCURSORs, SetCursor, ShowCursor's display
//! counter, GetCursorPos/SetCursorPos, ClipCursor, and "relative mode"
//! (mouselook).
//!
//! Relative mode is entered while the cursor is hidden (ShowCursor count
//! < 0 or a blank/NULL cursor is set), our window is active, and raw mouse
//! input is registered. The pointer is then detached from the mouse
//! (`CGAssociateMouseAndMouseCursorPosition(false)`), raw deltas keep
//! flowing, and `SetCursorPos` only moves a virtual cursor (no physical
//! warp, which would stall input for ~250 ms on macOS).

use super::*;
use crate::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Premultiplied RGBA8 custom cursor bitmap and hotspot for native `NSCursor` rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomCursorImage {
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    /// Premultiplied RGBA8 top-down pixels (`width * height * 4` bytes).
    pub rgba: Arc<[u8]>,
}

/// What a cursor handle looks like on the native side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    Arrow,
    IBeam,
    Wait,
    Cross,
    Hand,
    SizeNWSE,
    SizeNESW,
    SizeWE,
    SizeNS,
    SizeAll,
    No,
    /// Fully transparent custom cursor (AW2 creates one to hide the pointer).
    Blank,
    /// Custom bitmap cursor rendered via native `NSCursor::initWithImage_hotSpot`.
    Custom(CustomCursorImage),
}

#[derive(Clone, Debug)]
struct Cursor {
    shape: Shape,
}

const SYSTEM_BASE: usize = 0x0006_0000;

fn cursors() -> &'static Mutex<HashMap<usize, Cursor>> {
    static C: std::sync::OnceLock<Mutex<HashMap<usize, Cursor>>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn without_cursor_shapes(action: impl FnOnce() -> Option<bool>) -> Option<bool> {
    let shapes = cursors().try_lock().ok()?;
    if !shapes.is_empty() {
        return Some(false);
    }
    action()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum SharedResKeyId {
    Int(u16),
    Str(String),
}

impl From<&IconResId> for SharedResKeyId {
    fn from(id: &IconResId) -> Self {
        match id {
            IconResId::Int(n) => Self::Int(*n),
            IconResId::Str(s) => Self::Str(s.to_ascii_uppercase()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SharedPeResourceKey {
    inst: usize,
    is_icon: bool,
    res_id: SharedResKeyId,
    want_w: u32,
    want_h: u32,
}

fn shared_pe_resources() -> &'static Mutex<HashMap<SharedPeResourceKey, usize>> {
    static S: std::sync::OnceLock<Mutex<HashMap<SharedPeResourceKey, usize>>> =
        std::sync::OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

fn system_shape(id: u16) -> Option<Shape> {
    Some(match id {
        32512 => Shape::Arrow,     // IDC_ARROW
        32513 => Shape::IBeam,     // IDC_IBEAM
        32514 => Shape::Wait,      // IDC_WAIT
        32515 => Shape::Cross,     // IDC_CROSS
        32516 => Shape::Arrow,     // IDC_UPARROW
        32642 => Shape::SizeNWSE,  // IDC_SIZENWSE
        32643 => Shape::SizeNESW,  // IDC_SIZENESW
        32644 => Shape::SizeWE,    // IDC_SIZEWE
        32645 => Shape::SizeNS,    // IDC_SIZENS
        32646 => Shape::SizeAll,   // IDC_SIZEALL
        32648 => Shape::No,        // IDC_NO
        32649 => Shape::Hand,      // IDC_HAND
        32650 => Shape::Wait,      // IDC_APPSTARTING
        32651 => Shape::Arrow,     // IDC_HELP
        _ => return None,
    })
}

const RT_CURSOR: u16 = 1;
const RT_GROUP_CURSOR: u16 = 12;

fn bgra_to_premul_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = vec![0u8; bgra.len()];
    for (src, dst) in bgra.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
        let a = src[3] as u16;
        dst[0] = ((src[2] as u16 * a + 127) / 255) as u8;
        dst[1] = ((src[1] as u16 * a + 127) / 255) as u8;
        dst[2] = ((src[0] as u16 * a + 127) / 255) as u8;
        dst[3] = src[3];
    }
    rgba
}

fn shape_from_icon_data(icon: &IconData) -> Shape {
    let all_transparent = !icon.bgra_pixels.is_empty()
        && icon.bgra_pixels.chunks_exact(4).all(|px| px[3] == 0);
    if all_transparent {
        return Shape::Blank;
    }
    let rgba = bgra_to_premul_rgba(&icon.bgra_pixels);
    Shape::Custom(CustomCursorImage {
        width: icon.width,
        height: icon.height,
        hotspot_x: icon.x_hotspot,
        hotspot_y: icon.y_hotspot,
        rgba: Arc::from(rgba),
    })
}

/// Resample decoded icon/cursor pixels and 1bpp DDB AND mask to `(new_w, new_h)`
/// and scale the hotspot proportionally when dimensions differ.
fn resize_icon_data(icon: &mut IconData, new_w: u32, new_h: u32) {
    let dst_w = new_w.clamp(1, 1024);
    let dst_h = new_h.clamp(1, 1024);
    let src_w = icon.width;
    let src_h = icon.height;
    if src_w == 0 || src_h == 0 || (src_w == dst_w && src_h == dst_h) {
        return;
    }

    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    let mut new_bgra = vec![0u8; dw * dh * 4];
    if icon.bgra_pixels.len() == sw * sh * 4 {
        if icon.bpp <= 1 {
            // Preserve crisp 1bpp monochrome edges (black/white/transparent/invert).
            for dy in 0..dh {
                let sy = (dy * sh) / dh;
                for dx in 0..dw {
                    let sx = (dx * sw) / dw;
                    let s = (sy * sw + sx) * 4;
                    let d = (dy * dw + dx) * 4;
                    new_bgra[d..d + 4].copy_from_slice(&icon.bgra_pixels[s..s + 4]);
                }
            }
        } else {
            // Premultiplied-alpha bilinear filtering avoids dark fringes at transparent edges.
            let sample = |x: usize, y: usize| -> [f64; 4] {
                let o = (y * sw + x) * 4;
                let a = icon.bgra_pixels[o + 3] as f64;
                let af = a / 255.0;
                [
                    icon.bgra_pixels[o] as f64 * af,
                    icon.bgra_pixels[o + 1] as f64 * af,
                    icon.bgra_pixels[o + 2] as f64 * af,
                    a,
                ]
            };
            for dy in 0..dh {
                let fy = ((dy as f64 + 0.5) * (sh as f64) / (dh as f64) - 0.5)
                    .clamp(0.0, (sh - 1) as f64);
                let y0 = fy.floor() as usize;
                let y1 = (y0 + 1).min(sh - 1);
                let wy = fy - y0 as f64;
                for dx in 0..dw {
                    let fx = ((dx as f64 + 0.5) * (sw as f64) / (dw as f64) - 0.5)
                        .clamp(0.0, (sw - 1) as f64);
                    let x0 = fx.floor() as usize;
                    let x1 = (x0 + 1).min(sw - 1);
                    let wx = fx - x0 as f64;

                    let p00 = sample(x0, y0);
                    let p10 = sample(x1, y0);
                    let p01 = sample(x0, y1);
                    let p11 = sample(x1, y1);
                    let w00 = (1.0 - wx) * (1.0 - wy);
                    let w10 = wx * (1.0 - wy);
                    let w01 = (1.0 - wx) * wy;
                    let w11 = wx * wy;

                    let pb = p00[0] * w00 + p10[0] * w10 + p01[0] * w01 + p11[0] * w11;
                    let pg = p00[1] * w00 + p10[1] * w10 + p01[1] * w01 + p11[1] * w11;
                    let pr = p00[2] * w00 + p10[2] * w10 + p01[2] * w01 + p11[2] * w11;
                    let a = p00[3] * w00 + p10[3] * w10 + p01[3] * w01 + p11[3] * w11;

                    let out_a = a.round().clamp(0.0, 255.0) as u8;
                    let d = (dy * dw + dx) * 4;
                    if out_a == 0 {
                        new_bgra[d..d + 4].copy_from_slice(&[0, 0, 0, 0]);
                    } else {
                        let inv = 255.0 / a;
                        new_bgra[d] = (pb * inv).round().clamp(0.0, 255.0) as u8;
                        new_bgra[d + 1] = (pg * inv).round().clamp(0.0, 255.0) as u8;
                        new_bgra[d + 2] = (pr * inv).round().clamp(0.0, 255.0) as u8;
                        new_bgra[d + 3] = out_a;
                    }
                }
            }
        }
    }

    let src_and_stride = ((sw + 15) & !15) / 8;
    let dst_and_stride = ((dw + 15) & !15) / 8;
    let mut new_and = vec![0u8; dst_and_stride * dh];
    if icon.and_mask.len() == src_and_stride * sh {
        for dy in 0..dh {
            let sy = (dy * sh) / dh;
            for dx in 0..dw {
                let sx = (dx * sw) / dw;
                let bit = (icon.and_mask[sy * src_and_stride + sx / 8] >> (7 - (sx % 8))) & 1;
                if bit != 0 {
                    new_and[dy * dst_and_stride + dx / 8] |= 1u8 << (7 - (dx % 8));
                }
            }
        }
    } else {
        for dy in 0..dh {
            for dx in 0..dw {
                if new_bgra[(dy * dw + dx) * 4 + 3] == 0 {
                    new_and[dy * dst_and_stride + dx / 8] |= 1u8 << (7 - (dx % 8));
                }
            }
        }
    }

    if icon.f_icon {
        icon.x_hotspot = dst_w / 2;
        icon.y_hotspot = dst_h / 2;
    } else {
        let scale_hot = |hot: u32, src_dim: u32, dst_dim: u32| -> u32 {
            let scaled =
                ((hot as u64) * (dst_dim as u64) + (src_dim as u64) / 2) / (src_dim as u64);
            (scaled as u32).min(dst_dim.saturating_sub(1))
        };
        icon.x_hotspot = scale_hot(icon.x_hotspot, src_w, dst_w);
        icon.y_hotspot = scale_hot(icon.y_hotspot, src_h, dst_h);
    }
    if let Some(xor) = icon.mono_xor.as_mut() {
        *xor = icon_api::scale_plane(xor, sw, sh, dw, dh);
    }
    icon.width = dst_w;
    icon.height = dst_h;
    icon.bgra_pixels = new_bgra;
    icon.and_mask = new_and;
}

/// Parse an `RT_GROUP_CURSOR` directory (`NEWHEADER` + `RESDIR` entries, 14 bytes each).
fn parse_group_cursor_dir(bytes: &[u8]) -> Vec<GrpIconDirEntry> {
    if bytes.len() < 6 {
        return Vec::new();
    }
    let res_type = u16::from_le_bytes([bytes[2], bytes[3]]);
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if res_type != 2 || count == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count.min(64));
    for i in 0..count {
        let off = 6 + i * 14;
        if off + 14 > bytes.len() {
            break;
        }
        // CURSORRESDIR: wWidth (u16), wHeight (u16; often 2*height for monochrome),
        // wPlanes (u16), wBitCount (u16), dwBytesInRes (u32), nID (u16).
        let w = u16::from_le_bytes([bytes[off], bytes[off + 1]]) as u32;
        let raw_h = u16::from_le_bytes([bytes[off + 2], bytes[off + 3]]) as u32;
        let h = if raw_h == w * 2 && w > 0 { w } else { raw_h.max(1) };
        let bpp = u16::from_le_bytes([bytes[off + 6], bytes[off + 7]]);
        let icon_id = u16::from_le_bytes([bytes[off + 12], bytes[off + 13]]);
        out.push(GrpIconDirEntry {
            width: w.max(1),
            height: h,
            bpp: if bpp == 0 { 1 } else { bpp },
            icon_id,
        });
    }
    out
}

fn load_cursor_impl(inst: usize, name: *const u16, ansi: bool, cx: i32, cy: i32, flags: u32) -> usize {
    let Some(res_id) = (unsafe { icon_res_id(name, ansi) }) else {
        set_error(e::INVALID_PARAMETER);
        return 0;
    };

    if inst == 0 {
        if let IconResId::Int(id) = res_id {
            if system_shape(id).is_some() {
                return stock_cursor::load(id, cx, cy, flags);
            }
        }
        set_error(e::RESOURCE_NAME_NOT_FOUND);
        return 0;
    }

    let want_w = if cx > 0 {
        cx as u32
    } else if (flags & LR_DEFAULTSIZE) != 0 {
        32
    } else {
        0
    };
    let want_h = if cy > 0 {
        cy as u32
    } else if (flags & LR_DEFAULTSIZE) != 0 {
        32
    } else {
        0
    };
    let shared = (flags & LR_SHARED) != 0;
    let cache_key = SharedPeResourceKey {
        inst,
        is_icon: false,
        res_id: SharedResKeyId::from(&res_id),
        want_w,
        want_h,
    };
    if shared {
        if let Some(&cached) = shared_pe_resources().lock().unwrap().get(&cache_key) {
            if cursors().lock().unwrap().contains_key(&cached) {
                return cached;
            }
        }
    }

    let Some(pe) = (unsafe { PeImageView::from_hinstance(inst) }) else {
        set_error(e::RESOURCE_TYPE_NOT_FOUND);
        return 0;
    };

    let Some(group_bytes) = (unsafe { pe.find_resource_data(RT_GROUP_CURSOR, &res_id) }) else {
        set_error(e::RESOURCE_NAME_NOT_FOUND);
        return 0;
    };
    let entries = parse_group_cursor_dir(group_bytes);
    if entries.is_empty() {
        set_error(1812); // ERROR_RESOURCE_DATA_NOT_FOUND
        return 0;
    }

    let ranked = rank_group_icon_entries(&entries, want_w, want_h);
    for entry in ranked {
        let Some(cur_bytes) = (unsafe { pe.find_resource_data(RT_CURSOR, &IconResId::Int(entry.icon_id)) }) else {
            continue;
        };
        // RT_CURSOR payload starts with 4-byte LOCALHEADER { WORD xHotSpot; WORD yHotSpot; }
        // followed by a DIB (BITMAPINFOHEADER + XOR/AND masks) or PNG image.
        if cur_bytes.len() < 8 {
            continue;
        }
        let x_hot = u16::from_le_bytes([cur_bytes[0], cur_bytes[1]]) as u32;
        let y_hot = u16::from_le_bytes([cur_bytes[2], cur_bytes[3]]) as u32;
        if let Some(mut icon_data) = decode_icon_resource_bytes(
            &cur_bytes[4..],
            false,
            entry.width,
            entry.height,
            entry.bpp,
            shared,
        ) {
            icon_data.origin = Some(icon_api::Origin::new(inst, &res_id));
            icon_data.x_hotspot = x_hot;
            icon_data.y_hotspot = y_hot;
            let target_w = if want_w > 0 { want_w } else { icon_data.width };
            let target_h = if want_h > 0 { want_h } else { icon_data.height };
            resize_icon_data(&mut icon_data, target_w, target_h);
            let shape = shape_from_icon_data(&icon_data);
            let final_w = icon_data.width;
            let final_h = icon_data.height;
            let final_x_hot = icon_data.x_hotspot;
            let final_y_hot = icon_data.y_hotspot;
            let hc = NEXT_ICON.fetch_add(4, Ordering::Relaxed);
            cursors().lock().unwrap().insert(hc, Cursor { shape });
            icons().lock().unwrap().insert(hc, icon_data);
            if shared {
                let winner = {
                    let mut cache = shared_pe_resources().lock().unwrap();
                    match cache.entry(cache_key) {
                        std::collections::hash_map::Entry::Occupied(e) => *e.get(),
                        std::collections::hash_map::Entry::Vacant(v) => {
                            v.insert(hc);
                            hc
                        }
                    }
                };
                if winner != hc {
                    cursors().lock().unwrap().remove(&hc);
                    icons().lock().unwrap().remove(&hc);
                    return winner;
                }
            }
            log::debug!(
                "user32: loaded PE .rsrc cursor from {inst:#x} ({final_w}x{final_h} hot=({final_x_hot},{final_y_hot})) -> {hc:#x}",
            );
            return hc;
        }
    }

    set_error(1812); // ERROR_RESOURCE_DATA_NOT_FOUND
    0
}

pub unsafe extern "win64" fn LoadCursorA(inst: HINSTANCE, name: LPCSTR) -> usize {
    load_cursor_impl(inst as usize, name as *const u16, true, 32, 32, LR_DEFAULTSIZE | LR_SHARED)
}

pub unsafe extern "win64" fn LoadCursorW(inst: HINSTANCE, name: LPCWSTR) -> usize {
    load_cursor_impl(inst as usize, name, false, 32, 32, LR_DEFAULTSIZE | LR_SHARED)
}

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const LR_DEFAULTSIZE: u32 = 0x0040;
const LR_SHARED: u32 = 0x8000;

mod extract;
pub(crate) use extract::{file_icon, icon_group_by_image, icon_group_index, icon_previews};
pub use extract::{PrivateExtractIconExA, PrivateExtractIconExW, PrivateExtractIconsA, PrivateExtractIconsW};
// @exports PrivateExtractIconExA PrivateExtractIconExW PrivateExtractIconsA PrivateExtractIconsW
mod icon_api;
mod image_file;
mod stock;
mod stock_cursor;
pub(crate) mod rle;
mod copy;
mod dupl387;
pub(crate) use dupl387::duplication_cursor;
pub use image_file::{LoadCursorFromFileA, LoadCursorFromFileW};
// @exports LoadCursorFromFileA LoadCursorFromFileW
pub use crate::misc::gdi32::{DrawIcon, DrawIconEx};
// @exports DrawIcon DrawIconEx
pub use icon_api::{CreateIconFromResource, GetIconInfoExA, GetIconInfoExW, LookupIconIdFromDirectory, LookupIconIdFromDirectoryEx};
// @exports CreateIconFromResource GetIconInfoExA GetIconInfoExW LookupIconIdFromDirectory LookupIconIdFromDirectoryEx

const SYSTEM_ICON_BASE: usize = 0x0008_0000;
// Both handle types index icons(). A single sequence prevents a long
// series of cursor allocations from colliding with existing system icons.
static NEXT_ICON: AtomicUsize = AtomicUsize::new(0x0008_8000);

#[derive(Clone, Debug)]
struct IconData {
    origin: Option<icon_api::Origin>,
    // A synthesized opacity byte is not a source alpha channel.
    alpha: bool,
    // GDI needs the exact XOR bit even for screen-invert pixels that
    // NSCursor can only show as opaque black.
    mono_xor: Option<Vec<u8>>,
    f_icon: bool,
    x_hotspot: u32,
    y_hotspot: u32,
    width: u32,
    height: u32,
    bpp: u16,
    /// True if `raw_data` holds PNG bytes rather than a DIB payload.
    is_png: bool,
    /// Raw resource payload (DIB starting with `BITMAPINFOHEADER`, or PNG bytes).
    raw_data: Vec<u8>,
    /// Decoded 32bpp top-down BGRA pixels (`width * height * 4` bytes).
    bgra_pixels: Vec<u8>,
    /// 1bpp top-down AND mask with 16-bit aligned rows (`((width + 15) & !15) / 8 * height`).
    and_mask: Vec<u8>,
    /// Shared system or `LR_SHARED` icons are not removed by `DestroyIcon`.
    shared: bool,
}

fn icons() -> &'static Mutex<super::meter::UserMap<usize, IconData>> {
    static I: std::sync::OnceLock<Mutex<super::meter::UserMap<usize, IconData>>> = std::sync::OnceLock::new();
    I.get_or_init(Default::default)
}

/// Compare intrinsic icon data for SHAreIconsEqual without converting
/// alpha-less 32-bit icons to RGB or exposing the backing object table.
/// The identity of the resource and the unused pad bits of a mask do not
/// affect the pixels. Cursor hotspots have no icon equivalent.
pub(crate) fn same_icon_data(a: usize, b: usize) -> bool {
    let table = icons().lock().unwrap_or_else(|e| e.into_inner());
    let (Some(a), Some(b)) = (table.get(&a), table.get(&b)) else { return false };
    if !a.f_icon || !b.f_icon || a.width != b.width || a.height != b.height
        || a.bpp != b.bpp || a.alpha != b.alpha || a.bgra_pixels != b.bgra_pixels {
        return false;
    }
    let equal_mask = |left: &[u8], right: &[u8]| {
        if left == right { return true; }
        let width = a.width as usize;
        let stride = width.div_ceil(16) * 2;
        if stride == 0 || left.len() != right.len() || left.len() != stride * a.height as usize {
            return false;
        }
        let full = width / 8;
        let rem = width % 8;
        left.chunks_exact(stride).zip(right.chunks_exact(stride)).all(|(l, r)| {
            l[..full] == r[..full] && (rem == 0 || (l[full] ^ r[full]) >> (8 - rem) == 0)
        })
    };
    equal_mask(&a.and_mask, &b.and_mask) && match (&a.mono_xor, &b.mono_xor) {
        (None, None) => true,
        (Some(x), Some(y)) => equal_mask(x, y),
        _ => false,
    }
}

/// Validate shell extension results as HICONs before accepting ownership.
pub(crate) fn icon_only_dimensions(handle: usize) -> Option<(u32, u32)> {
    let table = icons().lock().unwrap_or_else(|e| e.into_inner());
    let icon = table.get(&handle)?;
    icon.f_icon.then_some((icon.width, icon.height))
}

/// Static icon and cursor dimensions without materializing GDI bitmaps.
pub(crate) fn icon_dimensions(handle: usize) -> Option<(u32, u32)> {
    if let Some(icon) = icons().lock().unwrap().get(&handle) {
        return Some((icon.width, icon.height));
    }
    let cursor = cursors().lock().unwrap().get(&handle).cloned()?;
    match cursor.shape {
        Shape::Custom(bitmap) => Some((bitmap.width, bitmap.height)),
        _ => unsafe {
            Some((super::misc::GetSystemMetrics(13) as u32, super::misc::GetSystemMetrics(14) as u32))
        },
    }
}

/// Take a coherent copy for DrawIconEx. Release the icon lock before
/// touching the destination DC, including when using a shared stock icon.
pub(crate) fn icon_frame(handle: usize) -> Option<(u32, u32, Vec<u8>, Vec<u8>, u16)> {
    let table = icons().lock().unwrap_or_else(|e| e.into_inner());
    let icon = table.get(&handle)?;
    let mut color = icon.bgra_pixels.clone();
    if let Some(xor) = &icon.mono_xor {
        let width = icon.width as usize;
        let stride = width.div_ceil(16) * 2;
        for (i, px) in color.chunks_exact_mut(4).enumerate() {
            let x = i % width;
            let white = xor[(i / width) * stride + x / 8] & (0x80 >> (x % 8)) != 0;
            px[..3].fill(if white { 255 } else { 0 });
        }
    }
    let depth = if icon.bpp == 32 && !icon.alpha { 24 } else { icon.bpp };
    Some((icon.width, icon.height, color, icon.and_mask.clone(), depth))
}

// COMCTL32 ordinal 414 takes two optional in/out HICONs. Validate both
// before changing either. Preserve private handle identity and copy shared
// resources so other windows and the LR_SHARED cache keep their originals.
pub(crate) fn mirror_icon_pair(mut handles: [usize; 2]) -> Option<[usize; 2]> {
    if handles == [0, 0] {
        return None;
    }
    let mut table = icons().lock().unwrap_or_else(|e| e.into_inner());
    for &handle in &handles {
        if handle == 0 {
            continue;
        }
        let icon = table.get(&handle)?;
        let (w, h) = (icon.width as usize, icon.height as usize);
        let mask_stride = ((w + 15) & !15) / 8;
        if !icon.f_icon || w == 0 || h == 0
            || icon.bgra_pixels.len() != w.checked_mul(h)?.checked_mul(4)?
            || icon.and_mask.len() != mask_stride.checked_mul(h)?
        {
            return None;
        }
    }
    let original = handles;
    for (i, &handle) in original.iter().enumerate() {
        if handle == 0 {
            continue;
        }
        if i == 1 && handle == original[0] {
            handles[1] = handles[0];
            break;
        }
        if table[&handle].shared {
            let mut copy = table[&handle].clone();
            copy.shared = false;
            handles[i] = NEXT_ICON.fetch_add(4, Ordering::Relaxed);
            table.insert(handles[i], copy);
        }
        let icon = table.get_mut(&handles[i]).unwrap();
        let w = icon.width as usize;
        let mask_stride = ((w + 15) & !15) / 8;
        for (row, mask) in icon.bgra_pixels.chunks_exact_mut(w * 4)
            .zip(icon.and_mask.chunks_exact_mut(mask_stride))
        {
            // The mask is MSB-first and has 16-bit row padding. Reflect
            // exactly the visible columns, including the fourth BGRA byte.
            for x in 0..w / 2 {
                let other = w - x - 1;
                for c in 0..4 {
                    row.swap(x * 4 + c, other * 4 + c);
                }
                let a = 0x80 >> (x % 8);
                let b = 0x80 >> (other % 8);
                if (mask[x / 8] & a != 0) != (mask[other / 8] & b != 0) {
                    mask[x / 8] ^= a;
                    mask[other / 8] ^= b;
                }
            }
        }
        if let Some(xor) = &mut icon.mono_xor {
            for row in xor.chunks_exact_mut(mask_stride) {
                for x in 0..w / 2 {
                    let other = w - x - 1;
                    let a = 0x80 >> (x % 8);
                    let b = 0x80 >> (other % 8);
                    if (row[x / 8] & a != 0) != (row[other / 8] & b != 0) {
                        row[x / 8] ^= a;
                        row[other / 8] ^= b;
                    }
                }
            }
        }
        // Never hand an old PNG or DIB to a renderer after reflection.
        icon.is_png = false;
        icon.raw_data.clear();
        icon.origin = None;
    }
    Some(handles)
}

/// Decoded icon representation handed to the native UI backend for `STATIC` (`SS_ICON`) controls.
#[derive(Clone, Debug)]
pub enum IconPayload {
    /// Standard Windows system icon ID (`IDI_APPLICATION = 32512`..=`IDI_SHIELD = 32518`).
    Stock(u16),
    /// Raw PNG bytes from a Vista+ icon resource.
    Png(Vec<u8>),
    /// Decoded 32bpp top-down BGRA pixels (`width * height * 4`).
    Bgra { width: u32, height: u32, pixels: Vec<u8> },
}

/// Snapshot an `HICON` handle for native rendering (e.g. `SS_ICON` / `STM_SETICON`).
pub fn icon_payload(hicon: usize) -> Option<IconPayload> {
    if hicon == 0 {
        return None;
    }
    if hicon >= SYSTEM_ICON_BASE && hicon < SYSTEM_ICON_BASE + 0x8000 {
        let id = (hicon - SYSTEM_ICON_BASE) as u16;
        if is_stock_icon_id(id) {
            return Some(IconPayload::Stock(id));
        }
    }
    let tbl = icons().lock().unwrap_or_else(|e| e.into_inner());
    let data = tbl.get(&hicon)?;
    if data.is_png && !data.raw_data.is_empty() {
        Some(IconPayload::Png(data.raw_data.clone()))
    } else if data.width > 0 && data.height > 0 && data.bgra_pixels.len() >= (data.width as usize) * (data.height as usize) * 4 {
        Some(IconPayload::Bgra {
            width: data.width,
            height: data.height,
            pixels: data.bgra_pixels.clone(),
        })
    } else {
        None
    }
}

#[derive(Clone, Debug)]
pub(crate) enum IconResId {
    Int(u16),
    Str(String),
}

unsafe fn icon_res_id(name: *const u16, ansi: bool) -> Option<IconResId> {
    if name.is_null() {
        return None;
    }
    if is_int_resource(name) {
        return Some(IconResId::Int(name as usize as u16));
    }
    let s = super::guest::text(name.cast(), ansi, 32768)?;
    if let Some(n) = s.strip_prefix('#').and_then(|v| v.parse::<u16>().ok()) {
        return Some(IconResId::Int(n));
    }
    Some(IconResId::Str(s))
}

fn is_stock_icon_id(id: u16) -> bool {
    (32512..=32518).contains(&id)
}

/// Bounds-checked reader over a mapped PE32/PE32+ image in guest memory.
struct PeImageView {
    // Hold a tagged LoadLibraryEx datafile mapping until the last read.
    _mapping: Option<Arc<dyn Send + Sync>>,
    base: usize,
    image_size: usize,
    rsrc_rva: usize,
    rsrc_size: usize,
}

impl PeImageView {
    unsafe fn from_hinstance(handle: usize) -> Option<Self> {
        use crate::kernel32::memory::inaccessible;
        let (base, bound, mapping) = if handle & 3 != 0 {
            let (base, bound, guard) = crate::try_loader()?.datafile_mapping(handle)?;
            (base, bound, Some(guard))
        } else {
            let bound = crate::try_loader()
                .and_then(|loader| loader.module_image_info(handle))
                .map(|(size, _)| size as usize)
                .or_else(|| crate::heap::size(handle as *mut _))
                .unwrap_or(usize::MAX);
            (handle, bound, None)
        };
        if base < 0x10000 || bound < 64 || inaccessible(base, 64, false).is_some() {
            return None;
        }
        let mz = (base as *const u16).read_unaligned();
        if mz != 0x5A4D {
            return None;
        }
        let e_lfanew = ((base + 0x3C) as *const u32).read_unaligned() as usize;
        if !(0x40..=0x0010_0000).contains(&e_lfanew) {
            return None;
        }
        let nt = base.checked_add(e_lfanew)?;
        if e_lfanew + 24 > bound || inaccessible(nt, 24, false).is_some() {
            return None;
        }
        let sig = (nt as *const u32).read_unaligned();
        if sig != 0x0000_4550 {
            return None;
        }
        let file_hdr = nt + 4;
        let opt_size = ((file_hdr + 16) as *const u16).read_unaligned() as usize;
        let opt = file_hdr + 20;
        if opt_size < 96 || e_lfanew + 24 + opt_size > bound
            || inaccessible(opt, opt_size, false).is_some()
        {
            return None;
        }
        let magic = (opt as *const u16).read_unaligned();
        let (num_rva_off, data_dir_off) = match magic {
            0x20B => (108usize, 112usize), // PE32+
            0x10B => (92usize, 96usize),   // PE32
            _ => return None,
        };
        if opt_size < data_dir_off + 24 {
            return None;
        }
        let image_size = ((opt + 56) as *const u32).read_unaligned() as usize;
        let min_hdr = e_lfanew.checked_add(24)?.checked_add(opt_size)?;
        if image_size < min_hdr || image_size > bound || base.checked_add(image_size).is_none() {
            return None;
        }
        let num_dirs = ((opt + num_rva_off) as *const u32).read_unaligned() as usize;
        if num_dirs <= 2 {
            return None;
        }
        let rsrc_dir_ptr = opt + data_dir_off + 2 * 8;
        let rsrc_rva = (rsrc_dir_ptr as *const u32).read_unaligned() as usize;
        let rsrc_size = ((rsrc_dir_ptr + 4) as *const u32).read_unaligned() as usize;
        if rsrc_rva == 0 || rsrc_size < 16 || rsrc_rva.checked_add(rsrc_size)? > image_size {
            return None;
        }
        if inaccessible(base + rsrc_rva, rsrc_size, false).is_some() {
            return None;
        }
        Some(Self { _mapping: mapping, base, image_size, rsrc_rva, rsrc_size })
    }

    unsafe fn slice_rva(&self, rva: usize, len: usize) -> Option<&[u8]> {
        let end = rva.checked_add(len)?;
        if end > self.image_size
            || crate::kernel32::memory::inaccessible(self.base + rva, len, false).is_some()
        {
            return None;
        }
        Some(std::slice::from_raw_parts((self.base + rva) as *const u8, len))
    }

    unsafe fn rsrc_u16(&self, off: usize) -> Option<u16> {
        let end = off.checked_add(2)?;
        if end > self.rsrc_size {
            return None;
        }
        Some(((self.base + self.rsrc_rva + off) as *const u16).read_unaligned())
    }

    unsafe fn rsrc_u32(&self, off: usize) -> Option<u32> {
        let end = off.checked_add(4)?;
        if end > self.rsrc_size {
            return None;
        }
        Some(((self.base + self.rsrc_rva + off) as *const u32).read_unaligned())
    }

    unsafe fn rsrc_dir_find(&self, dir_off: usize, target: &IconResId) -> Option<u32> {
        let named = self.rsrc_u16(dir_off.checked_add(12)?)? as usize;
        let ids = self.rsrc_u16(dir_off.checked_add(14)?)? as usize;
        let total = named.checked_add(ids)?;
        let entries_off = dir_off.checked_add(16)?;
        if entries_off.checked_add(total.checked_mul(8)?)? > self.rsrc_size {
            return None;
        }
        for i in 0..total {
            let e = entries_off + i * 8;
            let name_or_id = self.rsrc_u32(e)?;
            let data_or_sub = self.rsrc_u32(e + 4)?;
            let matched = match target {
                IconResId::Int(n) => (name_or_id & 0x8000_0000) == 0 && (name_or_id as u16) == *n,
                IconResId::Str(want) => {
                    if (name_or_id & 0x8000_0000) == 0 {
                        false
                    } else {
                        let str_off = (name_or_id & 0x7FFF_FFFF) as usize;
                        let count = self.rsrc_u16(str_off)? as usize;
                        let chars_off = str_off.checked_add(2)?;
                        let byte_len = count.checked_mul(2)?;
                        if chars_off.checked_add(byte_len)? > self.rsrc_size {
                            continue;
                        }
                        let mut units = Vec::with_capacity(count);
                        for j in 0..count {
                            units.push(self.rsrc_u16(chars_off + j * 2)?);
                        }
                        String::from_utf16_lossy(&units).eq_ignore_ascii_case(want)
                    }
                }
            };
            if matched {
                return Some(data_or_sub);
            }
        }
        None
    }

    unsafe fn rsrc_dir_first_leaf(&self, dir_off: usize) -> Option<u32> {
        let named = self.rsrc_u16(dir_off.checked_add(12)?)? as usize;
        let ids = self.rsrc_u16(dir_off.checked_add(14)?)? as usize;
        let total = named.checked_add(ids)?;
        let entries_off = dir_off.checked_add(16)?;
        if entries_off.checked_add(total.checked_mul(8)?)? > self.rsrc_size {
            return None;
        }
        for i in 0..total {
            let data_or_sub = self.rsrc_u32(entries_off + i * 8 + 4)?;
            if (data_or_sub & 0x8000_0000) == 0 {
                return Some(data_or_sub);
            }
        }
        None
    }

    unsafe fn find_resource_data(&self, ty: u16, name: &IconResId) -> Option<&[u8]> {
        let t_off = self.rsrc_dir_find(0, &IconResId::Int(ty))?;
        if (t_off & 0x8000_0000) == 0 {
            return None;
        }
        let t_dir = (t_off & 0x7FFF_FFFF) as usize;
        let n_off = self.rsrc_dir_find(t_dir, name)?;
        if (n_off & 0x8000_0000) == 0 {
            return None;
        }
        let l_dir = (n_off & 0x7FFF_FFFF) as usize;
        let leaf = self
            .rsrc_dir_find(l_dir, &IconResId::Int(0x0409))
            .filter(|v| (v & 0x8000_0000) == 0)
            .or_else(|| self.rsrc_dir_find(l_dir, &IconResId::Int(0)).filter(|v| (v & 0x8000_0000) == 0))
            .or_else(|| self.rsrc_dir_first_leaf(l_dir))?;
        let leaf_off = leaf as usize;
        if leaf_off.checked_add(16)? > self.rsrc_size {
            return None;
        }
        let data_rva = self.rsrc_u32(leaf_off)? as usize;
        let data_size = self.rsrc_u32(leaf_off + 4)? as usize;
        if data_size == 0 {
            return None;
        }
        self.slice_rva(data_rva, data_size)
    }
}

#[derive(Clone, Copy, Debug)]
struct GrpIconDirEntry {
    width: u32,
    height: u32,
    bpp: u16,
    icon_id: u16,
}

fn parse_group_icon_dir(data: &[u8]) -> Vec<GrpIconDirEntry> {
    if data.len() < 6 {
        return Vec::new();
    }
    let reserved = u16::from_le_bytes([data[0], data[1]]);
    let ty = u16::from_le_bytes([data[2], data[3]]);
    let count = u16::from_le_bytes([data[4], data[5]]) as usize;
    if reserved != 0 || (ty != 1 && ty != 2) || count == 0 {
        return Vec::new();
    }
    let max_entries = (data.len() - 6) / 14;
    let n = count.min(max_entries);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let base = 6 + i * 14;
        let bw = data[base];
        let bh = data[base + 1];
        let color_count = data[base + 2];
        let bit_count = u16::from_le_bytes([data[base + 6], data[base + 7]]);
        let icon_id = u16::from_le_bytes([data[base + 12], data[base + 13]]);
        let width = if bw == 0 { 256 } else { bw as u32 };
        let height = if bh == 0 { 256 } else { bh as u32 };
        let bpp = if bit_count != 0 {
            bit_count
        } else if color_count != 0 {
            match color_count {
                0..=2 => 1,
                3..=16 => 4,
                _ => 8,
            }
        } else {
            32
        };
        out.push(GrpIconDirEntry { width, height, bpp, icon_id });
    }
    out
}

fn rank_group_icon_entries(entries: &[GrpIconDirEntry], want_w: u32, want_h: u32) -> Vec<GrpIconDirEntry> {
    let mut ranked = entries.to_vec();
    if want_w == 0 && want_h == 0 {
        // No explicit dimension requested: prefer highest BPP (up to 32), then largest area.
        ranked.sort_by(|a, b| {
            let ba = a.bpp.min(32);
            let bb = b.bpp.min(32);
            bb.cmp(&ba).then_with(|| (b.width * b.height).cmp(&(a.width * a.height)))
        });
    } else {
        let tw = if want_w > 0 { want_w } else { want_h };
        let th = if want_h > 0 { want_h } else { want_w };
        ranked.sort_by(|a, b| {
            let score = |e: &GrpIconDirEntry| -> (u32, u32, u16) {
                let exact = u32::from(!(e.width == tw && e.height == th));
                let dw = e.width.abs_diff(tw);
                let dh = e.height.abs_diff(th);
                // Prefer scaling down slightly over scaling up at equal distance.
                let upscale_penalty = u32::from(e.width < tw || e.height < th);
                let dist = (dw + dh).saturating_mul(2).saturating_add(upscale_penalty);
                let bpp_inv = 32u16.saturating_sub(e.bpp.min(32));
                (exact, dist, bpp_inv)
            };
            score(a).cmp(&score(b))
        });
    }
    ranked
}

/// Decode a PNG image buffer into straight BGRA8 pixels and a 1bpp DDB AND mask
/// via Apple ImageIO + CoreGraphics (works on macOS and iOS, thread-safe).
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn decode_png_to_bgra(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>, Vec<u8>)> {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }
    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        fn CGImageSourceCreateWithData(data: *const c_void, options: *const c_void) -> *mut c_void;
        fn CGImageSourceCreateImageAtIndex(
            isrc: *mut c_void,
            index: usize,
            options: *const c_void,
        ) -> *mut c_void;
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGImageGetWidth(img: *mut c_void) -> usize;
        fn CGImageGetHeight(img: *mut c_void) -> usize;
        fn CGImageRelease(img: *mut c_void);
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(cs: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextDrawImage(c: *mut c_void, rect: CGRect, image: *mut c_void);
        fn CGContextRelease(c: *mut c_void);
    }

    unsafe {
        let cf_data = CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
        if cf_data.is_null() {
            return None;
        }
        let src = CGImageSourceCreateWithData(cf_data, std::ptr::null());
        CFRelease(cf_data);
        if src.is_null() {
            return None;
        }
        let img = CGImageSourceCreateImageAtIndex(src, 0, std::ptr::null());
        CFRelease(src as *const c_void);
        if img.is_null() {
            return None;
        }
        let w = CGImageGetWidth(img);
        let h = CGImageGetHeight(img);
        if w == 0 || h == 0 || w > 4096 || h > 4096 {
            CGImageRelease(img);
            return None;
        }
        let byte_len = w.checked_mul(h)?.checked_mul(4)?;
        let mut bgra = vec![0u8; byte_len];
        let cs = CGColorSpaceCreateDeviceRGB();
        if cs.is_null() {
            CGImageRelease(img);
            return None;
        }
        // kCGBitmapByteOrder32Little (0x2000) | kCGImageAlphaPremultipliedFirst (2) -> BGRA8 premultiplied
        let bitmap_info: u32 = 0x2000 | 2;
        let ctx = CGBitmapContextCreate(
            bgra.as_mut_ptr() as *mut c_void,
            w,
            h,
            8,
            w * 4,
            cs,
            bitmap_info,
        );
        CGColorSpaceRelease(cs);
        if ctx.is_null() {
            CGImageRelease(img);
            return None;
        }
        CGContextDrawImage(
            ctx,
            CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize { width: w as f64, height: h as f64 },
            },
            img,
        );
        CGContextRelease(ctx);
        CGImageRelease(img);

        let ddb_and_stride = ((w + 15) & !15) / 8;
        let mut and_mask = vec![0u8; ddb_and_stride * h];
        for y in 0..h {
            for x in 0..w {
                let p = (y * w + x) * 4;
                let a = bgra[p + 3];
                if a == 0 {
                    bgra[p] = 0;
                    bgra[p + 1] = 0;
                    bgra[p + 2] = 0;
                    and_mask[y * ddb_and_stride + x / 8] |= 1u8 << (7 - (x % 8));
                } else if a < 255 {
                    let a32 = a as u32;
                    bgra[p] = (((bgra[p] as u32) * 255 + a32 / 2) / a32).min(255) as u8;
                    bgra[p + 1] = (((bgra[p + 1] as u32) * 255 + a32 / 2) / a32).min(255) as u8;
                    bgra[p + 2] = (((bgra[p + 2] as u32) * 255 + a32 / 2) / a32).min(255) as u8;
                }
            }
        }
        Some((w as u32, h as u32, bgra, and_mask))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn decode_png_to_bgra(_bytes: &[u8]) -> Option<(u32, u32, Vec<u8>, Vec<u8>)> {
    None
}

fn decode_icon_resource_bytes(
    bytes: &[u8],
    f_icon: bool,
    fallback_w: u32,
    fallback_h: u32,
    fallback_bpp: u16,
    shared: bool,
) -> Option<IconData> {
    if bytes.is_empty() {
        return None;
    }
    // PNG-encoded icon/cursor (Vista+ 256x256 icons or PNG-backed RT_CURSOR resources).
    if bytes.len() >= 26 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return None;
        }
        let bit_depth = bytes[24] as u16;
        let color_type = bytes[25];
        let bpp = match color_type {
            6 => bit_depth.saturating_mul(4),
            2 => bit_depth.saturating_mul(3),
            4 => bit_depth.saturating_mul(2),
            _ => bit_depth,
        }
        .max(1);
        let Some((dec_w, dec_h, bgra_pixels, and_mask)) = decode_png_to_bgra(bytes) else {
            log::warn!(
                "user32: failed to decode PNG {} resource ({width}x{height}, {} bytes)",
                if f_icon { "icon" } else { "cursor" },
                bytes.len(),
            );
            return None;
        };
        return Some(IconData {
            origin: None,
            alpha: true,
            mono_xor: None,
            f_icon,
            x_hotspot: dec_w / 2,
            y_hotspot: dec_h / 2,
            width: dec_w,
            height: dec_h,
            bpp,
            is_png: true,
            raw_data: bytes.to_vec(),
            bgra_pixels,
            and_mask,
            shared,
        });
    }
    // DIB-encoded icon: BITMAPINFOHEADER (+ optional palette) + XOR color + 1bpp AND mask.
    if bytes.len() < 40 {
        return None;
    }
    let bi_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if bi_size < 40 || bi_size > bytes.len() {
        return None;
    }
    let raw_w = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let raw_h = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let bi_bpp = u16::from_le_bytes([bytes[14], bytes[15]]);
    let bi_clr_used = u32::from_le_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]) as usize;

    let width = {
        let w = raw_w.unsigned_abs();
        if w > 0 { w } else { fallback_w.max(1) }
    };
    let top_down = raw_h < 0;
    let abs_h = raw_h.unsigned_abs();
    // In RT_ICON DIBs, biHeight is 2 * icon height (XOR + AND bitmaps stacked).
    let height = if abs_h >= 2 {
        abs_h / 2
    } else if abs_h == 1 {
        1
    } else {
        fallback_h.max(1)
    };
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return None;
    }
    let bpp = if bi_bpp != 0 { bi_bpp } else { fallback_bpp.max(32) };
    let w_u = width as usize;
    let h_u = height as usize;

    let palette_entries = if bpp <= 8 {
        if bi_clr_used != 0 {
            bi_clr_used.min(256)
        } else {
            1usize << (bpp as usize)
        }
    } else {
        0
    };
    let palette_off = bi_size;
    let palette_bytes = palette_entries.saturating_mul(4);
    let xor_off = palette_off.saturating_add(palette_bytes);
    let xor_stride = ((w_u.saturating_mul(bpp as usize).saturating_add(31)) & !31) / 8;
    let xor_bytes = xor_stride.saturating_mul(h_u);
    let and_off = xor_off.saturating_add(xor_bytes);
    let dib_and_stride = ((w_u.saturating_add(31)) & !31) / 8;

    // Invalid or truncated color planes cannot be recovered from an AND mask.
    if and_off > bytes.len() || !matches!(bpp, 1 | 4 | 8 | 24 | 32) {
        return None;
    }
    let ddb_and_stride = ((w_u.saturating_add(15)) & !15) / 8;
    let mut and_mask = vec![0u8; ddb_and_stride.saturating_mul(h_u)];
    let has_and = and_off.saturating_add(dib_and_stride.saturating_mul(h_u)) <= bytes.len();
    if has_and {
        for y in 0..h_u {
            let src_row = if top_down { y } else { h_u - 1 - y };
            let src_start = and_off + src_row * dib_and_stride;
            let dst_start = y * ddb_and_stride;
            let copy_n = dib_and_stride.min(ddb_and_stride);
            and_mask[dst_start..dst_start + copy_n].copy_from_slice(&bytes[src_start..src_start + copy_n]);
        }
    }

    let mut bgra = vec![0u8; w_u.saturating_mul(h_u).saturating_mul(4)];
    let mut any_alpha = false;
    let mut mono_xor = (bpp == 1).then(|| vec![0; ddb_and_stride * h_u]);
    if xor_off.saturating_add(xor_bytes) <= bytes.len() {
        for y in 0..h_u {
            let src_row = if top_down { y } else { h_u - 1 - y };
            let row = &bytes[xor_off + src_row * xor_stride..xor_off + (src_row + 1) * xor_stride];
            if let Some(xor) = &mut mono_xor {
                xor[y * ddb_and_stride..(y + 1) * ddb_and_stride].copy_from_slice(&row[..ddb_and_stride]);
            }
            for x in 0..w_u {
                let and_bit = if has_and {
                    (and_mask[y * ddb_and_stride + x / 8] >> (7 - (x % 8))) & 1
                } else {
                    0
                };
                let mask_alpha = if and_bit != 0 { 0u8 } else { 0xFFu8 };
                let px: [u8; 4] = match bpp {
                    32 => {
                        let o = x * 4;
                        let a = row[o + 3];
                        if a != 0 {
                            any_alpha = true;
                        }
                        [row[o], row[o + 1], row[o + 2], a]
                    }
                    24 => {
                        let o = x * 3;
                        [row[o], row[o + 1], row[o + 2], mask_alpha]
                    }
                    8 => {
                        let idx = row[x] as usize;
                        let po = palette_off + idx * 4;
                        if idx < palette_entries && po + 4 <= bytes.len() {
                            [bytes[po], bytes[po + 1], bytes[po + 2], mask_alpha]
                        } else {
                            [0, 0, 0, mask_alpha]
                        }
                    }
                    4 => {
                        let b = row[x / 2];
                        let idx = if x % 2 == 0 { (b >> 4) & 0xF } else { b & 0xF } as usize;
                        let po = palette_off + idx * 4;
                        if idx < palette_entries && po + 4 <= bytes.len() {
                            [bytes[po], bytes[po + 1], bytes[po + 2], mask_alpha]
                        } else {
                            [0, 0, 0, mask_alpha]
                        }
                    }
                    1 => {
                        let idx = ((row[x / 8] >> (7 - (x % 8))) & 1) as usize;
                        if and_bit != 0 {
                            if idx != 0 {
                                // AND=1, XOR=1: Win32 screen-invert pixel; render as visible
                                // opaque black (matching `decode_monochrome_cursor_bgra`) so
                                // invert-only cursors do not become `Shape::Blank`.
                                [0, 0, 0, 0xFF]
                            } else {
                                [0, 0, 0, 0]
                            }
                        } else {
                            let po = palette_off + idx * 4;
                            if idx < palette_entries && po + 4 <= bytes.len() {
                                [bytes[po], bytes[po + 1], bytes[po + 2], 0xFF]
                            } else if idx != 0 {
                                [0xFF, 0xFF, 0xFF, 0xFF]
                            } else {
                                [0, 0, 0, 0xFF]
                            }
                        }
                    }
                    _ => [0, 0, 0, mask_alpha],
                };
                let d = (y * w_u + x) * 4;
                bgra[d..d + 4].copy_from_slice(&px);
            }
        }
        // Legacy 32bpp icons with all-zero alpha channel fall back to the AND mask.
        if bpp == 32 && !any_alpha && has_and {
            for y in 0..h_u {
                for x in 0..w_u {
                    let and_bit = (and_mask[y * ddb_and_stride + x / 8] >> (7 - (x % 8))) & 1;
                    bgra[(y * w_u + x) * 4 + 3] = if and_bit != 0 { 0 } else { 0xFF };
                }
            }
        }
    }

    Some(IconData {
        origin: None,
        alpha: bpp == 32 && any_alpha,
        mono_xor,
        f_icon,
        x_hotspot: width / 2,
        y_hotspot: height / 2,
        width,
        height,
        bpp,
        is_png: false,
        raw_data: bytes.to_vec(),
        bgra_pixels: bgra,
        and_mask,
        shared,
    })
}

fn cache_icon_handle(handle: usize, key: SharedPeResourceKey, shared: bool) -> usize {
    if !shared {
        return handle;
    }
    let winner = *shared_pe_resources().lock().unwrap().entry(key).or_insert(handle);
    if winner != handle {
        icons().lock().unwrap().remove(&handle);
    }
    winner
}

fn load_icon_impl(inst: usize, name: *const u16, ansi: bool, cx: i32, cy: i32, flags: u32) -> usize {
    let Some(res_id) = (unsafe { icon_res_id(name, ansi) }) else {
        set_error(e::INVALID_PARAMETER);
        return 0;
    };

    // System stock icons (`inst == 0`, `IDI_*` 32512..=32518).
    if inst == 0 {
        if let IconResId::Int(id) = res_id {
            if is_stock_icon_id(id) {
                return stock::load(id, cx, cy, flags);
            }
        }
        set_error(1814); // ERROR_RESOURCE_NAME_NOT_FOUND
        return 0;
    }

    let want_w = if cx > 0 {
        cx as u32
    } else if (flags & LR_DEFAULTSIZE) != 0 {
        32
    } else {
        0
    };
    let want_h = if cy > 0 {
        cy as u32
    } else if (flags & LR_DEFAULTSIZE) != 0 {
        32
    } else {
        0
    };
    let shared = (flags & LR_SHARED) != 0;
    let cache_key = SharedPeResourceKey {
        inst,
        is_icon: true,
        res_id: SharedResKeyId::from(&res_id),
        want_w,
        want_h,
    };
    if shared {
        if let Some(&cached) = shared_pe_resources().lock().unwrap().get(&cache_key) {
            if icons().lock().unwrap().contains_key(&cached) {
                return cached;
            }
        }
    }

    if let Some(base) = extract::builtin_shell_base(inst) {
        let IconResId::Int(id) = res_id else {
            set_error(e::RESOURCE_NAME_NOT_FOUND);
            return 0;
        };
        if id == 0 || crate::misc::shell32::builtin_icon_index(-(id as i32)).is_none() {
            set_error(e::RESOURCE_NAME_NOT_FOUND);
            return 0;
        }
        if want_w > 1024 || want_h > 1024 || flags & !(LR_SHARED | LR_DEFAULTSIZE | 0x02) != 0 {
            set_error(e::NOT_SUPPORTED);
            return 0;
        }
        let mut handle = 0;
        let count = unsafe {
            crate::misc::shell32::extract_builtin_icons(
                -(id as i32), want_w as i32, want_h as i32,
                &mut handle, std::ptr::null_mut(), 1, flags & !LR_SHARED,
            )
        };
        if count != 1 || handle == 0 {
            return 0;
        }
        let origin = icon_api::Origin::new(base, &res_id);
        if let Some(icon) = icons().lock().unwrap().get_mut(&handle) {
            icon.origin = Some(origin);
            icon.shared = shared;
        }
        return cache_icon_handle(handle, cache_key, shared);
    }

    let Some(pe) = (unsafe { PeImageView::from_hinstance(inst) }) else {
        set_error(e::RESOURCE_TYPE_NOT_FOUND);
        return 0;
    };

    let Some(group_bytes) = (unsafe { pe.find_resource_data(RT_GROUP_ICON, &res_id) }) else {
        set_error(1814); // ERROR_RESOURCE_NAME_NOT_FOUND
        return 0;
    };
    let entries = parse_group_icon_dir(group_bytes);
    if entries.is_empty() {
        set_error(1812); // ERROR_RESOURCE_DATA_NOT_FOUND
        return 0;
    }

    let ranked = rank_group_icon_entries(&entries, want_w, want_h);
    for entry in ranked {
        if let Some(icon_bytes) = unsafe { pe.find_resource_data(RT_ICON, &IconResId::Int(entry.icon_id)) } {
            if let Some(mut icon_data) = decode_icon_resource_bytes(
                icon_bytes,
                true,
                entry.width,
                entry.height,
                entry.bpp,
                shared,
            ) {
                icon_data.origin = Some(icon_api::Origin::new(inst, &res_id));
                let target_w = if want_w > 0 { want_w } else { icon_data.width };
                let target_h = if want_h > 0 { want_h } else { icon_data.height };
                resize_icon_data(&mut icon_data, target_w, target_h);
                let handle = NEXT_ICON.fetch_add(4, Ordering::Relaxed);
                log::debug!(
                    "user32: loaded PE .rsrc icon from {inst:#x} ({}x{} {}bpp, png={}, {}B) -> {handle:#x}",
                    icon_data.width,
                    icon_data.height,
                    icon_data.bpp,
                    icon_data.is_png,
                    icon_data.raw_data.len(),
                );
                icons().lock().unwrap().insert(handle, icon_data);
                return cache_icon_handle(handle, cache_key, shared);
            }
        }
    }

    set_error(1812); // ERROR_RESOURCE_DATA_NOT_FOUND
    0
}

fn load_icon_flags(inst: HINSTANCE) -> u32 {
    let h = inst as usize;
    // Loaded modules and data-file handles have stable resource identities.
    // A raw mapping supplied directly by a host caller has no loader lifetime
    // and must not leave a pointer-keyed shared cache entry after it is freed.
    let share = h == 0 || h & 3 != 0 || crate::try_loader().is_some_and(|loader| {
        loader.module_image_info(h).is_some() || loader.is_builtin_module(h)
    });
    LR_DEFAULTSIZE | if share { LR_SHARED } else { 0 }
}

pub unsafe extern "win64" fn LoadIconA(inst: HINSTANCE, name: LPCSTR) -> usize {
    load_icon_impl(inst as usize, name as *const u16, true, 32, 32, load_icon_flags(inst))
}

pub unsafe extern "win64" fn LoadIconW(inst: HINSTANCE, name: LPCWSTR) -> usize {
    load_icon_impl(inst as usize, name, false, 32, 32, load_icon_flags(inst))
}

const RT_BITMAP: u16 = 2;

#[derive(Clone, Copy, Debug)]
struct ChannelMask {
    mask: u32,
    shift: u32,
    max_val: u64,
}

impl ChannelMask {
    fn from_mask(mask: u32, bpp: u16) -> Option<Self> {
        if mask == 0 {
            return Some(Self { mask: 0, shift: 0, max_val: 0 });
        }
        if bpp == 16 && (mask & !0xFFFF) != 0 {
            return None;
        }
        let shift = mask.trailing_zeros();
        let shifted = mask >> shift;
        // Contiguous bitfield masks satisfy `shifted & (shifted + 1) == 0` (handling `u32::MAX`).
        if shifted != u32::MAX && (shifted & shifted.wrapping_add(1)) != 0 {
            return None;
        }
        Some(Self { mask, shift, max_val: shifted as u64 })
    }

    #[inline]
    fn extract(self, v: u32, default_when_zero: u8) -> u8 {
        if self.mask == 0 {
            return default_when_zero;
        }
        let raw = ((v & self.mask) >> self.shift) as u64;
        ((raw * 255 + (self.max_val / 2)) / self.max_val) as u8
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BitfieldLayout {
    r: ChannelMask,
    g: ChannelMask,
    b: ChannelMask,
    a: ChannelMask,
}

impl BitfieldLayout {
    pub(crate) fn from_masks(r_m: u32, g_m: u32, b_m: u32, a_m: u32, bpp: u16) -> Option<Self> {
        // Reject overlapping channels or completely empty RGB masks.
        if ((r_m & g_m) | (r_m & b_m) | (g_m & b_m) | ((r_m | g_m | b_m) & a_m)) != 0 {
            return None;
        }
        if (r_m | g_m | b_m) == 0 {
            return None;
        }
        Some(Self {
            r: ChannelMask::from_mask(r_m, bpp)?,
            g: ChannelMask::from_mask(g_m, bpp)?,
            b: ChannelMask::from_mask(b_m, bpp)?,
            a: ChannelMask::from_mask(a_m, bpp)?,
        })
    }

    #[inline]
    pub(crate) fn decode_bgra(self, v: u32) -> [u8; 4] {
        [
            self.b.extract(v, 0),
            self.g.extract(v, 0),
            self.r.extract(v, 0),
            self.a.extract(v, 0xFF),
        ]
    }
}

/// Decode a standalone DIB resource (`RT_BITMAP`: `BITMAPINFOHEADER`/`V2`/`V3`/`V4`/`V5`
/// + optional bitfield masks/palette + pixel rows, where `biHeight` is the actual image height)
/// into top-down 32bpp BGRA.
fn decode_dib_bitmap_to_bgra(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    const BI_RGB: u32 = 0;
    const BI_BITFIELDS: u32 = 3;
    const BI_ALPHABITFIELDS: u32 = 6;

    if bytes.len() < 40 {
        return None;
    }
    let bi_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if bi_size < 40 || bi_size > bytes.len() {
        return None;
    }
    let raw_w = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let raw_h = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let bpp = u16::from_le_bytes([bytes[14], bytes[15]]);
    let compression = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let bi_clr_used = u32::from_le_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]) as usize;

    let width = raw_w.unsigned_abs();
    let height = raw_h.unsigned_abs();
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return None;
    }
    let is_bitfields = matches!(compression, BI_BITFIELDS | BI_ALPHABITFIELDS);
    let is_rle = matches!((compression, bpp), (1, 8) | (2, 4));
    if compression != BI_RGB && !is_rle && !(is_bitfields && matches!(bpp, 16 | 32)) {
        return None;
    }

    let read_u32 = |off: usize| -> Option<u32> {
        if off.checked_add(4)? > bytes.len() {
            return None;
        }
        Some(u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]))
    };

    let (bitfields, extra_mask_dwords) = if is_bitfields {
        let (r_m, g_m, b_m, a_m, extra) = if bi_size == 40 {
            let r = read_u32(40)?;
            let g = read_u32(44)?;
            let b = read_u32(48)?;
            if compression == BI_ALPHABITFIELDS {
                (r, g, b, read_u32(52)?, 4usize)
            } else {
                (r, g, b, 0u32, 3usize)
            }
        } else if bi_size >= 52 {
            // BITMAPV2INFOHEADER (52), V3 (56), V4 (108), V5 (124) embed channel masks at +40..+56.
            let r = read_u32(40)?;
            let g = read_u32(44)?;
            let b = read_u32(48)?;
            let a = if bi_size >= 56 {
                read_u32(52)?
            } else if compression == BI_ALPHABITFIELDS {
                return None;
            } else {
                0
            };
            (r, g, b, a, 0usize)
        } else {
            return None;
        };
        (Some(BitfieldLayout::from_masks(r_m, g_m, b_m, a_m, bpp)?), extra)
    } else {
        (None, 0usize)
    };

    let top_down = raw_h < 0;
    let w_u = width as usize;
    let h_u = height as usize;
    let palette_entries = if bpp <= 8 {
        if bi_clr_used != 0 {
            bi_clr_used.min(256)
        } else {
            1usize << (bpp as usize)
        }
    } else {
        0
    };
    let palette_off = bi_size.checked_add(extra_mask_dwords.checked_mul(4)?)?;
    let pixel_off = palette_off.checked_add(palette_entries.checked_mul(4)?)?;
    if is_rle {
        // BI_RLE4 / BI_RLE8 require bottom-up, single-plane storage. The
        // encoded length bounds the stream independently of the PE resource.
        if top_down || raw_w < 0 || bytes[12..14] != [1, 0] || bi_clr_used > 1 << bpp {
            return None;
        }
        let end = pixel_off.checked_add(read_u32(20)? as usize)?;
        let encoded = bytes.get(pixel_off..end)?;
        let indices = rle::decode_indices(encoded, w_u, h_u, bpp as usize, palette_entries)?;
        let mut bgra = Vec::new();
        bgra.try_reserve_exact(indices.len().checked_mul(4)?).ok()?;
        for row in indices.chunks_exact(w_u).rev() {
            for &index in row {
                let offset = palette_off + 4 * index as usize;
                bgra.extend_from_slice(&bytes[offset..offset + 3]);
                bgra.push(255);
            }
        }
        return Some((width, height, bgra));
    }
    let stride = ((w_u.checked_mul(bpp as usize)?.checked_add(31)?) & !31) / 8;
    let pixel_bytes = stride.checked_mul(h_u)?;
    if pixel_off.checked_add(pixel_bytes)? > bytes.len() {
        return None;
    }

    let mut bgra = vec![0u8; w_u.checked_mul(h_u)?.checked_mul(4)?];
    for y in 0..h_u {
        let src_row = if top_down { y } else { h_u - 1 - y };
        let row = &bytes[pixel_off + src_row * stride..pixel_off + (src_row + 1) * stride];
        for x in 0..w_u {
            let px: [u8; 4] = match bpp {
                32 => {
                    let o = x * 4;
                    if let Some(bf) = bitfields {
                        let v = u32::from_le_bytes([row[o], row[o + 1], row[o + 2], row[o + 3]]);
                        bf.decode_bgra(v)
                    } else {
                        [row[o], row[o + 1], row[o + 2], row[o + 3]]
                    }
                }
                24 => {
                    let o = x * 3;
                    [row[o], row[o + 1], row[o + 2], 0xFF]
                }
                16 => {
                    let o = x * 2;
                    let v = u16::from_le_bytes([row[o], row[o + 1]]) as u32;
                    if let Some(bf) = bitfields {
                        bf.decode_bgra(v)
                    } else {
                        // BI_RGB 16bpp default is RGB555.
                        let r = (((v >> 10) & 0x1F) * 255 / 31) as u8;
                        let g = (((v >> 5) & 0x1F) * 255 / 31) as u8;
                        let b = ((v & 0x1F) * 255 / 31) as u8;
                        [b, g, r, 0xFF]
                    }
                }
                8 => {
                    let idx = row[x] as usize;
                    let po = palette_off + idx * 4;
                    if idx < palette_entries && po + 4 <= bytes.len() {
                        [bytes[po], bytes[po + 1], bytes[po + 2], 0xFF]
                    } else {
                        [0, 0, 0, 0xFF]
                    }
                }
                4 => {
                    let b = row[x / 2];
                    let idx = if x % 2 == 0 { (b >> 4) & 0xF } else { b & 0xF } as usize;
                    let po = palette_off + idx * 4;
                    if idx < palette_entries && po + 4 <= bytes.len() {
                        [bytes[po], bytes[po + 1], bytes[po + 2], 0xFF]
                    } else {
                        [0, 0, 0, 0xFF]
                    }
                }
                1 => {
                    let idx = ((row[x / 8] >> (7 - (x % 8))) & 1) as usize;
                    let po = palette_off + idx * 4;
                    if idx < palette_entries && po + 4 <= bytes.len() {
                        [bytes[po], bytes[po + 1], bytes[po + 2], 0xFF]
                    } else if idx != 0 {
                        [0xFF, 0xFF, 0xFF, 0xFF]
                    } else {
                        [0, 0, 0, 0xFF]
                    }
                }
                _ => return None,
            };
            let dst = (y * w_u + x) * 4;
            bgra[dst..dst + 4].copy_from_slice(&px);
        }
    }
    Some((width, height, bgra))
}

#[derive(Clone, Copy)]
enum OemButtonStyle {
    Normal,
    Pressed,
    Inactive,
    Flat,
}

/// Renders a 16×16 32bpp BGRA standard Windows OEM UI glyph bitmap.
fn render_oem_glyph_16x16(rows: &[&str; 16], style: OemButtonStyle) -> (u32, u32, Vec<u8>) {
    const BG_FACE: [u8; 4] = [0xD4, 0xD4, 0xD4, 0xFF];
    const BG_WHITE: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
    const HI_LIGHT: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
    const SHADOW: [u8; 4] = [0x80, 0x80, 0x80, 0xFF];
    const DARK: [u8; 4] = [0x40, 0x40, 0x40, 0xFF];
    const FG_BLACK: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];
    const FG_GRAY: [u8; 4] = [0x80, 0x80, 0x80, 0xFF];

    let mut bgra = vec![0u8; 16 * 16 * 4];
    let put = |buf: &mut [u8], x: usize, y: usize, c: [u8; 4]| {
        if x < 16 && y < 16 {
            let o = (y * 16 + x) * 4;
            buf[o..o + 4].copy_from_slice(&c);
        }
    };

    let (fill, fg, shift) = match style {
        OemButtonStyle::Normal => (BG_FACE, FG_BLACK, 0usize),
        OemButtonStyle::Pressed => (BG_FACE, FG_BLACK, 1usize),
        OemButtonStyle::Inactive => (BG_FACE, FG_GRAY, 0usize),
        OemButtonStyle::Flat => (BG_WHITE, FG_BLACK, 0usize),
    };

    for y in 0..16 {
        for x in 0..16 {
            let color = match style {
                OemButtonStyle::Flat => fill,
                OemButtonStyle::Pressed => {
                    if x == 0 || y == 0 {
                        DARK
                    } else if x == 15 || y == 15 {
                        HI_LIGHT
                    } else if x == 1 || y == 1 {
                        SHADOW
                    } else {
                        fill
                    }
                }
                OemButtonStyle::Normal | OemButtonStyle::Inactive => {
                    if x == 15 || y == 15 {
                        DARK
                    } else if x == 0 || y == 0 {
                        HI_LIGHT
                    } else if x == 14 || y == 14 {
                        SHADOW
                    } else {
                        fill
                    }
                }
            };
            put(&mut bgra, x, y, color);
        }
    }

    for (y, row) in rows.iter().enumerate() {
        for (x, b) in row.bytes().enumerate().take(16) {
            if b == b'#' {
                if matches!(style, OemButtonStyle::Inactive) {
                    put(&mut bgra, x + 1, y + 1, HI_LIGHT);
                }
                put(&mut bgra, x + shift, y + shift, fg);
            }
        }
    }
    (16, 16, bgra)
}

/// Renders the classic Windows `OBM_CHECKBOXES` 4×3 state sprite sheet (52×39, 13×13 per cell).
fn render_oem_checkboxes() -> (u32, u32, Vec<u8>) {
    const CELL: usize = 13;
    const W: usize = CELL * 4;
    const H: usize = CELL * 3;
    let mut bgra = vec![0xFFu8; W * H * 4]; // white opaque background
    let put = |buf: &mut [u8], x: usize, y: usize, c: [u8; 4]| {
        if x < W && y < H {
            let o = (y * W + x) * 4;
            buf[o..o + 4].copy_from_slice(&c);
        }
    };
    const BORDER: [u8; 4] = [0x40, 0x40, 0x40, 0xFF];
    const FACE: [u8; 4] = [0xD4, 0xD4, 0xD4, 0xFF];
    const CHECK: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];

    for row in 0..3 {
        for col in 0..4 {
            let ox = col * CELL;
            let oy = row * CELL;
            let is_radio = row == 1;
            let checked = (col & 1) != 0;
            let pressed = (col & 2) != 0;
            let interior = if pressed || row == 2 { FACE } else { [0xFF, 0xFF, 0xFF, 0xFF] };
            for cy in 1..12 {
                for cx in 1..12 {
                    if is_radio {
                        let dx = (cx as i32) - 6;
                        let dy = (cy as i32) - 6;
                        let d2 = dx * dx + dy * dy;
                        if (18..=27).contains(&d2) {
                            put(&mut bgra, ox + cx, oy + cy, BORDER);
                        } else if d2 < 18 {
                            put(&mut bgra, ox + cx, oy + cy, interior);
                            if checked && d2 <= 4 {
                                put(&mut bgra, ox + cx, oy + cy, CHECK);
                            }
                        }
                    } else if cx == 1 || cx == 11 || cy == 1 || cy == 11 {
                        put(&mut bgra, ox + cx, oy + cy, BORDER);
                    } else {
                        put(&mut bgra, ox + cx, oy + cy, interior);
                    }
                }
            }
            if !is_radio && checked {
                // Draw crisp checkmark inside the 11x11 box.
                for &(dx, dy) in &[(3, 6), (4, 7), (5, 8), (6, 7), (7, 6), (8, 5), (9, 4), (4, 8), (5, 9), (6, 8), (7, 7), (8, 6), (9, 5)] {
                    put(&mut bgra, ox + dx, oy + dy, CHECK);
                }
            }
        }
    }
    (W as u32, H as u32, bgra)
}

/// Renders real pixel content for standard Windows OEM bitmap IDs (`OBM_*`, `winuser.h`),
/// or returns `None` for unknown/unsupported IDs.
fn render_oem_bitmap(id: u16) -> Option<(u32, u32, Vec<u8>)> {
    const CLOSE: [&str; 16] = [
        "................",
        "................",
        "................",
        "...##......##...",
        "....##....##....",
        ".....##..##.....",
        "......####......",
        ".......##.......",
        "......####......",
        ".....##..##.....",
        "....##....##....",
        "...##......##...",
        "................",
        "................",
        "................",
        "................",
    ];
    const UP_ARROW: [&str; 16] = [
        "................",
        "................",
        "................",
        "................",
        ".......##.......",
        "......####......",
        ".....######.....",
        "....########....",
        "...##########...",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
    ];
    const DN_ARROW: [&str; 16] = [
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "...##########...",
        "....########....",
        ".....######.....",
        "......####......",
        ".......##.......",
        "................",
        "................",
        "................",
        "................",
        "................",
    ];
    const RG_ARROW: [&str; 16] = [
        "................",
        "................",
        "................",
        ".....#..........",
        ".....##.........",
        ".....###........",
        ".....####.......",
        ".....#####......",
        ".....####.......",
        ".....###........",
        ".....##.........",
        ".....#..........",
        "................",
        "................",
        "................",
        "................",
    ];
    const LF_ARROW: [&str; 16] = [
        "................",
        "................",
        "................",
        "..........#.....",
        ".........##.....",
        "........###.....",
        ".......####.....",
        "......#####.....",
        ".......####.....",
        "........###.....",
        ".........##.....",
        "..........#.....",
        "................",
        "................",
        "................",
        "................",
    ];
    const REDUCE: [&str; 16] = [
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "....########....",
        "....########....",
        "................",
        "................",
        "................",
        "................",
    ];
    const ZOOM: [&str; 16] = [
        "................",
        "................",
        "................",
        "...##########...",
        "...##########...",
        "...#........#...",
        "...#........#...",
        "...#........#...",
        "...#........#...",
        "...#........#...",
        "...#........#...",
        "...##########...",
        "................",
        "................",
        "................",
        "................",
    ];
    const RESTORE: [&str; 16] = [
        "................",
        "................",
        "......#######...",
        "......#######...",
        "......#.....#...",
        "...#######..#...",
        "...#######..#...",
        "...#.....####...",
        "...#.....#......",
        "...#.....#......",
        "...#######......",
        "................",
        "................",
        "................",
        "................",
        "................",
    ];
    const CHECKMARK: [&str; 16] = [
        "................",
        "................",
        "................",
        "............##..",
        "...........##...",
        "..........##....",
        ".........##.....",
        "..##....##......",
        "...##..##.......",
        "....####........",
        ".....##.........",
        "................",
        "................",
        "................",
        "................",
        "................",
    ];
    const SIZE_GRIP: [&str; 16] = [
        "................",
        "................",
        "................",
        "................",
        ".............#..",
        "............##..",
        "...........#.#..",
        "..........#..#..",
        ".........#...#..",
        "........#..#.#..",
        ".......#..##.#..",
        "......#..#.#.#..",
        ".....#..#..#.#..",
        "....##########..",
        "................",
        "................",
    ];
    const SIZE_ARROWS: [&str; 16] = [
        "................",
        ".......##.......",
        "......####......",
        ".....######.....",
        ".......##.......",
        "...#...##...#...",
        "..##...##...##..",
        ".##############.",
        ".##############.",
        "..##...##...##..",
        "...#...##...#...",
        ".......##.......",
        ".....######.....",
        "......####......",
        ".......##.......",
        "................",
    ];
    const BTN_CORNERS: [&str; 16] = [
        "##............##",
        "#..............#",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "#..............#",
        "##............##",
    ];

    match id {
        32754 | 32767 => Some(render_oem_glyph_16x16(&CLOSE, OemButtonStyle::Normal)), // OBM_CLOSE / OBM_OLD_CLOSE
        32753 | 32764 => Some(render_oem_glyph_16x16(&UP_ARROW, OemButtonStyle::Normal)), // OBM_UPARROW / OBM_OLD_UPARROW
        32752 | 32763 => Some(render_oem_glyph_16x16(&DN_ARROW, OemButtonStyle::Normal)), // OBM_DNARROW / OBM_OLD_DNARROW
        32751 | 32762 => Some(render_oem_glyph_16x16(&RG_ARROW, OemButtonStyle::Normal)), // OBM_RGARROW / OBM_OLD_RGARROW
        32750 | 32761 => Some(render_oem_glyph_16x16(&LF_ARROW, OemButtonStyle::Normal)), // OBM_LFARROW / OBM_OLD_LFARROW
        32749 | 32757 => Some(render_oem_glyph_16x16(&REDUCE, OemButtonStyle::Normal)), // OBM_REDUCE / OBM_OLD_REDUCE
        32748 | 32756 => Some(render_oem_glyph_16x16(&ZOOM, OemButtonStyle::Normal)), // OBM_ZOOM / OBM_OLD_ZOOM
        32747 | 32755 => Some(render_oem_glyph_16x16(&RESTORE, OemButtonStyle::Normal)), // OBM_RESTORE / OBM_OLD_RESTORE
        32746 => Some(render_oem_glyph_16x16(&REDUCE, OemButtonStyle::Pressed)), // OBM_REDUCED
        32745 => Some(render_oem_glyph_16x16(&ZOOM, OemButtonStyle::Pressed)), // OBM_ZOOMD
        32744 => Some(render_oem_glyph_16x16(&RESTORE, OemButtonStyle::Pressed)), // OBM_RESTORED
        32743 => Some(render_oem_glyph_16x16(&UP_ARROW, OemButtonStyle::Pressed)), // OBM_UPARROWD
        32742 => Some(render_oem_glyph_16x16(&DN_ARROW, OemButtonStyle::Pressed)), // OBM_DNARROWD
        32741 => Some(render_oem_glyph_16x16(&RG_ARROW, OemButtonStyle::Pressed)), // OBM_RGARROWD
        32740 => Some(render_oem_glyph_16x16(&LF_ARROW, OemButtonStyle::Pressed)), // OBM_LFARROWD
        32739 => Some(render_oem_glyph_16x16(&RG_ARROW, OemButtonStyle::Flat)), // OBM_MNARROW
        32738 => Some(render_oem_glyph_16x16(&DN_ARROW, OemButtonStyle::Normal)), // OBM_COMBO
        32737 => Some(render_oem_glyph_16x16(&UP_ARROW, OemButtonStyle::Inactive)), // OBM_UPARROWI
        32736 => Some(render_oem_glyph_16x16(&DN_ARROW, OemButtonStyle::Inactive)), // OBM_DNARROWI
        32735 => Some(render_oem_glyph_16x16(&RG_ARROW, OemButtonStyle::Inactive)), // OBM_RGARROWI
        32734 => Some(render_oem_glyph_16x16(&LF_ARROW, OemButtonStyle::Inactive)), // OBM_LFARROWI
        32760 => Some(render_oem_glyph_16x16(&CHECKMARK, OemButtonStyle::Flat)), // OBM_CHECK
        32759 => Some(render_oem_checkboxes()), // OBM_CHECKBOXES
        32758 => Some(render_oem_glyph_16x16(&BTN_CORNERS, OemButtonStyle::Flat)), // OBM_BTNCORNERS
        32766 => Some(render_oem_glyph_16x16(&SIZE_ARROWS, OemButtonStyle::Normal)), // OBM_SIZE
        32765 => Some(render_oem_glyph_16x16(&SIZE_GRIP, OemButtonStyle::Normal)), // OBM_BTSIZE
        _ => None,
    }
}

unsafe fn load_bitmap_impl(inst: usize, name: *const u16, ansi: bool) -> usize {
    let Some(res_id) = icon_res_id(name, ansi) else {
        set_error(e::INVALID_PARAMETER);
        return 0;
    };
    if inst == 0 {
        if let IconResId::Int(id) = res_id {
            if let Some((w, h, bgra)) = render_oem_bitmap(id) {
                return create_icon_color_dib(w, h, &bgra);
            }
            log::warn!("user32: LoadBitmap unsupported OEM bitmap id={id}");
        } else {
            log::warn!("user32: LoadBitmap with NULL hInstance requires an integer OEM bitmap ID");
        }
        set_error(e::RESOURCE_NAME_NOT_FOUND);
        return 0;
    }
    let Some(pe) = PeImageView::from_hinstance(inst) else {
        set_error(e::RESOURCE_TYPE_NOT_FOUND);
        return 0;
    };
    let Some(bmp_bytes) = pe.find_resource_data(RT_BITMAP, &res_id) else {
        set_error(e::RESOURCE_NAME_NOT_FOUND);
        return 0;
    };
    let Some((w, h, bgra)) = decode_dib_bitmap_to_bgra(bmp_bytes) else {
        set_error(1812); // ERROR_RESOURCE_DATA_NOT_FOUND
        return 0;
    };
    create_icon_color_dib(w, h, &bgra)
}

pub unsafe extern "win64" fn LoadBitmapW(inst: HINSTANCE, name: LPCWSTR) -> usize {
    load_bitmap_impl(inst as usize, name, false)
}

pub unsafe extern "win64" fn LoadBitmapA(inst: HINSTANCE, name: LPCSTR) -> usize {
    load_bitmap_impl(inst as usize, name as *const u16, true)
}

fn destroy_icon_or_cursor(h: usize) -> BOOL {
    if h == 0 {
        set_error(e::INVALID_CURSOR_HANDLE);
        return FALSE;
    }
    if (SYSTEM_BASE..SYSTEM_BASE + 0x10000).contains(&h)
        && system_shape((h - SYSTEM_BASE) as u16).is_some() {
        return TRUE; // shared system cursors are never destroyed
    }
    if crate::misc::win32u::release_cursor(h) { return TRUE; }
    let mut found = false;
    {
        let mut tbl = icons().lock().unwrap();
        if let Some(icon) = tbl.get(&h) {
            if icon.shared {
                return TRUE; // shared icons/cursors are never destroyed
            }
            tbl.remove(&h);
            found = true;
        }
    }
    if cursors().lock().unwrap().remove(&h).is_some() {
        found = true;
    }
    if found {
        TRUE
    } else {
        set_error(e::INVALID_CURSOR_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn DestroyIcon(h: usize) -> BOOL {
    destroy_icon_or_cursor(h)
}

#[repr(C)]
pub struct ICONINFO {
    pub f_icon: BOOL,
    pub x_hotspot: u32,
    pub y_hotspot: u32,
    pub hbm_mask: usize,
    pub hbm_color: usize,
}

unsafe fn create_icon_color_dib(w: u32, h: u32, bgra: &[u8]) -> usize {
    let mut bmi = [0u8; 40];
    bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
    bmi[4..8].copy_from_slice(&(w as i32).to_le_bytes());
    bmi[8..12].copy_from_slice(&(-(h as i32)).to_le_bytes()); // top-down 32bpp
    bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
    bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let hbm = crate::misc::gdi32::CreateDIBSection(0, bmi.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
    if hbm != 0 && !bits.is_null() && !bgra.is_empty() {
        let cap = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        let n = bgra.len().min(cap);
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, n);
    }
    hbm
}

/// Wine's two-stage cursor syscall reserves a handle before the caller
/// supplies the mask and color bitmaps. Prepare all frames independently
/// so a failed decode cannot publish a partially initialized cursor.
#[derive(Clone)]
pub(crate) struct PreparedImage(IconData);

pub(crate) fn reserve_image() -> usize {
    NEXT_ICON.fetch_add(4, Ordering::Relaxed)
}

pub(crate) unsafe fn prepare_image(
    info: &ICONINFO, size: (u32, u32), alpha: usize,
) -> Option<PreparedImage> {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let mask_rows = if info.hbm_color == 0 { 2 * h } else { h };
    if icon_api::bitmap_dims(info.hbm_mask)? != (w, mask_rows, 1) { return None; }
    if alpha != 0 && (info.hbm_color == 0 || icon_api::bitmap_dims(alpha)? != (w, h, 32)) {
        return None;
    }
    let mut data = icon_api::decode_bitmaps(info)?;
    if (data.width, data.height) != size { return None; }
    data.x_hotspot = info.x_hotspot;
    data.y_hotspot = info.y_hotspot;
    Some(PreparedImage(data))
}

pub(crate) fn install_image_at(
    handle: usize, mut image: PreparedImage, shared: bool, origin: Option<(String, IconResId)>,
) {
    image.0.shared = shared;
    image.0.origin = origin.map(|(module, resource)| icon_api::Origin { module, resource });
    icon_api::install_at(handle, image.0);
}

pub(crate) fn forget_image(handle: usize) {
    icons().lock().unwrap().remove(&handle);
    cursors().lock().unwrap().remove(&handle);
}

pub(crate) unsafe fn set_cursor_contents(handle: usize, info: *const ICONINFO) -> BOOL {
    if handle == 0 || (SYSTEM_BASE..SYSTEM_BASE + 0x1_0000).contains(&handle) {
        set_error(e::INVALID_CURSOR_HANDLE);
        return FALSE;
    }
    let mutable = icons()
        .lock()
        .unwrap()
        .get(&handle)
        .is_some_and(|existing| !existing.shared);
    if !mutable {
        set_error(e::INVALID_CURSOR_HANDLE);
        return FALSE;
    }
    let raw = info.read_unaligned();
    let Some(mut data) = icon_api::decode_bitmaps(&raw) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    if !data.f_icon {
        data.x_hotspot = raw.x_hotspot;
        data.y_hotspot = raw.y_hotspot;
    } else {
        cursors().lock().unwrap().remove(&handle);
    }
    icon_api::install_at(handle, data);
    if CURRENT.load(Ordering::Acquire) == handle {
        update_state();
    }
    TRUE
}

pub(crate) fn image_origin(handle: usize) -> Option<(String, IconResId)> {
    stock_cursor::ensure(handle);
    let table = icons().lock().unwrap();
    let origin = table.get(&handle)?.origin.as_ref()?;
    Some((origin.module.clone(), origin.resource.clone()))
}

pub unsafe extern "win64" fn CreateIconIndirect(info: *const ICONINFO) -> usize {
    if info.is_null() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if crate::kernel32::memory::inaccessible(info as usize, std::mem::size_of::<ICONINFO>(), false).is_some() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    icon_api::from_bitmaps(&info.read_unaligned()).unwrap_or_else(|| {
        set_error(e::INVALID_PARAMETER);
        0
    })
}

pub unsafe extern "win64" fn GetIconInfo(hicon: usize, out: *mut ICONINFO) -> BOOL {
    if hicon == 0 || !super::guest::valid(out as usize, std::mem::size_of::<ICONINFO>(), true) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    stock_cursor::ensure(hicon);
    let maybe_icon = icons().lock().unwrap().get(&hicon).cloned();
    if let Some(icon) = maybe_icon {
        let w = icon.width.max(1);
        let h = icon.height.max(1);
        let mask_len = (w as usize).div_ceil(16) * 2 * h as usize;
        if icon.and_mask.len() != mask_len || icon.mono_xor.as_ref().is_some_and(|v| v.len() != mask_len) {
            set_error(e::INVALID_DATA);
            return FALSE;
        }
        let monochrome = icon.mono_xor.is_some();
        let (hbm_mask, hbm_color) = if let Some(xor) = icon.mono_xor {
            let mut both = icon.and_mask;
            both.extend_from_slice(&xor);
            (crate::misc::gdi32::CreateBitmap(w as i32, 2 * h as i32, 1, 1, both.as_ptr()), 0)
        } else {
            let mask = crate::misc::gdi32::CreateBitmap(w as i32, h as i32, 1, 1, icon.and_mask.as_ptr());
            let mut pixels = icon.bgra_pixels;
            if !icon.alpha && icon.bpp == 32 {
                for p in pixels.chunks_exact_mut(4) {
                    p[3] = 0;
                }
            }
            // Both bitmaps returned to the caller are independently owned
            // DDBs. Preserve alpha bytes without exposing our source buffer.
            let color = if pixels.len() == (w as usize * h as usize) * 4 {
                crate::misc::gdi32::CreateBitmap(w as i32, h as i32, 1, 32, pixels.as_ptr())
            } else {
                0
            };
            (mask, color)
        };
        if hbm_mask == 0 || (!monochrome && hbm_color == 0) {
            if hbm_mask != 0 { crate::misc::gdi32::DeleteObject(hbm_mask); }
            if hbm_color != 0 { crate::misc::gdi32::DeleteObject(hbm_color); }
            return FALSE;
        }
        std::ptr::write_unaligned(
            out,
            ICONINFO {
                f_icon: if icon.f_icon { TRUE } else { FALSE },
                x_hotspot: icon.x_hotspot,
                y_hotspot: icon.y_hotspot,
                hbm_mask,
                hbm_color,
            },
        );
        return TRUE;
    }
    set_error(e::INVALID_CURSOR_HANDLE);
    FALSE
}

/// A private, decoded copy for a window's derived small icon.
pub(crate) fn copy_icon_resized(handle: usize, w: i32, h: i32) -> usize {
    if !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
        return 0;
    }
    let Some(mut icon) = icons().lock().unwrap().get(&handle).filter(|v| v.f_icon).cloned() else {
        return 0;
    };
    icon.shared = false;
    resize_icon_data(&mut icon, w as u32, h as u32);
    // The source may have been encoded at a different resolution.
    icon.is_png = false;
    icon.raw_data.clear();
    icon_api::install_image(icon)
}

pub unsafe extern "win64" fn CopyIcon(hicon: usize) -> usize {
    if hicon == 0 {
        set_error(e::INVALID_CURSOR_HANDLE);
        return 0;
    }
    stock_cursor::ensure(hicon);
    let mut images = icons().lock().unwrap();
    let Some(mut image) = images.get(&hicon).cloned() else {
        set_error(e::INVALID_CURSOR_HANDLE);
        return 0;
    };
    let handle = NEXT_ICON.fetch_add(4, Ordering::Relaxed);
    if !image.f_icon {
        let mut shapes = cursors().lock().unwrap();
        let Some(shape) = shapes.get(&hicon).cloned() else {
            set_error(e::INVALID_CURSOR_HANDLE);
            return 0;
        };
        shapes.insert(handle, shape);
    }
    image.shared = false;
    images.insert(handle, image);
    handle
}

pub unsafe extern "win64" fn CreateIcon(
    _inst: HINSTANCE,
    w: i32,
    h: i32,
    planes: u8,
    bpp: u8,
    and: *const u8,
    xor: *const u8,
) -> usize {
    icon_api::from_planes(w, h, planes, bpp, and, xor).unwrap_or_else(|| {
        set_error(e::INVALID_PARAMETER);
        0
    })
}

pub unsafe extern "win64" fn CreateIconFromResourceEx(
    bits: *const u8,
    size: u32,
    f_icon: BOOL,
    version: u32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> usize {
    icon_api::from_resource(bits, size, f_icon, version, cx, cy, flags)
}

pub unsafe extern "win64" fn LoadImageW(
    inst: HINSTANCE,
    name: LPCWSTR,
    ty: u32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> usize {
    if flags & 0x10 != 0 && matches!(ty, 1 | 2) {
        return image_file::load(name.cast(), false, ty == 1, cx, cy, flags);
    }
    match ty {
        0 => icon_api::load_bitmap(inst as usize, name, false, cx, cy, flags),
        1 => load_icon_impl(inst as usize, name, false, cx, cy, flags),   // IMAGE_ICON
        2 => load_cursor_impl(inst as usize, name, false, cx, cy, flags), // IMAGE_CURSOR
        _ => {
            set_error(e::INVALID_PARAMETER);
            0
        }
    }
}

pub unsafe extern "win64" fn LoadImageA(
    inst: HINSTANCE,
    name: LPCSTR,
    ty: u32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> usize {
    if flags & 0x10 != 0 && matches!(ty, 1 | 2) {
        return image_file::load(name.cast(), true, ty == 1, cx, cy, flags);
    }
    match ty {
        0 => icon_api::load_bitmap(inst as usize, name.cast(), true, cx, cy, flags),
        1 => load_icon_impl(inst as usize, name as *const u16, true, cx, cy, flags),
        2 => load_cursor_impl(inst as usize, name as *const u16, true, cx, cy, flags),
        _ => {
            set_error(e::INVALID_PARAMETER);
            0
        }
    }
}

pub unsafe extern "win64" fn CopyImage(h: usize, ty: u32, cx: i32, cy: i32, flags: u32) -> usize {
    copy::copy_image(h, ty, cx, cy, flags)
}

/// Decode Win32 monochrome AND/XOR cursor planes (MSB-first, 16-bit row stride)
/// into top-down BGRA8 pixels.
///
/// Win32 monochrome cursor truth table:
/// * `AND=0, XOR=0` -> opaque black `(0, 0, 0, 255)`
/// * `AND=0, XOR=1` -> opaque white `(255, 255, 255, 255)`
/// * `AND=1, XOR=0` -> transparent `(0, 0, 0, 0)`
/// * `AND=1, XOR=1` -> screen-invert (rendered as opaque black on macOS `NSCursor`,
///   which has no hardware XOR cursor mode, matching Wine's `macdrv`).
fn decode_monochrome_cursor_bgra(w: usize, h: usize, and_plane: &[u8], xor_plane: &[u8]) -> Vec<u8> {
    let stride = ((w + 15) / 16) * 2;
    let mut bgra = vec![0u8; w * h * 4];
    for y in 0..h {
        let row = y * stride;
        for x in 0..w {
            let byte_idx = row + (x / 8);
            let shift = 7 - (x % 8);
            let and_bit = (and_plane[byte_idx] >> shift) & 1;
            let xor_bit = (xor_plane[byte_idx] >> shift) & 1;
            let px: [u8; 4] = match (and_bit, xor_bit) {
                (0, 0) => [0, 0, 0, 0xFF],       // black
                (0, 1) => [0xFF, 0xFF, 0xFF, 0xFF], // white
                (1, 0) => [0, 0, 0, 0],          // transparent
                _ => [0, 0, 0, 0xFF],            // invert fallback -> opaque black
            };
            let dst = (y * w + x) * 4;
            bgra[dst..dst + 4].copy_from_slice(&px);
        }
    }
    bgra
}

pub unsafe extern "win64" fn CreateCursor(
    _inst: HINSTANCE,
    xhot: i32,
    yhot: i32,
    w: i32,
    h: i32,
    and: *const u8,
    xor: *const u8,
) -> usize {
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) || and.is_null() || xor.is_null() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    // Monochrome masks, rows padded to 16 bits.
    let wu = w as usize;
    let hu = h as usize;
    let stride = ((wu + 15) / 16) * 2;
    let n = stride * hu;
    if !super::guest::valid(and as usize, n, false) || !super::guest::valid(xor as usize, n, false) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let a = std::slice::from_raw_parts(and, n);
    let x = std::slice::from_raw_parts(xor, n);
    let blank = a.iter().all(|&b| b == 0xFF) && x.iter().all(|&b| b == 0);
    let bgra = decode_monochrome_cursor_bgra(wu, hu, a, x);
    let x_hotspot = xhot.clamp(0, w - 1) as u32;
    let y_hotspot = yhot.clamp(0, h - 1) as u32;
    let icon = IconData {
        origin: None,
        alpha: false,
        mono_xor: Some(x.to_vec()),
        f_icon: false,
        x_hotspot,
        y_hotspot,
        width: w as u32,
        height: h as u32,
        bpp: 1,
        is_png: false,
        raw_data: Vec::new(),
        bgra_pixels: bgra,
        and_mask: a.to_vec(),
        shared: false,
    };
    let shape = if blank {
        Shape::Blank
    } else {
        shape_from_icon_data(&icon)
    };
    let hc = NEXT_ICON.fetch_add(4, Ordering::Relaxed);
    cursors().lock().unwrap().insert(hc, Cursor { shape });
    icons().lock().unwrap().insert(hc, icon);
    log::debug!(
        "CreateCursor {w}x{h} hot=({x_hotspot},{y_hotspot}) -> {hc:#x} ({})",
        if blank { "blank" } else { "custom" }
    );
    hc
}

pub unsafe extern "win64" fn DestroyCursor(h: usize) -> BOOL {
    destroy_icon_or_cursor(h)
}

pub unsafe extern "win64" fn SetSystemCursor(handle: usize, id: u32) -> BOOL {
    let result = stock_cursor::replace(handle, id);
    if result != FALSE {
        crate::misc::win32u::release_cursor(handle);
    }
    result
}

pub(super) fn reset_system_cursors() {
    stock_cursor::reset();
}

// ---------------------------------------------------------------------------
// Current cursor, display counter, relative mode
// ---------------------------------------------------------------------------

static CURRENT: AtomicUsize = AtomicUsize::new(SYSTEM_BASE + 32512);
static SHOW_COUNT: AtomicI32 = AtomicI32::new(0);
static NO_CAPTURE_HIDDEN: AtomicBool = AtomicBool::new(false);

fn dpi_cursor_links() -> &'static Mutex<HashMap<(usize, u32), usize>> {
    static LINKS: std::sync::OnceLock<Mutex<HashMap<(usize, u32), usize>>> =
        std::sync::OnceLock::new();
    LINKS.get_or_init(Default::default)
}

pub(crate) fn is_valid_cursor_or_icon(handle: usize) -> bool {
    if handle == 0 {
        return false;
    }
    if (SYSTEM_BASE..SYSTEM_BASE + 0x10000).contains(&handle)
        && system_shape((handle - SYSTEM_BASE) as u16).is_some()
    {
        return true;
    }
    icons().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&handle)
        || cursors().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&handle)
}

pub(crate) fn link_dpi_cursor(base: usize, dpi_cursor: usize, dpi: u32) -> BOOL {
    if !is_valid_cursor_or_icon(base) || !is_valid_cursor_or_icon(dpi_cursor) {
        set_error(e::INVALID_CURSOR_HANDLE);
        return FALSE;
    }
    if !(48..=960).contains(&dpi) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    dpi_cursor_links()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((base, dpi), dpi_cursor);
    TRUE
}

static DPI_CURSOR_SCALING_DISABLED: AtomicBool = AtomicBool::new(false);

// USER32 26100, ordinal 2598 (RVA 76f30): one-way process setting.
pub(super) unsafe extern "win64" fn disable_dpi_cursor_scaling_for_process() -> BOOL {
    DPI_CURSOR_SCALING_DISABLED.store(true, Ordering::Release);
    TRUE
}

pub(crate) fn dpi_cursor_for(base: usize, dpi: u32) -> Option<usize> {
    if DPI_CURSOR_SCALING_DISABLED.load(Ordering::Acquire) {
        return None;
    }
    let linked = dpi_cursor_links()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(base, dpi))
        .copied()?;
    is_valid_cursor_or_icon(linked).then_some(linked)
}

pub(crate) fn hide_cursor_no_capture() -> usize {
    if super::input::capture_window() != 0 {
        return 0;
    }
    NO_CAPTURE_HIDDEN.store(true, Ordering::Release);
    update_state();
    crate::misc::win32u::glass297::on_cursor_state_changed();
    1
}
static RELATIVE: AtomicBool = AtomicBool::new(false);
static POS_X: AtomicI32 = AtomicI32::new(0);
static POS_Y: AtomicI32 = AtomicI32::new(0);
struct Clips {
    app: Option<RECT>,
    shell: Vec<RECT>,
    rotation: u32,
}

static CLIP: Mutex<Clips> = Mutex::new(Clips { app: None, shell: Vec::new(), rotation: 1 });

impl Clips {
    // CMouseProcessor::GetMouseCoordinateRelative (26100.863, 1b5934).
    // Rotate the relative delta only, before applying either clip.
    fn relative(&self, p: POINT, dx: i32, dy: i32) -> POINT {
        let (x, y) = match self.rotation {
            2 => (p.x.saturating_sub(dy), p.y.saturating_add(dx)),
            3 => (p.x.saturating_sub(dx), p.y.saturating_sub(dy)),
            4 => (p.x.saturating_add(dy), p.y.saturating_sub(dx)),
            _ => (p.x.saturating_add(dx), p.y.saturating_add(dy)),
        };
        POINT { x, y }
    }

    // win32kbase 26100.863 CCursorClip::BoundPoint (16270, 165bc):
    // apply the app clip first, then the nearest shell region by Manhattan
    // distance. A point already inside any region wins; ties keep input order.
    fn bound(&self, p: POINT) -> POINT {
        let p = clip_to_app(p, self.app);
        let mut best = p;
        let mut distance = u64::MAX;
        for r in &self.shell {
            if r.contains(p.x, p.y) {
                return p;
            }
            let x = p.x.clamp(r.left, r.right - 1);
            let y = p.y.clamp(r.top, r.bottom - 1);
            let d = u64::from(x.abs_diff(p.x)) + u64::from(y.abs_diff(p.y));
            if d < distance {
                best = POINT { x, y };
                distance = d;
            }
        }
        best
    }

    fn move_to(&self, requested: POINT) -> (POINT, bool) {
        let p = self.bound(requested);
        let old_x = POS_X.swap(p.x, Ordering::Relaxed);
        let old_y = POS_Y.swap(p.y, Ordering::Relaxed);
        (p, old_x != p.x || old_y != p.y)
    }
}

// Called under the guest window table lock. Never warp the host cursor or
// dispatch messages while changing the shell's virtual cursor regions.
pub(super) fn set_shell_clip(rotation: u32, regions: Vec<RECT>) {
    let mut clip = CLIP.lock().unwrap();
    clip.rotation = rotation;
    clip.shell = regions;
    if !clip.shell.is_empty() {
        clip.move_to(cursor_pos());
    }
}

pub fn relative_mode() -> bool {
    RELATIVE.load(Ordering::Acquire)
}

/// Immediately clear relative mode on the AppKit main thread upon focus loss / Cmd-Tab /
/// live resize so `events.rs` stops treating pointer events as captured with zero queue latency.
pub fn on_native_focus_lost() {
    if RELATIVE.swap(false, Ordering::AcqRel) {
        log::info!("cursor relative mode off (native focus lost)");
    }
}

pub fn cursor_pos() -> POINT {
    POINT { x: POS_X.load(Ordering::Relaxed), y: POS_Y.load(Ordering::Relaxed) }
}

/// Updated by the backend from native mouse events (not in relative mode).
pub fn set_cached_pos(p: POINT) {
    CLIP.lock().unwrap().move_to(p);
}

/// Advance the virtual cursor position by `(dx, dy)` Win32 pixels while in relative mode
/// (used for games that hide/capture the cursor and still read `GetCursorPos`/`WM_MOUSEMOVE`).
/// Clamps to the active `ClipCursor` rect, or to `fallback_bounds` (the target window's client
/// rect) when no explicit clip rect is set.
pub fn advance_virtual_pos(dx: i32, dy: i32, fallback_bounds: Option<RECT>) -> POINT {
    let clip = CLIP.lock().unwrap();
    let mut next = clip.relative(cursor_pos(), dx, dy);
    if clip.app.is_none() {
        next = clip_to_app(next, fallback_bounds.filter(|r| r.right > r.left && r.bottom > r.top));
    }
    clip.move_to(next).0
}

pub fn clip_rect() -> Option<RECT> {
    CLIP.lock().unwrap().app
}

pub(super) fn bound_guest_point(p: POINT) -> POINT {
    CLIP.lock().unwrap().bound(p)
}

pub(super) fn relative_guest_point(p: POINT, dx: i32, dy: i32) -> POINT {
    let clip = CLIP.lock().unwrap();
    clip.bound(clip.relative(p, dx, dy))
}

fn clip_to_app(p: POINT, app: Option<RECT>) -> POINT {
    match app {
        Some(r) if r.right >= r.left && r.bottom >= r.top => {
            let max_x = if r.right > r.left { r.right - 1 } else { r.left };
            let max_y = if r.bottom > r.top { r.bottom - 1 } else { r.top };
            POINT { x: p.x.clamp(r.left, max_x), y: p.y.clamp(r.top, max_y) }
        }
        _ => p,
    }
}

fn current_shape() -> Option<Shape> {
    let h = CURRENT.load(Ordering::Acquire);
    if h == 0 {
        return None;
    }
    if let Some(c) = cursors().lock().unwrap().get(&h) {
        return Some(c.shape.clone());
    }
    // System cursors are valid before anyone called LoadCursor (the
    // initial cursor is IDC_ARROW).
    if (SYSTEM_BASE..SYSTEM_BASE + 0x10000).contains(&h) {
        return system_shape((h - SYSTEM_BASE) as u16);
    }
    None
}

pub fn has_clip_rect() -> bool {
    clip_rect().is_some_and(|r| r.right >= r.left && r.bottom >= r.top)
}

/// Inputs to [`should_use_relative_mode`] (kept pure for deterministic unit testing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RelativeModeInputs {
    pub hidden: bool,
    pub app_active: bool,
    pub active_window: bool,
    pub raw_mouse_registered: bool,
    pub has_clip_rect: bool,
    pub lock_cursor_allowed: bool,
    pub capture_disallowed: bool,
    pub live_resizing: bool,
    pub on_nonclient: bool,
    pub already_relative: bool,
}

/// Decide whether hidden-cursor relative FPS mouse mode (`CGAssociateMouseAndMouseCursorPosition(0)`)
/// should be engaged.
///
/// Engages whenever the game is active in the foreground, hides the cursor (`ShowCursor < 0` or
/// `SetCursor(NULL/blank)`), and either clips the cursor (`ClipCursor`), registers raw mouse input
/// for camera (`RegisterRawInputDevices((1, 2))`), or runs in fullscreen / `PORT_LOCK_CURSOR=1`.
/// Releases immediately on focus loss, live resize, `PORT_LOCK_CURSOR=0`, or while hovering the
/// macOS title bar prior to capture acquisition.
pub(crate) fn should_use_relative_mode(i: RelativeModeInputs) -> bool {
    if i.capture_disallowed || !i.hidden || !i.app_active || !i.active_window || i.live_resizing {
        return false;
    }
    let wants_capture = i.raw_mouse_registered || i.has_clip_rect || i.lock_cursor_allowed;
    if !wants_capture {
        return false;
    }
    i.already_relative || !i.on_nonclient
}

/// Recompute the native cursor state (visibility, shape, relative mode).
pub fn update_state() {
    let shape = current_shape();
    let hidden = SHOW_COUNT.load(Ordering::Acquire) < 0 || matches!(shape, None | Some(Shape::Blank));
    let app_active = super::input::app_active();
    let active_window = super::input::active_window() != 0;
    let already_relative = RELATIVE.load(Ordering::Acquire);
    let relative = should_use_relative_mode(RelativeModeInputs {
        hidden,
        app_active,
        active_window,
        raw_mouse_registered: super::input::raw_mouse_registered(),
        has_clip_rect: has_clip_rect(),
        lock_cursor_allowed: crate::macos::lock_cursor_allowed(),
        capture_disallowed: crate::macos::cursor_capture_disallowed(),
        live_resizing: crate::macos::live_resizing(),
        on_nonclient: crate::macos::mouse_on_nonclient(),
        already_relative,
    });
    let was = RELATIVE.swap(relative, Ordering::AcqRel);
    if was != relative {
        log::info!("cursor relative mode {}", if relative { "ON" } else { "off" });
    }
    let ours = app_active && active_window;
    crate::macos::cursor_update(crate::macos::CursorState {
        hidden: hidden && ours,
        shape: shape.unwrap_or(Shape::Arrow),
        relative,
    });
}

pub fn set_cursor(h: usize) -> usize {
    NO_CAPTURE_HIDDEN.store(false, Ordering::Release);
    let old = CURRENT.swap(h, Ordering::AcqRel);
    if old != h {
        update_state();
    }
    crate::misc::win32u::glass297::on_cursor_state_changed();
    old
}

pub unsafe extern "win64" fn SetCursor(h: usize) -> usize {
    set_cursor(h)
}

/// Static-frame branch of Wine 12.0-rc2 dlls/win32u/cursoricon.c
/// NtUserGetCursorFrameInfo (LGPL-2.1-or-later, see icon_api.rs for credits).
/// Static cursors and icons ignore the step index. A multi-frame win32u
/// client can supply decoded handles and per-step timing separately.
pub unsafe extern "win64" fn GetCursorFrameInfo(
    handle: usize,
    _reserved: u32,
    step: u32,
    rate: *mut u32,
    steps: *mut u32,
) -> usize {
    let valid = |p: *mut u32| {
        !p.is_null()
            && crate::kernel32::memory::inaccessible(p as usize, 4, true).is_none()
            && crate::heap::size(p.cast()).is_none_or(|len| len >= 4)
    };
    if !valid(rate) || !valid(steps) {
        return 0;
    }
    if let Some((frame, delay, count)) = crate::misc::win32u::animated_frame(handle, step) {
        if frame == 0 { return 0; }
        rate.write_unaligned(delay);
        steps.write_unaligned(count);
        return frame;
    }
    stock_cursor::ensure(handle);
    let cursor = cursors().lock().unwrap().contains_key(&handle);
    if !cursor && !icons().lock().unwrap().contains_key(&handle) {
        set_error(e::INVALID_CURSOR_HANDLE);
        return 0;
    }
    rate.write_unaligned(0);
    steps.write_unaligned(1);
    handle
}

pub unsafe extern "win64" fn GetCursor() -> usize {
    let handle = CURRENT.load(Ordering::Acquire);
    stock_cursor::ensure(handle);
    handle
}

/// Process-wide display counter (Windows keeps one per thread; AW2 funnels
/// every call through its pump thread). Returns the new count.
pub unsafe extern "win64" fn ShowCursor(show: BOOL) -> i32 {
    if show != 0 {
        NO_CAPTURE_HIDDEN.store(false, Ordering::Release);
    }
    let n = if show != 0 { SHOW_COUNT.fetch_add(1, Ordering::AcqRel) + 1 } else { SHOW_COUNT.fetch_sub(1, Ordering::AcqRel) - 1 };
    if n == 0 || n == -1 {
        update_state();
    }
    crate::misc::win32u::glass297::on_cursor_state_changed();
    n
}

pub unsafe extern "win64" fn GetCursorPos(p: *mut POINT) -> BOOL {
    if p.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    p.write_unaligned(cursor_pos());
    TRUE
}

pub unsafe extern "win64" fn GetPhysicalCursorPos(p: *mut POINT) -> BOOL {
    GetCursorPos(p)
}

pub unsafe extern "win64" fn SetCursorPos(x: i32, y: i32) -> BOOL {
    let (p, moved, warp) = {
        let clip = CLIP.lock().unwrap();
        let (p, moved) = clip.move_to(POINT { x, y });
        (p, moved, clip.shell.is_empty())
    };
    let time = tick_ms();
    super::input::record_mouse_move(p, time, 0);
    if warp && !relative_mode()
        && moved
        && super::input::app_active()
        && !crate::macos::cursor_capture_disallowed()
        && !crate::macos::live_resizing()
        && !crate::macos::mouse_on_nonclient()
    {
        crate::macos::cursor_warp(p);
    }
    // Windows generates a WM_MOUSEMOVE when SetCursorPos actually moves the cursor
    // (avoid spamming when a game re-centers to the same point every frame).
    if moved {
        let target = {
            let cap = super::input::GetCapture() as usize;
            if cap != 0 {
                cap
            } else {
                super::window::WindowFromPoint(p) as usize
            }
        };
        if target != 0 {
            if let (Some(o), Some(w)) = (super::window::client_origin_screen(target), super::window::get(target)) {
                if let Some(q) = super::message::queue_of(w.tid) {
                    q.post_input_with_source(super::message::InputMsg {
                        msg: MSG {
                            hwnd: target,
                            message: wm::MOUSEMOVE,
                            wparam: 0,
                            lparam: make_long(p.x - o.x, p.y - o.y),
                            time,
                            pt: p,
                            l_private: 0,
                        },
                        chars: Vec::new(),
                        ll_checked: false,
                        injected: None,
                        seq: 0,
                    }, true);
                }
            }
        }
    }
    TRUE
}

pub unsafe extern "win64" fn SetPhysicalCursorPos(x: i32, y: i32) -> BOOL {
    SetCursorPos(x, y)
}

/// Confines the cursor (Windows clips the real pointer):
/// * inverted rectangles (`left > right || top > bottom`) are rejected with
///   `ERROR_INVALID_PARAMETER` / `FALSE` (matching Wine 11.23 `dlls/win32u/input.c`
///   `NtUserClipCursor`, LGPL-2.1-or-later);
/// * valid clip rectangles are clamped to the virtual screen bounds;
/// * the reported Win32 cursor position is always clamped to the clip rect;
/// * when the cursor is hidden while active, engages relative mode
///   (`CGAssociateMouseAndMouseCursorPosition(0)`) so the OS cursor can never
///   escape the window;
/// * when the cursor is visible while active (and `PORT_LOCK_CURSOR=0` is not
///   set), warps the pointer back inside the clip rectangle whenever motion
///   crosses outside (see [`clip_violation`]);
/// * automatically suspends on focus loss / Cmd-Tab / live resize and
///   re-acquires on refocus.
pub unsafe extern "win64" fn ClipCursor(r: *const RECT) -> BOOL {
    let v = if r.is_null() {
        None
    } else {
        let rc = r.read_unaligned();
        if rc.left > rc.right || rc.top > rc.bottom {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
        let vs = super::misc::virtual_screen();
        let clamped = if let Some(inter) = rc.intersect(&vs) {
            inter
        } else {
            let l = rc.left.clamp(vs.left, vs.right);
            let t = rc.top.clamp(vs.top, vs.bottom);
            let rr = rc.right.clamp(vs.left, vs.right).max(l);
            let b = rc.bottom.clamp(vs.top, vs.bottom).max(t);
            RECT::new(l, t, rr, b)
        };
        Some(clamped)
    };
    let now_active = v.is_some();
    let (prev_active, warp) = {
        let mut guard = CLIP.lock().unwrap();
        let prev = guard.app.is_some();
        guard.app = v;
        let warp = v.and_then(|_| {
            let (p, moved) = guard.move_to(cursor_pos());
            (moved && guard.shell.is_empty()).then_some(p)
        });
        (prev, warp)
    };
    log::debug!("ClipCursor({v:?})");
    if prev_active != now_active {
        update_state();
    }
    if let Some(c) = warp {
        if super::input::app_active() && !relative_mode()
            && !crate::macos::cursor_capture_disallowed()
            && !crate::macos::live_resizing()
            && !crate::macos::mouse_on_nonclient()
        {
            crate::macos::cursor_warp(c);
        }
    }
    TRUE
}

/// Main thread, on native pointer motion: if a clip rectangle is set, the app is active,
/// cursor capture is not explicitly disabled, and we are not in relative mode or dragging
/// the title bar / live-resizing, return the clamped Win32 screen point to warp back to.
pub fn clip_violation(screen: POINT) -> Option<POINT> {
    if crate::macos::cursor_capture_disallowed()
        || relative_mode()
        || !super::input::app_active()
        || crate::macos::live_resizing()
        || crate::macos::mouse_on_nonclient()
    {
        return None;
    }
    let c = clip_to_app(screen, clip_rect());
    (c != screen).then_some(c)
}

pub unsafe extern "win64" fn GetClipCursor(r: *mut RECT) -> BOOL {
    if r.is_null() {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let rect = clip_rect().unwrap_or_else(super::misc::virtual_screen);
    r.write_unaligned(rect);
    TRUE
}

#[repr(C)]
pub struct CURSORINFO {
    pub cb_size: u32,
    pub flags: u32,
    pub cursor: usize,
    pub pos: POINT,
}

pub(crate) fn raw_cursor_state() -> (usize, bool) {
    let cursor = CURRENT.load(Ordering::Acquire);
    let visible = cursor != 0 && SHOW_COUNT.load(Ordering::Acquire) >= 0
        && !NO_CAPTURE_HIDDEN.load(Ordering::Acquire);
    (cursor, visible)
}

pub unsafe extern "win64" fn GetCursorInfo(ci: *mut CURSORINFO) -> BOOL {
    let size = std::mem::size_of::<CURSORINFO>();
    if !super::guest::valid(ci as usize, size, true) || ci.cast::<u32>().read_unaligned() != size as u32 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let (raw, visible) = raw_cursor_state();
    let cursor = crate::misc::win32u::glass297::effective_cursor_for(raw, visible);
    stock_cursor::ensure(cursor);
    ci.write_unaligned(CURSORINFO {
        cb_size: size as u32,
        flags: if crate::misc::win32u::suppress293::is_cursor_suppressed() {
            2 // CURSOR_SUPPRESSED excludes CURSOR_SHOWING.
        } else {
            visible as u32
        },
        cursor,
        pos: cursor_pos(),
    });
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_bitmap_runs_use_bottom_up_palette_and_declared_size() {
        for (bpp, compression, dark) in [(4u8, 2u8, 0x11u8), (8, 1, 1)] {
            let mut dib = vec![0u8; 40];
            dib[0] = 40;
            dib[4] = 3;
            dib[8] = 2;
            dib[12] = 1;
            dib[14] = bpp;
            dib[16] = compression;
            dib[20] = 8;
            dib[32] = 2;
            dib.extend_from_slice(&[0x22, 0x33, 0x44, 0, 0x88, 0x99, 0xaa, 0]);
            dib.extend_from_slice(&[3, dark, 0, 0, 3, 0, 0, 1]);
            let (w, h, pixels) = decode_dib_bitmap_to_bgra(&dib).unwrap();
            assert_eq!((w, h), (3, 2));
            assert_eq!(pixels[..12], [0x22u8, 0x33, 0x44, 255].repeat(3));
            assert_eq!(pixels[12..], [0x88u8, 0x99, 0xaa, 255].repeat(3));
            dib[20] = 4;
            assert!(decode_dib_bitmap_to_bgra(&dib).is_none());
            dib[20] = 8;
            dib[8..12].copy_from_slice(&(-2i32).to_le_bytes());
            assert!(decode_dib_bitmap_to_bgra(&dib).is_none());
        }
    }

    #[test]
    fn static_cursor_frames_ignore_step_and_reject_bad_outputs_without_writes() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let api: unsafe extern "win64" fn(usize, u32, u32, *mut u32, *mut u32) -> usize =
            GetCursorFrameInfo;
        assert_eq!(crate::lookup("user32.dll", "GetCursorFrameInfo"), Some(api as *const ()));
        unsafe {
            let handle = LoadCursorW(NULL, 32512 as LPCWSTR);
            assert_ne!(handle, 0);
            let mut storage = [0xadu8; 10];
            let rate = storage.as_mut_ptr().add(1).cast::<u32>();
            let steps = rate.add(1);
            assert_eq!(api(0, 0, 0, rate, steps), 0);
            assert_eq!(api(handle, 0, 0, rate, std::ptr::null_mut()), 0);
            assert_eq!(api(handle, 0, 0, usize::MAX as *mut u32, steps), 0);
            assert_eq!(storage, [0xad; 10]);
            assert_eq!(api(handle, 0xdead, 0xdead, rate, steps), handle);
            assert_eq!((rate.read_unaligned(), steps.read_unaligned()), (0, 1));
            assert_eq!((storage[0], storage[9]), (0xad, 0xad));

            let dib = build_dib_icon_32(4, 4, [32, 44, 90, 255]);
            let icon = CreateIconFromResourceEx(dib.as_ptr(), dib.len() as u32, TRUE, 0x30000, 4, 4, 0);
            let copy = copy_icon_resized(icon, 2, 3);
            assert_ne!(copy, 0);
            assert_ne!(copy, icon);
            assert_eq!(DestroyIcon(icon), TRUE);
            assert_eq!(api(icon, 0, 0, rate, steps), 0);
            let frame = icon_frame(copy).unwrap();
            assert_eq!((frame.0, frame.1), (2, 3));
            assert_eq!(&frame.2[..4], &[32, 44, 90, 255]);
            assert_eq!(DestroyIcon(copy), TRUE);
        }
    }

    #[test]
    fn show_cursor_counter_and_handles() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let base = ShowCursor(TRUE) - 1;
            assert_eq!(ShowCursor(FALSE), base);
            assert_eq!(ShowCursor(FALSE), base - 1);
            assert_eq!(ShowCursor(TRUE), base);
            let a = LoadCursorA(std::ptr::null_mut(), 32512 as LPCSTR);
            assert_ne!(a, 0);
            assert_eq!(a, LoadCursorW(std::ptr::null_mut(), 32512 as LPCWSTR));
            let and = [0xFFu8; 8];
            let xor = [0u8; 8];
            let c = CreateCursor(std::ptr::null_mut(), 0, 0, 16, 4, and.as_ptr(), xor.as_ptr());
            assert_ne!(c, 0);
            assert_eq!(DestroyCursor(c), TRUE);
        }
    }

    struct CursorModeGuard {
        hwnd: HWND,
        class_name: Vec<u16>,
        prev_current: usize,
        prev_no_cap: bool,
        prev_show: i32,
        prev_pos: POINT,
        prev_clip: Option<RECT>,
        prev_active: bool,
        prev_win: usize,
        prev_dxgi: bool,
        prev_borderless: bool,
        prev_in_client: bool,
        prev_on_nc: bool,
        prev_resizing: bool,
        unregister_raw_mouse: bool,
    }

    impl CursorModeGuard {
        fn new(class: &str, unregister_raw_mouse: bool) -> Self {
            let mut guard = Self {
                hwnd: std::ptr::null_mut(),
                class_name: Vec::new(),
                prev_current: CURRENT.load(Ordering::Acquire),
                prev_no_cap: NO_CAPTURE_HIDDEN.load(Ordering::Acquire),
                prev_show: SHOW_COUNT.load(Ordering::Acquire),
                prev_pos: cursor_pos(),
                prev_clip: CLIP.lock().unwrap_or_else(|e| e.into_inner()).app,
                prev_active: super::super::input::app_active(),
                prev_win: super::super::input::active_window(),
                prev_dxgi: crate::macos::dxgi_fullscreen_active(),
                prev_borderless: crate::macos::borderless_fullscreen_active(),
                prev_in_client: crate::macos::mouse_in_client(),
                prev_on_nc: crate::macos::mouse_on_nonclient(),
                prev_resizing: crate::macos::live_resizing(),
                unregister_raw_mouse,
            };
            let atom = super::super::class::register(super::super::class::ClassDesc {
                name: class.to_owned(),
                style: 0,
                wndproc: super::super::WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                icon_sm: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                unicode: true,
            });
            assert_ne!(atom, 0);
            guard.class_name = crate::strings::to_wide_z(class);
            guard.hwnd = unsafe {
                super::super::window::CreateWindowExW(
                    0,
                    guard.class_name.as_ptr(),
                    std::ptr::null(),
                    super::super::ws::POPUP,
                    0,
                    0,
                    1280,
                    720,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            assert!(!guard.hwnd.is_null());
            CURRENT.store(SYSTEM_BASE + 32512, Ordering::Release);
            NO_CAPTURE_HIDDEN.store(false, Ordering::Release);
            guard
        }

        fn hwnd(&self) -> usize {
            self.hwnd as usize
        }
    }

    impl Drop for CursorModeGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.hwnd.is_null() {
                    let h = self.hwnd as usize;
                    super::super::input::native_deactivated(h);
                    if super::super::window::exists(h) {
                        let _ = super::super::window::DestroyWindow(self.hwnd);
                    }
                }
                if !self.class_name.is_empty() {
                    let _ = super::super::class::UnregisterClassW(
                        self.class_name.as_ptr(),
                        std::ptr::null_mut(),
                    );
                }
                if self.unregister_raw_mouse {
                    let dev_rem = super::super::input::RAWINPUTDEVICE {
                        usage_page: 1,
                        usage: 2,
                        flags: 1, // RIDEV_REMOVE
                        target: 0,
                    };
                    let _ = super::super::input::RegisterRawInputDevices(&dev_rem, 1, 16);
                }
                crate::macos::set_dxgi_fullscreen_active(self.prev_dxgi);
                crate::macos::set_borderless_fullscreen_active(self.prev_borderless);
                crate::macos::set_mouse_in_client(self.prev_in_client);
                crate::macos::set_mouse_on_nonclient(self.prev_on_nc);
                crate::macos::set_live_resizing(self.prev_resizing);
                CLIP.lock().unwrap_or_else(|e| e.into_inner()).app = self.prev_clip;
                POS_X.store(self.prev_pos.x, Ordering::Relaxed);
                POS_Y.store(self.prev_pos.y, Ordering::Relaxed);
                CURRENT.store(self.prev_current, Ordering::Release);
                NO_CAPTURE_HIDDEN.store(self.prev_no_cap, Ordering::Release);
                SHOW_COUNT.store(self.prev_show, Ordering::Release);
                if self.prev_active
                    && self.prev_win != 0
                    && super::super::window::get(self.prev_win)
                        .is_some_and(|w| w.tid == crate::teb::thread_id())
                {
                    super::super::input::set_active_window(self.prev_win, true);
                }
                update_state();
            }
        }
    }

    #[test]
    fn relative_mode_follows_dxgi_fullscreen_clip_and_override() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| {
            let guard = CursorModeGuard::new("CursorRelativeModeTestWnd", true);
            crate::macos::with_lock_cursor_override(None, || unsafe {
                let hwnd = guard.hwnd();
                let dev_add = super::super::input::RAWINPUTDEVICE {
                    usage_page: 1,
                    usage: 2,
                    flags: 0,
                    target: 0,
                };
                let dev_rem = super::super::input::RAWINPUTDEVICE {
                    usage_page: 1,
                    usage: 2,
                    flags: 1, // RIDEV_REMOVE
                    target: 0,
                };
                assert_eq!(super::super::input::RegisterRawInputDevices(&dev_add, 1, 16), TRUE);
                super::super::input::set_active_window(hwnd, true);
                SHOW_COUNT.store(-1, Ordering::Release);
                crate::macos::set_dxgi_fullscreen_active(false);
                crate::macos::set_borderless_fullscreen_active(false);
                crate::macos::set_mouse_in_client(true);
                crate::macos::set_mouse_on_nonclient(false);
                crate::macos::set_live_resizing(false);
                ClipCursor(std::ptr::null());
                update_state();

                // 1. Framed windowed mode with hidden cursor + raw mouse (no ClipCursor, e.g. AW2):
                //    relative mode engages so the cursor cannot escape the window.
                assert!(relative_mode());
                assert!(!crate::macos::lock_cursor_allowed());

                // 2. Visible cursor in menu disables relative mode even with raw mouse registered.
                SHOW_COUNT.store(0, Ordering::Release);
                update_state();
                assert!(!relative_mode());

                // 3. Re-hiding while hovering the macOS title bar (non-client) defers acquisition
                //    until the pointer enters the client area.
                crate::macos::set_mouse_on_nonclient(true);
                SHOW_COUNT.store(-1, Ordering::Release);
                update_state();
                assert!(!relative_mode());
                crate::macos::set_mouse_on_nonclient(false);
                update_state();
                assert!(relative_mode());

                // 4. Once relative mode is active, stale mouse_in_client=false does NOT drop capture,
                //    but live resize and focus loss immediately release it.
                crate::macos::set_mouse_in_client(false);
                update_state();
                assert!(relative_mode());
                crate::macos::set_live_resizing(true);
                update_state();
                assert!(!relative_mode());
                crate::macos::set_live_resizing(false);
                update_state();
                assert!(relative_mode());

                // 5. Hidden + ClipCursor engages relative mode even WITHOUT raw mouse registration.
                assert_eq!(super::super::input::RegisterRawInputDevices(&dev_rem, 1, 16), TRUE);
                update_state();
                assert!(!relative_mode());
                let rect = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
                assert_eq!(ClipCursor(&rect), TRUE);
                assert!(relative_mode());
                assert_eq!(ClipCursor(std::ptr::null()), TRUE);
                assert!(!relative_mode());

                // 6. Runtime DXGI or borderless fullscreen enables lock_cursor_allowed + relative mode.
                crate::macos::set_borderless_fullscreen_active(true);
                update_state();
                assert!(crate::macos::lock_cursor_allowed());
                assert!(relative_mode());
                crate::macos::set_borderless_fullscreen_active(false);
                update_state();
                assert!(!crate::macos::lock_cursor_allowed());
                assert!(!relative_mode());
                crate::macos::set_dxgi_fullscreen_active(true);
                update_state();
                assert!(crate::macos::lock_cursor_allowed());
                assert!(relative_mode());

                // 7. Explicit disable override (PORT_LOCK_CURSOR=0 / AW2_LOCK_CURSOR=0) suppresses both.
                crate::macos::with_lock_cursor_override(Some(false), || {
                    update_state();
                    assert!(!crate::macos::lock_cursor_allowed());
                    assert!(!relative_mode());
                });

                // 8. Immediate native focus loss + Win32 deactivation release relative mode,
                //    and refocusing re-acquires it cleanly.
                on_native_focus_lost();
                assert!(!relative_mode());
                update_state();
                assert!(relative_mode());
                super::super::input::native_deactivated(hwnd);
                assert!(!relative_mode());
                super::super::input::set_active_window(hwnd, true);
                assert!(relative_mode());
            });
        })
        .join()
        .unwrap();
    }

    #[test]
    fn clip_cursor_validation_and_windowed_confinement() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| {
            let guard = CursorModeGuard::new("CursorClipConfinementTestWnd", false);
            crate::macos::with_lock_cursor_override(None, || unsafe {
                let hwnd = guard.hwnd();
                super::super::input::set_active_window(hwnd, true);
                SHOW_COUNT.store(0, Ordering::Release);
                crate::macos::set_dxgi_fullscreen_active(false);
                crate::macos::set_borderless_fullscreen_active(false);
                crate::macos::set_mouse_on_nonclient(false);
                crate::macos::set_live_resizing(false);
                ClipCursor(std::ptr::null());
                update_state();

                // Valid clip rect confines visible cursor even in framed windowed mode.
                let r = RECT { left: 100, top: 200, right: 900, bottom: 700 };
                assert_eq!(ClipCursor(&r), TRUE);
                assert!(has_clip_rect());
                assert_eq!(clip_violation(POINT { x: 500, y: 400 }), None);
                assert_eq!(clip_violation(POINT { x: 20, y: 400 }), Some(POINT { x: 100, y: 400 }));
                assert_eq!(clip_violation(POINT { x: 950, y: 750 }), Some(POINT { x: 899, y: 699 }));

                // Inverted rect fails with ERROR_INVALID_PARAMETER and preserves existing clip rect.
                let bad = RECT { left: 500, top: 200, right: 400, bottom: 700 };
                assert_eq!(ClipCursor(&bad), FALSE);
                assert_eq!(clip_rect(), Some(r));

                // Zero-size point clip is valid on Windows and pins to (left, top).
                let pt_clip = RECT { left: 320, top: 240, right: 320, bottom: 240 };
                assert_eq!(ClipCursor(&pt_clip), TRUE);
                assert!(has_clip_rect());
                assert_eq!(clip_violation(POINT { x: 325, y: 245 }), Some(POINT { x: 320, y: 240 }));

                // Title bar hover, live resize, PORT_LOCK_CURSOR=0, and deactivation suppress warps.
                crate::macos::set_mouse_on_nonclient(true);
                assert_eq!(clip_violation(POINT { x: 325, y: 245 }), None);
                crate::macos::set_mouse_on_nonclient(false);
                crate::macos::set_live_resizing(true);
                assert_eq!(clip_violation(POINT { x: 325, y: 245 }), None);
                crate::macos::set_live_resizing(false);
                crate::macos::with_lock_cursor_override(Some(false), || {
                    assert_eq!(clip_violation(POINT { x: 325, y: 245 }), None);
                });
                super::super::input::native_deactivated(hwnd);
                assert_eq!(clip_violation(POINT { x: 325, y: 245 }), None);
            });
        })
        .join()
        .unwrap();
    }

    #[test]
    fn icon_directory_ranking_handles_installed_depth_cursor_sizes_and_short_inputs() {
        fn directory(ty: u16, entries: &[(u16, u16, u16, u16)]) -> Vec<u8> {
            let mut v = vec![0xcc, 0, 0, ty as u8, 0, entries.len() as u8, 0];
            for &(w,h,bits,id) in entries {
                if ty == 1 {
                    v.extend_from_slice(&[w as u8, h as u8, 0, 0]);
                } else {
                    v.extend_from_slice(&w.to_le_bytes());
                    v.extend_from_slice(&h.to_le_bytes());
                }
                v.extend_from_slice(&1u16.to_le_bytes());
                v.extend_from_slice(&bits.to_le_bytes());
                v.extend_from_slice(&128u32.to_le_bytes());
                v.extend_from_slice(&id.to_le_bytes());
            }
            v
        }
        unsafe {
            let mut raw = directory(1, &[(16,16,32,11), (32,32,1,22), (32,32,32,33), (256,256,32,44)]);
            let p = raw.as_mut_ptr().add(1);
            assert_eq!(LookupIconIdFromDirectory(p, TRUE), 33);
            assert_eq!(LookupIconIdFromDirectoryEx(p, TRUE, 32, 32, 1), 22);
            assert_eq!(LookupIconIdFromDirectoryEx(p, TRUE, 24, 24, 0), 11);
            assert_eq!(LookupIconIdFromDirectoryEx(p, TRUE, 240, 240, 0), 44);
            p.write(1);
            assert_eq!(LookupIconIdFromDirectory(p, TRUE), 0);
            let cur = directory(2, &[(32,64,1,4), (16,32,32,5), (48,96,1,6)]);
            let input = cur.as_ptr().add(1);
            assert_eq!(LookupIconIdFromDirectory(input, FALSE), 4);
            assert_eq!(LookupIconIdFromDirectoryEx(input, FALSE, 30, 30, 0), 5);
            assert_eq!(LookupIconIdFromDirectoryEx(input, FALSE, 8, 8, 0), 5);
            let short = crate::heap::alloc(6, true);
            assert!(!short.is_null());
            std::ptr::copy_nonoverlapping(input, short.cast(), 6);
            assert_eq!(LookupIconIdFromDirectory(short.cast(), FALSE), 0);
            assert!(crate::heap::free(short));
            assert_eq!(LookupIconIdFromDirectory(usize::MAX as *const u8, FALSE), 0);
        }
    }

    #[test]
    fn resource_construction_rejects_truncation_and_preserves_cursor_hotspot() {
        unsafe {
            let mut raw = vec![1, 0, 2, 0];
            let dib = build_dib_icon_32(4, 4, [13, 19, 29, 201]);
            raw.extend_from_slice(&dib);
            assert_eq!(CreateIconFromResourceEx(dib.as_ptr(), 44, TRUE, 0x30000, 4, 4, 0), 0);
            assert_eq!(CreateIconFromResourceEx(dib.as_ptr(), dib.len() as u32, TRUE, 0x20000, 0, 0, 0), 0);
            assert_eq!(CreateIconFromResourceEx(raw.as_ptr(), 3, FALSE, 0x30000, 0, 0, 0), 0);
            assert_eq!(CreateIconFromResourceEx(raw.as_ptr(), u32::MAX, TRUE, 0x30000, 0, 0, 0), 0);
            let cursor = CreateIconFromResourceEx(raw.as_ptr(), raw.len() as u32, FALSE, 0x30000, 0, 0, 0);
            assert_ne!(cursor, 0);
            let mut info = std::mem::zeroed();
            assert_eq!(GetIconInfo(cursor, &mut info), TRUE);
            assert_eq!((info.f_icon, info.x_hotspot, info.y_hotspot), (FALSE,1,2));
            assert_eq!(&icon_frame(cursor).unwrap().2[..4], &[13,19,29,201]);
            assert_eq!(crate::misc::gdi32::DeleteObject(info.hbm_color), TRUE);
            assert_eq!(crate::misc::gdi32::DeleteObject(info.hbm_mask), TRUE);
            assert_eq!(DestroyCursor(cursor), TRUE);
            let default_size = CreateIconFromResource(dib.as_ptr(), dib.len() as u32, TRUE, 0x30000);
            assert_ne!(default_size, 0);
            let data = icons().lock().unwrap().remove(&default_size).unwrap();
            assert_eq!((data.width, data.height), (32, 32));
        }
    }

    #[test]
    fn extended_icon_information_preserves_resource_names_and_writes_exact_win64_fields() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pe = build_test_pe_with_icons();
        let module = pe.as_ptr() as HINSTANCE;
        let named = crate::strings::to_wide_z("MAINICON");
        unsafe {
            let numeric = LoadImageW(module, 101 as LPCWSTR, 1, 16, 16, 0);
            let textual = LoadImageW(module, named.as_ptr(), 1, 16, 16, 0);
            let stock = LoadIconW(std::ptr::null_mut(), 32513 as LPCWSTR);
            for (handle,id,name) in [(numeric,101,""),(textual,0,"MAINICON"),(stock,32513,"")] {
                assert_ne!(handle, 0);
                for wide in [true,false] {
                    let size = if wide { 1080usize } else { 560 };
                    let mut storage = vec![0xadu8; size + 2];
                    let out = storage.as_mut_ptr().add(1);
                    let api = if wide { GetIconInfoExW } else { GetIconInfoExA };
                    out.cast::<u32>().write_unaligned(size as u32 - 1);
                    assert_eq!(api(handle, out), FALSE);
                    assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
                    assert!(storage[5..].iter().all(|&b| b == 0xad));
                    out.cast::<u32>().write_unaligned(size as u32);
                    assert_eq!(api(handle, out), TRUE);
                    assert_eq!(out.add(4).cast::<i32>().read_unaligned(), TRUE);
                    assert_eq!(out.add(32).cast::<u16>().read_unaligned(), id);
                    let read = |offset| if wide {
                        crate::strings::from_wide(out.add(offset).cast())
                    } else { crate::strings::from_ansi(out.add(offset)) };
                    assert_eq!(read(if wide {554} else {294}), name);
                    if handle == stock {
                        assert!(read(34).to_ascii_lowercase().ends_with("user32.dll"));
                    }
                    assert_eq!(storage[0], 0xad);
                    assert_eq!(storage[size + 1], 0xad);
                    for offset in [16,24] {
                        let bitmap = out.add(offset).cast::<usize>().read_unaligned();
                        assert_ne!(bitmap, 0);
                        assert_eq!(crate::misc::gdi32::DeleteObject(bitmap), TRUE);
                    }
                }
                assert_eq!(DestroyIcon(handle), TRUE);
            }
        }
    }

    #[test]
    fn common_controls_mirror_color_mask_shared_and_aliased_icons_atomically() {
        use crate::misc::comctl32_v6::MirrorIcon;
        use std::ptr::null_mut;
        unsafe {
            for dll in ["comctl32.dll", "comctl32_v6.dll"] {
                assert_eq!(crate::lookup_ordinal(dll, 414), Some(MirrorIcon as *const ()));
            }
            let mut dib = build_dib_icon_32(9, 2, [20, 30, 40, 50]);
            // The color and AND planes in the source DIB are bottom-up.
            dib[40..44].copy_from_slice(&[1, 2, 3, 101]);
            dib[40 + 9 * 4..40 + 10 * 4].copy_from_slice(&[4, 5, 6, 102]);
            dib[40 + 18 * 4] = 0x80;
            dib[40 + 18 * 4 + 4] = 0x40;
            let h = CreateIconFromResourceEx(dib.as_ptr(), dib.len() as u32, TRUE, 0x30000, 9, 2, 0);
            assert_ne!(h, 0);
            let initial = icons().lock().unwrap()[&h].clone();
            let mut raw = [0x55u8; 10];
            let slot = raw.as_mut_ptr().add(1).cast::<usize>();
            slot.write_unaligned(h);
            let mut bad = usize::MAX;
            assert_eq!(MirrorIcon(slot, &mut bad), FALSE);
            assert_eq!(MirrorIcon(null_mut(), null_mut()), FALSE);
            assert_eq!(MirrorIcon(slot, raw.as_mut_ptr().add(2).cast()), FALSE);
            assert_eq!(icons().lock().unwrap()[&h].bgra_pixels, initial.bgra_pixels);
            assert_eq!(MirrorIcon(slot, slot), TRUE);
            assert_eq!(slot.read_unaligned(), h);
            assert_eq!((raw[0], raw[9]), (0x55, 0x55));
            let mirrored = icons().lock().unwrap()[&h].clone();
            assert_eq!(&mirrored.bgra_pixels[32..36], &[4, 5, 6, 102]);
            assert_eq!(&mirrored.bgra_pixels[68..72], &[1, 2, 3, 101]);
            assert_eq!(&mirrored.and_mask, &[1, 0, 0, 0x80]);
            assert_eq!(MirrorIcon(null_mut(), slot), TRUE);
            let restored = icons().lock().unwrap()[&h].clone();
            assert_eq!(restored.bgra_pixels, initial.bgra_pixels);
            assert_eq!(restored.and_mask, initial.and_mask);
            icons().lock().unwrap().get_mut(&h).unwrap().shared = true;
            let mut alias = h;
            assert_eq!(MirrorIcon(slot, &mut alias), TRUE);
            assert_ne!(alias, h);
            assert_eq!(slot.read_unaligned(), alias);
            assert_eq!(icons().lock().unwrap()[&alias].bgra_pixels, mirrored.bgra_pixels);
            assert_eq!(icons().lock().unwrap()[&h].bgra_pixels, initial.bgra_pixels);
            assert_eq!(DestroyIcon(alias), TRUE);
            icons().lock().unwrap().get_mut(&h).unwrap().shared = false;
            assert_eq!(DestroyIcon(h), TRUE);
        }
    }

    fn static_image_file(kind: u16, images: &[(u8, u8, u16, u16, Vec<u8>)]) -> Vec<u8> {
        let mut file = vec![0; 6 + 16 * images.len()];
        file[2..4].copy_from_slice(&kind.to_le_bytes());
        file[4..6].copy_from_slice(&(images.len() as u16).to_le_bytes());
        for (i, (w, h, x, y, payload)) in images.iter().enumerate() {
            let at = 6 + 16 * i;
            let offset = file.len() as u32;
            file[at] = *w;
            file[at + 1] = *h;
            file[at + 4..at + 6].copy_from_slice(&x.to_le_bytes());
            file[at + 6..at + 8].copy_from_slice(&y.to_le_bytes());
            file[at + 8..at + 12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            file[at + 12..at + 16].copy_from_slice(&offset.to_le_bytes());
            file.extend(payload);
        }
        file
    }

    #[test]
    fn file_images_follow_vfs_select_frames_and_preserve_hotspots_and_pixels() {
        use crate::misc::comctl32_v6 as lists;
        let dir = std::env::temp_dir().join(format!("win32-file-cursor-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\file-cursor", &dir);
        let small = [29, 42, 35, 255];
        let big = [177, 55, 32, 255];
        let bytes = static_image_file(2, &[
            (8, 8, 1, 2, build_dib_icon_32(8, 8, small)),
            (16, 16, 3, 5, build_dib_icon_32(16, 16, big)),
        ]);
        std::fs::write(dir.join("mouse.cur"), &bytes).unwrap();
        let ansi = b"Q:\\file-cursor\\mouse.cur\0";
        let wide = crate::strings::to_wide_z(r"Q:\file-cursor\mouse.cur");
        let mut odd = vec![0u8; 1 + wide.len() * 2];
        for (i, ch) in wide.iter().enumerate() {
            odd[1 + i * 2..3 + i * 2].copy_from_slice(&ch.to_le_bytes());
        }
        unsafe {
            let a = LoadCursorFromFileA(ansi.as_ptr().cast());
            let w = LoadCursorFromFileW(odd.as_ptr().add(1).cast());
            let u = crate::misc::unicows::LoadCursorFromFileW(wide.as_ptr()) as usize;
            assert_ne!(a, w);
            for h in [a, w, u] {
                assert_ne!(h, 0);
                let data = icons().lock().unwrap()[&h].clone();
                assert!(!data.f_icon && !data.shared);
                assert_eq!((data.width, data.height), (32, 32));
                assert_eq!((data.x_hotspot, data.y_hotspot), (6, 10));
                assert_eq!(&data.bgra_pixels[..4], &big);
                assert_eq!(DestroyCursor(h), TRUE);
                assert!(!icons().lock().unwrap().contains_key(&h));
            }
            let h = LoadImageW(NULL, wide.as_ptr(), 2, 0, 0, 0x10 | LR_SHARED);
            assert_ne!(h, 0);
            let data = icons().lock().unwrap()[&h].clone();
            assert_eq!((data.width, data.height, data.x_hotspot, data.y_hotspot), (8, 8, 1, 2));
            assert_eq!(&data.bgra_pixels[..4], &small);
            assert_eq!(DestroyCursor(h), TRUE);
            assert!(!icons().lock().unwrap().contains_key(&h));

            let ico = static_image_file(1, &[
                (8, 8, 1, 32, build_dib_icon_32(8, 8, small)),
                (16, 16, 1, 32, build_valid_png_rgba(16, 16, [32, 55, 177, 255])),
            ]);
            std::fs::write(dir.join("mouse.ico"), ico).unwrap();
            let file = b"Q:\\file-cursor\\mouse.ico\0";
            let h = LoadImageA(NULL, file.as_ptr().cast(), 1, 16, 16, 0x10);
            assert_ne!(h, 0);
            let info = icons().lock().unwrap()[&h].clone();
            assert!(info.is_png && info.f_icon);
            assert_eq!(&info.bgra_pixels[..4], &big);
            assert_eq!(DestroyIcon(h), TRUE);
            let list = lists::ImageList_LoadImageW(NULL, wide.as_ptr(), 0, 1, u32::MAX, 2, 0x10);
            assert!(!list.is_null());
            assert_eq!(lists::ImageList_GetImageCount(list), 1);
            assert_eq!(lists::ImageList_Destroy(list), TRUE);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn file_images_reject_truncation_overflow_devices_and_bad_names() {
        let dir = std::env::temp_dir().join(format!("win32-bad-cursor-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\bad-cursor", &dir);
        let wide = crate::strings::to_wide_z(r"Q:\bad-cursor\bad.cur");
        let file = dir.join("bad.cur");
        let valid = static_image_file(2, &[(8, 8, 1, 2, build_dib_icon_32(8, 8, [4, 3, 2, 255]))]);
        unsafe {
            assert_eq!(LoadCursorFromFileW(std::ptr::null()), 0);
            assert_eq!(LoadCursorFromFileW(5 as LPCWSTR), 0);
            assert_eq!(LoadCursorFromFileA(usize::MAX as LPCSTR), 0);
            assert_eq!(LoadCursorFromFileW(wide.as_ptr()), 0);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_FILE_NOT_FOUND);
            let nul = crate::strings::to_wide_z("NUL");
            assert_eq!(LoadCursorFromFileW(nul.as_ptr()), 0);
            for len in [0, 6, 7, 21, 22, valid.len() - 1] {
                std::fs::write(&file, &valid[..len]).unwrap();
                assert_eq!(LoadCursorFromFileW(wide.as_ptr()), 0, "length {len}");
            }
            for (at, bad) in [(14, u32::MAX), (18, u32::MAX), (18, 6), (18, 0)] {
                let mut broken = valid.clone();
                broken[at..at + 4].copy_from_slice(&bad.to_le_bytes());
                std::fs::write(&file, broken).unwrap();
                assert_eq!(LoadCursorFromFileW(wide.as_ptr()), 0);
            }
            std::fs::write(&file, b"RIFF\0\0\0\0ACON").unwrap();
            assert_eq!(LoadCursorFromFileW(wide.as_ptr()), 0);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_NOT_SUPPORTED);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn build_dib_icon_32(w: u32, h: u32, bgra_fill: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        // BITMAPINFOHEADER (40 bytes): biHeight = 2 * h (XOR + AND)
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&((h * 2) as i32).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
        out.extend_from_slice(&0u32.to_le_bytes()); // biSizeImage
        out.extend_from_slice(&[0u8; 16]); // pels/clr
        for _ in 0..(w * h) {
            out.extend_from_slice(&bgra_fill);
        }
        let and_stride = ((w as usize + 31) & !31) / 8;
        out.extend(std::iter::repeat_n(0u8, and_stride * h as usize));
        out
    }

    fn build_valid_png_rgba(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        }
        fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            let crc = crc32(&out[start..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }
        // Build raw PNG scanlines (filter byte 0 + RGBA pixels per row) and deflate via system libz.
        #[link(name = "z")]
        extern "C" {
            fn compress(
                dest: *mut u8,
                dest_len: *mut libc::c_ulong,
                source: *const u8,
                source_len: libc::c_ulong,
            ) -> i32;
        }
        let mut raw = Vec::with_capacity(h as usize * (1 + w as usize * 4));
        for _ in 0..h {
            raw.push(0); // filter = None
            for _ in 0..w {
                raw.extend_from_slice(&rgba);
            }
        }
        let mut zlen: libc::c_ulong = (raw.len() + raw.len() / 100 + 64) as libc::c_ulong;
        let mut zbuf = vec![0u8; zlen as usize];
        let rc = unsafe { compress(zbuf.as_mut_ptr(), &mut zlen, raw.as_ptr(), raw.len() as libc::c_ulong) };
        assert_eq!(rc, 0, "libz compress failed");
        zbuf.truncate(zlen as usize);

        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(6); // RGBA
        ihdr.extend_from_slice(&[0, 0, 0]);

        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        push_chunk(&mut out, b"IHDR", &ihdr);
        push_chunk(&mut out, b"IDAT", &zbuf);
        push_chunk(&mut out, b"IEND", &[]);
        out
    }

    fn build_png_stub(w: u32, h: u32) -> Vec<u8> {
        build_valid_png_rgba(w, h, [0x44, 0x88, 0xCC, 0xFF])
    }

    /// Build a minimal valid PE32+ image in memory containing `.rsrc` with:
    /// - `RT_GROUP_ICON` #101 (entries: 16x16 32bpp DIB -> RT_ICON #1, 32x32 32bpp DIB -> RT_ICON #2, 256x256 PNG -> RT_ICON #3)
    /// - `RT_GROUP_ICON` "MAINICON" (entry: 16x16 32bpp DIB -> RT_ICON #1)
    pub(super) fn build_test_pe_with_icons() -> Vec<u8> {
        let mut img = vec![0u8; 0x10000];
        // DOS header
        img[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
        let pe_off = 0x80usize;
        img[0x3C..0x40].copy_from_slice(&(pe_off as u32).to_le_bytes());
        // PE signature + COFF header
        img[pe_off..pe_off + 4].copy_from_slice(&0x0000_4550u32.to_le_bytes());
        let file_hdr = pe_off + 4;
        let opt_size = 240u16;
        img[file_hdr + 16..file_hdr + 18].copy_from_slice(&opt_size.to_le_bytes());
        // Optional header (PE32+)
        let opt = file_hdr + 20;
        img[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
        let img_len = img.len() as u32;
        img[opt + 56..opt + 60].copy_from_slice(&img_len.to_le_bytes()); // SizeOfImage
        img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
        // Data Directory[2] = Resource table at RVA 0x1000, size 0xE000
        let rsrc_rva = 0x1000usize;
        let rsrc_size = 0xE000usize;
        let dd2 = opt + 112 + 2 * 8;
        img[dd2..dd2 + 4].copy_from_slice(&(rsrc_rva as u32).to_le_bytes());
        img[dd2 + 4..dd2 + 8].copy_from_slice(&(rsrc_size as u32).to_le_bytes());

        // Payloads placed at RVA 0x4000+
        let icon16 = build_dib_icon_32(16, 16, [0x11, 0x22, 0x33, 0xFF]);
        let icon32 = build_dib_icon_32(32, 32, [0xAA, 0xBB, 0xCC, 0xFF]);
        let icon256 = build_png_stub(256, 256);

        let mut grp101 = Vec::new();
        grp101.extend_from_slice(&0u16.to_le_bytes()); // idReserved
        grp101.extend_from_slice(&1u16.to_le_bytes()); // idType = icon
        grp101.extend_from_slice(&3u16.to_le_bytes()); // idCount = 3
        for (bw, bh, sz, nid) in [
            (16u8, 16u8, icon16.len() as u32, 1u16),
            (32u8, 32u8, icon32.len() as u32, 2u16),
            (0u8, 0u8, icon256.len() as u32, 3u16),
        ] {
            grp101.extend_from_slice(&[bw, bh, 0, 0]);
            grp101.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
            grp101.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
            grp101.extend_from_slice(&sz.to_le_bytes());
            grp101.extend_from_slice(&nid.to_le_bytes());
        }

        let mut grp_named = Vec::new();
        grp_named.extend_from_slice(&0u16.to_le_bytes());
        grp_named.extend_from_slice(&1u16.to_le_bytes());
        grp_named.extend_from_slice(&1u16.to_le_bytes());
        grp_named.extend_from_slice(&[16u8, 16u8, 0, 0]);
        grp_named.extend_from_slice(&1u16.to_le_bytes());
        grp_named.extend_from_slice(&32u16.to_le_bytes());
        grp_named.extend_from_slice(&(icon16.len() as u32).to_le_bytes());
        grp_named.extend_from_slice(&1u16.to_le_bytes());

        // Helper to write bytes into rsrc and return offset relative to rsrc_rva.
        let mut cursor_rva = 0x4000usize;
        let mut alloc_payload = |bytes: &[u8]| -> (u32, u32) {
            let rva = cursor_rva;
            img[rva..rva + bytes.len()].copy_from_slice(bytes);
            cursor_rva = (cursor_rva + bytes.len() + 15) & !15;
            (rva as u32, bytes.len() as u32)
        };
        let p_icon16 = alloc_payload(&icon16);
        let p_icon32 = alloc_payload(&icon32);
        let p_icon256 = alloc_payload(&icon256);
        let p_grp101 = alloc_payload(&grp101);
        let p_grp_named = alloc_payload(&grp_named);

        let write_dir = |img: &mut [u8], off: usize, named: u16, ids: u16, entries: &[(u32, u32)]| {
            let base = rsrc_rva + off;
            img[base + 12..base + 14].copy_from_slice(&named.to_le_bytes());
            img[base + 14..base + 16].copy_from_slice(&ids.to_le_bytes());
            for (i, &(k, v)) in entries.iter().enumerate() {
                let e = base + 16 + i * 8;
                img[e..e + 4].copy_from_slice(&k.to_le_bytes());
                img[e + 4..e + 8].copy_from_slice(&v.to_le_bytes());
            }
        };
        let write_data_entry = |img: &mut [u8], off: usize, (rva, sz): (u32, u32)| {
            let base = rsrc_rva + off;
            img[base..base + 4].copy_from_slice(&rva.to_le_bytes());
            img[base + 4..base + 8].copy_from_slice(&sz.to_le_bytes());
        };

        // String "MAINICON" at rsrc offset 0x400
        let str_off = 0x400usize;
        let name_u16: Vec<u16> = "MAINICON".encode_utf16().collect();
        img[rsrc_rva + str_off..rsrc_rva + str_off + 2].copy_from_slice(&(name_u16.len() as u16).to_le_bytes());
        for (i, u) in name_u16.iter().enumerate() {
            let p = rsrc_rva + str_off + 2 + i * 2;
            img[p..p + 2].copy_from_slice(&u.to_le_bytes());
        }

        // Root directory @ 0x000: RT_ICON (3) -> dir 0x040, RT_GROUP_ICON (14) -> dir 0x080
        write_dir(
            &mut img,
            0x000,
            0,
            2,
            &[(RT_ICON as u32, 0x8000_0040), (RT_GROUP_ICON as u32, 0x8000_0080)],
        );
        // RT_ICON name dir @ 0x040: #1 -> lang 0x100, #2 -> lang 0x120, #3 -> lang 0x140
        write_dir(
            &mut img,
            0x040,
            0,
            3,
            &[(1, 0x8000_0100), (2, 0x8000_0120), (3, 0x8000_0140)],
        );
        // RT_GROUP_ICON name dir @ 0x080: "MAINICON" -> lang 0x180, #101 -> lang 0x160
        write_dir(
            &mut img,
            0x080,
            1,
            1,
            &[(0x8000_0000 | str_off as u32, 0x8000_0180), (101, 0x8000_0160)],
        );

        // Language directories -> Data entries at 0x200..0x240
        write_dir(&mut img, 0x100, 0, 1, &[(0x0409, 0x200)]);
        write_dir(&mut img, 0x120, 0, 1, &[(0x0409, 0x210)]);
        write_dir(&mut img, 0x140, 0, 1, &[(0x0409, 0x220)]);
        write_dir(&mut img, 0x160, 0, 1, &[(0x0409, 0x230)]);
        write_dir(&mut img, 0x180, 0, 1, &[(0x0409, 0x240)]);

        write_data_entry(&mut img, 0x200, p_icon16);
        write_data_entry(&mut img, 0x210, p_icon32);
        write_data_entry(&mut img, 0x220, p_icon256);
        write_data_entry(&mut img, 0x230, p_grp101);
        write_data_entry(&mut img, 0x240, p_grp_named);

        img
    }

    fn icon_library_on_disk(pe32: bool) -> Vec<u8> {
        let mut image = build_test_pe_with_icons();
        image[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        let optional = 0x98;
        if pe32 {
            image[optional..optional + 2].copy_from_slice(&0x10bu16.to_le_bytes());
            image[optional + 92..optional + 96].copy_from_slice(&16u32.to_le_bytes());
            image.copy_within(optional + 128..optional + 136, optional + 112);
        }
        let section = optional + 240;
        for (field, value) in [(8, 0xe000u32), (12, 0x1000), (16, 0xe000), (20, 0x200)] {
            image[section + field..section + field + 4].copy_from_slice(&value.to_le_bytes());
        }
        image.copy_within(0x1000..0xf000, 0x200);
        image.truncate(0xe200);
        image
    }

    #[test]
    fn icon_library_uses_raw_offsets_named_resources_and_checked_leaf_bounds() {
        use crate::user32::resources::{Name, Resources};
        for pe32 in [false, true] {
            let mut bytes = icon_library_on_disk(pe32);
            let pe = Resources::from_bytes(&bytes).unwrap();
            let ty = Name::Id(RT_GROUP_ICON);
            assert_eq!(pe.count(ty), 2);
            assert_eq!(pe.index(ty, Name::Text("mainicon")), Some(0));
            assert_eq!(pe.index(ty, Name::Id(101)), Some(1));
            assert_eq!(pe.index(ty, Name::Id(102)), None);
            assert_eq!(pe.get(ty, Name::Text("mainicon")).unwrap()[4], 1);
            assert_eq!(pe.get(ty, Name::Id(101)).unwrap()[4], 3);
            bytes[0x430..0x434].copy_from_slice(&u32::MAX.to_le_bytes());
            let invalid = Resources::from_bytes(&bytes).unwrap();
            assert!(invalid.at(ty, 1).is_none());
            assert!(invalid.at(ty, 0).is_some());
            bytes[0x28e..0x290].copy_from_slice(&u16::MAX.to_le_bytes());
            assert_eq!(Resources::from_bytes(&bytes).unwrap().count(ty), 0);
            bytes.pop();
            assert!(Resources::from_bytes(&bytes).is_none());
        }
    }

    #[test]
    fn picker_skips_one_corrupt_group_and_links_read_the_pinned_file() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("win32-icon-previews-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\icon-previews", &dir);
        let name = r"Q:\icon-previews\groups.dll";
        let wide = crate::strings::to_wide_z(name);
        let entry = dir.join("groups.dll");
        let mut disk = icon_library_on_disk(false);
        // Break the data entry for the named first group, retaining #101.
        disk[0x440..0x444].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&entry, &disk).unwrap();
        let file = std::fs::File::open(&entry).unwrap();
        unsafe {
            let mut page = [usize::MAX; 3];
            icon_previews(wide.as_ptr(), 0, &mut page);
            assert_eq!((page[0], page[2]), (0, 0));
            assert_eq!(icon_only_dimensions(page[1]), Some((48, 48)));
            assert_eq!(DestroyIcon(page[1]), TRUE);
            icon_previews(wide.as_ptr(), usize::MAX, &mut page);
            assert_eq!(page, [0; 3]);
            std::fs::rename(&entry, dir.join("saved.dll")).unwrap();
            std::fs::write(&entry, b"not a library").unwrap();
            icon_previews(wide.as_ptr(), 0, &mut page);
            assert_eq!(page, [0; 3]);
            let icon = file_icon(&file, name, -101, 24, 36).unwrap();
            assert_eq!(icon_only_dimensions(icon), Some((24, 36)));
            assert_eq!(DestroyIcon(icon), TRUE);
            assert_eq!(file_icon(&file, name, 0, 16, 16), None);
            assert_eq!(file_icon(&file, name, 1, 1025, 16), None);
        }
        drop(file);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn private_extract_icons_preserves_sizes_ids_and_array_bounds() {
        use std::ptr::null_mut;
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("win32-private-icons-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\private-icons", &dir);
        let library = crate::strings::to_wide_z(r"Q:\private-icons\sample.dll");
        let mut disk = icon_library_on_disk(false);
        std::fs::write(dir.join("sample.dll"), &disk).unwrap();
        {
            let sample = std::fs::File::open(dir.join("sample.dll")).unwrap();
            let addr = disk.as_ptr() as usize;
            unsafe {
                assert!(extract::same_image(&sample, addr, disk.len()));
                assert!(!extract::same_image(&sample, addr, disk.len() - 1));
                *disk.last_mut().unwrap() ^= 1;
                assert!(!extract::same_image(&sample, addr, disk.len()));
                assert!(!extract::same_image(&sample, usize::MAX, disk.len()));
                assert!(PeImageView::from_hinstance(usize::MAX - 3).is_none());
            }
        }
        let small = [11, 39, 41, 255];
        let big = [98, 55, 37, 255];
        let ico = static_image_file(1, &[
            (16, 16, 1, 32, build_dib_icon_32(16, 16, small)),
            (32, 32, 1, 32, build_dib_icon_32(32, 32, big)),
        ]);
        std::fs::write(dir.join("test.ico"), ico).unwrap();
        let file = b"Q:\\private-icons\\test.ico\0".as_ptr().cast();
        let w = library.as_ptr();
        let size = 32 | (16 << 16);
        for (name, ptr) in [
            ("PrivateExtractIconsW", PrivateExtractIconsW as *const ()),
            ("PrivateExtractIconsA", PrivateExtractIconsA as *const ()),
            ("PrivateExtractIconExW", PrivateExtractIconExW as *const ()),
            ("PrivateExtractIconExA", PrivateExtractIconExA as *const ()),
        ] {
            assert_eq!(crate::lookup("user32.dll", name), Some(ptr));
        }
        unsafe {
            assert_eq!(PrivateExtractIconExW(w, -1, null_mut(), null_mut(), 0), 2);
            assert_eq!(icon_group_index(w, -101), Some(1));
            assert_eq!(icon_group_by_image(w, 1, 16, 16), Some(0));
            assert_eq!(icon_group_by_image(w, 2, 32, 32), Some(1));
            assert_eq!(icon_group_by_image(w, 2, 16, 16), None);
            assert_eq!(icon_group_by_image(w, 101, 32, 32), None);
            assert_eq!(icon_group_index(w, 1), Some(1));
            assert_eq!(icon_group_index(w, 2), None);
            assert_eq!(icon_group_index(w, i32::MIN), None);
            assert_eq!(PrivateExtractIconsW(w, 99, size, size, null_mut(), null_mut(), 3, 0), 2);
            assert_eq!(PrivateExtractIconsA(file, 0, 0, 0, null_mut(), null_mut(), 0, 0), 1);
            assert_eq!(PrivateExtractIconsA(c"".as_ptr().cast(), 0, 32, 32, null_mut(), null_mut(), 0, 0), u32::MAX);
            let mut hbytes = [0xadu8; 18];
            let mut ibytes = [0xadu8; 10];
            let handles = hbytes.as_mut_ptr().add(1).cast::<usize>();
            let ids = ibytes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(PrivateExtractIconsW(w, -101, size, size, handles, ids, 1, 0), 0);
            assert_eq!(PrivateExtractIconsW(w, 0, 16, 16, handles, ids, 0, 0), 0);
            assert_eq!(PrivateExtractIconsW(w, 0, 16, 16, handles, ids, 1, 1), 0);
            assert_eq!(PrivateExtractIconsW(w, 0, 16, 16, handles, handles.cast(), 1, 0), 0);
            assert_eq!(PrivateExtractIconsW(w, 0, 16, 16, usize::MAX as *mut usize, ids, 1, 0), 0);
            assert_eq!(hbytes, [0xad; 18]);
            assert_eq!(ibytes, [0xad; 10]);
            assert_eq!(PrivateExtractIconsW(w, i32::MIN, 16, 16, handles, ids, 1, 0), 0);
            assert_eq!(ids.read_unaligned(), u32::MAX);
            assert_eq!(PrivateExtractIconsW(w, -101, size, size, handles, ids, 2, 0), 2);
            assert_eq!((ids.read_unaligned(), ids.add(1).read_unaligned()), (2, 1));
            for (i, pixel) in [[0xaa, 0xbb, 0xcc, 255], [0x11, 0x22, 0x33, 255]].iter().enumerate() {
                let icon = handles.add(i).read_unaligned();
                let d = if i == 0 { 32 } else { 16 };
                assert_eq!(icon_dimensions(icon), Some((d, d)));
                assert_eq!(&icon_frame(icon).unwrap().2[..4], pixel);
                assert_eq!(DestroyIcon(icon), TRUE);
            }
            assert_eq!(PrivateExtractIconsA(file, 0, size, size, null_mut(), ids, 2, 0), 2);
            assert_eq!((ids.read_unaligned(), ids.add(1).read_unaligned()), (1, 0));
            assert_eq!(PrivateExtractIconExA(file, 0, handles, handles, 1), 0);
            assert_eq!(PrivateExtractIconExA(file, 0, handles, handles.add(1), 1), 2);
            for (i, pixel) in [big, small].iter().enumerate() {
                let icon = handles.add(i).read_unaligned();
                assert_eq!(&icon_frame(icon).unwrap().2[..4], pixel);
                assert_eq!(DestroyIcon(icon), TRUE);
            }
            assert_eq!((hbytes[0], hbytes[17], ibytes[0], ibytes[9]), (0xad, 0xad, 0xad, 0xad));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pe_rsrc_icon_loading_dimensions_pixels_and_lifecycle() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pe = build_test_pe_with_icons();
        let hinst = pe.as_ptr() as HINSTANCE;

        unsafe {
            // 1. LoadIconW by integer ID (#101) selects best 32x32 entry.
            let h32 = LoadIconW(hinst, 101 as LPCWSTR);
            assert_ne!(h32, 0);
            let mut ii = std::mem::zeroed::<ICONINFO>();
            assert_eq!(GetIconInfo(h32, &mut ii), TRUE);
            assert_eq!(ii.f_icon, TRUE);
            assert_eq!((ii.x_hotspot, ii.y_hotspot), (16, 16));
            assert_ne!(ii.hbm_color, 0);
            assert_ne!(ii.hbm_mask, 0);
            let mut bm = [0u8; 32];
            assert_eq!(crate::misc::gdi32::GetObjectW(ii.hbm_color, 32, bm.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm[4..8].try_into().unwrap()), 32);
            assert_eq!(i32::from_le_bytes(bm[8..12].try_into().unwrap()), 32);
            assert_eq!(u16::from_le_bytes(bm[18..20].try_into().unwrap()), 32);
            // Verify pixel data copied into hbmColor matches 32x32 DIB ([B=0xAA, G=0xBB, R=0xCC, A=0xFF]).
            assert_eq!(usize::from_le_bytes(bm[24..32].try_into().unwrap()), 0);
            let mut color = [0u8; 4];
            assert_eq!(crate::misc::gdi32::GetBitmapBits(ii.hbm_color, 4, color.as_mut_ptr()), 4);
            assert_eq!(color, [0xAA, 0xBB, 0xCC, 0xFF]);
            crate::misc::gdi32::DeleteObject(ii.hbm_color);
            crate::misc::gdi32::DeleteObject(ii.hbm_mask);
            assert_eq!(DestroyIcon(h32), TRUE);
            assert_eq!(GetIconInfo(h32, &mut ii), FALSE);
            assert_eq!(DestroyIcon(h32), FALSE);

            // 2. LoadImageW requesting 16x16 selects the 16x16 DIB entry (#1).
            let h16 = LoadImageW(hinst, 101 as LPCWSTR, 1, 16, 16, 0);
            assert_ne!(h16, 0);
            assert_eq!(GetIconInfo(h16, &mut ii), TRUE);
            assert_eq!(crate::misc::gdi32::GetObjectW(ii.hbm_color, 32, bm.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm[4..8].try_into().unwrap()), 16);
            assert_eq!(i32::from_le_bytes(bm[8..12].try_into().unwrap()), 16);
            assert_eq!(usize::from_le_bytes(bm[24..32].try_into().unwrap()), 0);
            assert_eq!(crate::misc::gdi32::GetBitmapBits(ii.hbm_color, 4, color.as_mut_ptr()), 4);
            assert_eq!(color, [0x11, 0x22, 0x33, 0xFF]);
            crate::misc::gdi32::DeleteObject(ii.hbm_color);
            crate::misc::gdi32::DeleteObject(ii.hbm_mask);
            assert_eq!(DestroyIcon(h16), TRUE);

            // 3. LoadImageW requesting 256x256 selects the PNG entry (#3) with 256x256 dimensions.
            let h256 = LoadImageW(hinst, 101 as LPCWSTR, 1, 256, 256, 0);
            assert_ne!(h256, 0);
            assert_eq!(GetIconInfo(h256, &mut ii), TRUE);
            assert_eq!(crate::misc::gdi32::GetObjectW(ii.hbm_color, 32, bm.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm[4..8].try_into().unwrap()), 256);
            assert_eq!(i32::from_le_bytes(bm[8..12].try_into().unwrap()), 256);
            crate::misc::gdi32::DeleteObject(ii.hbm_color);
            crate::misc::gdi32::DeleteObject(ii.hbm_mask);
            assert_eq!(DestroyIcon(h256), TRUE);

            // 4. Case-insensitive string resource name lookup via LoadIconA / LoadImageA.
            //    LoadIconA uses LR_DEFAULTSIZE (32x32), resizing the 16x16-only MAINICON to 32x32;
            //    LoadImageA with (0, 0, 0) keeps the resource's native 16x16 dimensions.
            let h_named = LoadIconA(hinst, c"mainicon".as_ptr() as LPCSTR);
            assert_ne!(h_named, 0);
            assert_eq!(GetIconInfo(h_named, &mut ii), TRUE);
            assert_eq!(crate::misc::gdi32::GetObjectW(ii.hbm_color, 32, bm.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm[4..8].try_into().unwrap()), 32);
            assert_eq!(i32::from_le_bytes(bm[8..12].try_into().unwrap()), 32);
            crate::misc::gdi32::DeleteObject(ii.hbm_color);
            crate::misc::gdi32::DeleteObject(ii.hbm_mask);
            assert_eq!(DestroyIcon(h_named), TRUE);

            let h_named_native = LoadImageA(hinst, c"mainicon".as_ptr() as LPCSTR, 1, 0, 0, 0);
            assert_ne!(h_named_native, 0);
            assert_eq!(GetIconInfo(h_named_native, &mut ii), TRUE);
            assert_eq!(crate::misc::gdi32::GetObjectW(ii.hbm_color, 32, bm.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm[4..8].try_into().unwrap()), 16);
            assert_eq!(i32::from_le_bytes(bm[8..12].try_into().unwrap()), 16);
            crate::misc::gdi32::DeleteObject(ii.hbm_color);
            crate::misc::gdi32::DeleteObject(ii.hbm_mask);
            assert_eq!(DestroyIcon(h_named_native), TRUE);

            // 5. Missing resource returns NULL; stock system IDI_APPLICATION succeeds and stays shared.
            assert_eq!(LoadIconW(hinst, 999 as LPCWSTR), 0);
            let h_stock = LoadIconW(std::ptr::null_mut(), 32512 as LPCWSTR);
            assert_ne!(h_stock, 0);
            assert_eq!(DestroyIcon(h_stock), TRUE);
            assert_eq!(GetIconInfo(h_stock, &mut ii), TRUE);
            crate::misc::gdi32::DeleteObject(ii.hbm_color);
            crate::misc::gdi32::DeleteObject(ii.hbm_mask);
        }
    }

    #[test]
    fn custom_bitmap_cursor_and_pe_cursor_resource() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. Monochrome CreateCursor: pixel (0,0) opaque black (AND=0,XOR=0),
            //    (1,0) opaque white (AND=0,XOR=1), (2,0) transparent (AND=1,XOR=0),
            //    (3,0) invert->black (AND=1,XOR=1).
            let mut and_plane = [0xFFu8; 4]; // 2x2 bytes for 4x2 (16-bit stride = 2)
            let mut xor_plane = [0x00u8; 4];
            // Row 0 MSB..: bit7=(0,0), bit6=(1,0), bit5=(2,0), bit4=(3,0)
            and_plane[0] = 0b0011_1111;
            xor_plane[0] = 0b0101_0000;
            let hc = CreateCursor(std::ptr::null_mut(), 1, 0, 4, 2, and_plane.as_ptr(), xor_plane.as_ptr());
            assert_ne!(hc, 0);
            let shape = cursors().lock().unwrap().get(&hc).unwrap().shape.clone();
            match shape {
                Shape::Custom(img) => {
                    assert_eq!((img.width, img.height, img.hotspot_x, img.hotspot_y), (4, 2, 1, 0));
                    assert_eq!(&img.rgba[0..4], &[0, 0, 0, 255]); // black
                    assert_eq!(&img.rgba[4..8], &[255, 255, 255, 255]); // white
                    assert_eq!(&img.rgba[8..12], &[0, 0, 0, 0]); // transparent
                    assert_eq!(&img.rgba[12..16], &[0, 0, 0, 255]); // invert -> black
                }
                other => panic!("expected Shape::Custom, got {other:?}"),
            }
            let mut ii = std::mem::zeroed::<ICONINFO>();
            assert_eq!(GetIconInfo(hc, &mut ii), TRUE);
            assert_eq!(ii.f_icon, FALSE);
            assert_eq!((ii.x_hotspot, ii.y_hotspot), (1, 0));
            crate::misc::gdi32::DeleteObject(ii.hbm_color);
            crate::misc::gdi32::DeleteObject(ii.hbm_mask);

            // CopyIcon / CopyImage on a CreateCursor handle must not deadlock and must copy
            // both the cursor shape and backing icon data into an independent non-shared handle.
            let hc_copy = CopyIcon(hc);
            assert_ne!(hc_copy, 0);
            assert_ne!(hc_copy, hc);
            assert!(cursors().lock().unwrap().contains_key(&hc_copy));
            assert!(icons().lock().unwrap().contains_key(&hc_copy));
            let mut ii_copy = std::mem::zeroed::<ICONINFO>();
            assert_eq!(GetIconInfo(hc_copy, &mut ii_copy), TRUE);
            assert_eq!((ii_copy.f_icon, ii_copy.x_hotspot, ii_copy.y_hotspot), (FALSE, 1, 0));
            crate::misc::gdi32::DeleteObject(ii_copy.hbm_color);
            crate::misc::gdi32::DeleteObject(ii_copy.hbm_mask);

            // DestroyCursor must release both cursors() and icons() for non-shared handles.
            assert_eq!(DestroyCursor(hc), TRUE);
            assert!(!cursors().lock().unwrap().contains_key(&hc));
            assert!(!icons().lock().unwrap().contains_key(&hc));
            assert_eq!(GetIconInfo(hc, &mut ii), FALSE);
            assert_eq!(DestroyCursor(hc), FALSE);

            // Copied cursor remains valid until destroyed, then releases both tables.
            assert!(cursors().lock().unwrap().contains_key(&hc_copy));
            assert!(icons().lock().unwrap().contains_key(&hc_copy));
            assert_eq!(DestroyCursor(hc_copy), TRUE);
            assert!(!cursors().lock().unwrap().contains_key(&hc_copy));
            assert!(!icons().lock().unwrap().contains_key(&hc_copy));

            // 2. Unknown system cursor ID returns 0 + ERROR_RESOURCE_NAME_NOT_FOUND.
            assert_eq!(LoadCursorW(std::ptr::null_mut(), 55555 as LPCWSTR), 0);
            assert_eq!(crate::teb::last_error(), e::RESOURCE_NAME_NOT_FOUND);

            // 3. Synthetic PE with RT_GROUP_CURSOR (12) + RT_CURSOR (1) containing hotspot (3,5) + 16x16 DIB.
            let mut img = vec![0u8; 0x3000];
            const RSRC_RVA: usize = 0x1000;
            img[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
            img[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            img[0x80..0x84].copy_from_slice(&0x0000_4550u32.to_le_bytes());
            img[0x84 + 16..0x84 + 18].copy_from_slice(&0xF0u16.to_le_bytes());
            let opt = 0x84 + 20;
            let img_len = img.len() as u32;
            img[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
            img[opt + 56..opt + 60].copy_from_slice(&img_len.to_le_bytes());
            img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
            img[opt + 112 + 16..opt + 112 + 20].copy_from_slice(&(RSRC_RVA as u32).to_le_bytes());
            img[opt + 112 + 20..opt + 112 + 24].copy_from_slice(&0x2000u32.to_le_bytes());

            let write_dir = |buf: &mut [u8], off: usize, entries: &[(u32, u32)]| {
                let b = RSRC_RVA + off;
                buf[b + 14..b + 16].copy_from_slice(&(entries.len() as u16).to_le_bytes());
                for (i, &(k, v)) in entries.iter().enumerate() {
                    let e = b + 16 + i * 8;
                    buf[e..e + 4].copy_from_slice(&k.to_le_bytes());
                    buf[e + 4..e + 8].copy_from_slice(&v.to_le_bytes());
                }
            };
            let mut dib = Vec::new();
            dib.extend_from_slice(&40u32.to_le_bytes());
            dib.extend_from_slice(&16i32.to_le_bytes());
            dib.extend_from_slice(&32i32.to_le_bytes()); // biHeight = 2*16
            dib.extend_from_slice(&1u16.to_le_bytes());
            dib.extend_from_slice(&32u16.to_le_bytes());
            dib.extend_from_slice(&[0u8; 24]);
            for _ in 0..(16 * 16) {
                dib.extend_from_slice(&[0x10, 0x20, 0x30, 0xFF]);
            }
            dib.extend_from_slice(&vec![0u8; 16 * 4]); // AND mask (32-bit padded rows)
            let mut cur_res = Vec::with_capacity(4 + dib.len());
            cur_res.extend_from_slice(&3u16.to_le_bytes()); // xHotSpot
            cur_res.extend_from_slice(&5u16.to_le_bytes()); // yHotSpot
            cur_res.extend_from_slice(&dib);
            let mut grp_res = Vec::new();
            grp_res.extend_from_slice(&0u16.to_le_bytes());
            grp_res.extend_from_slice(&2u16.to_le_bytes()); // RES_CURSOR
            grp_res.extend_from_slice(&1u16.to_le_bytes());
            grp_res.extend_from_slice(&16u16.to_le_bytes()); // wWidth
            grp_res.extend_from_slice(&32u16.to_le_bytes()); // wHeight (2*16)
            grp_res.extend_from_slice(&1u16.to_le_bytes());
            grp_res.extend_from_slice(&32u16.to_le_bytes());
            grp_res.extend_from_slice(&(cur_res.len() as u32).to_le_bytes());
            grp_res.extend_from_slice(&7u16.to_le_bytes()); // RT_CURSOR #7

            let cur_off = 0x300usize;
            img[RSRC_RVA + cur_off..RSRC_RVA + cur_off + cur_res.len()].copy_from_slice(&cur_res);
            let grp_off = 0xA00usize;
            img[RSRC_RVA + grp_off..RSRC_RVA + grp_off + grp_res.len()].copy_from_slice(&grp_res);

            write_dir(&mut img, 0x000, &[(RT_CURSOR as u32, 0x8000_0040), (RT_GROUP_CURSOR as u32, 0x8000_0080)]);
            write_dir(&mut img, 0x040, &[(7, 0x8000_0100)]);
            write_dir(&mut img, 0x080, &[(202, 0x8000_0120)]);
            write_dir(&mut img, 0x100, &[(0x0409, 0x200)]);
            write_dir(&mut img, 0x120, &[(0x0409, 0x210)]);
            img[RSRC_RVA + 0x200..RSRC_RVA + 0x204].copy_from_slice(&((RSRC_RVA + cur_off) as u32).to_le_bytes());
            img[RSRC_RVA + 0x204..RSRC_RVA + 0x208].copy_from_slice(&(cur_res.len() as u32).to_le_bytes());
            img[RSRC_RVA + 0x210..RSRC_RVA + 0x214].copy_from_slice(&((RSRC_RVA + grp_off) as u32).to_le_bytes());
            img[RSRC_RVA + 0x214..RSRC_RVA + 0x218].copy_from_slice(&(grp_res.len() as u32).to_le_bytes());

            let h_pe_cur = LoadCursorW(img.as_ptr() as HINSTANCE, 202 as LPCWSTR);
            assert_ne!(h_pe_cur, 0);
            let cur_count_after_first = cursors().lock().unwrap().len();
            let icon_count_after_first = icons().lock().unwrap().len();
            // Repeated shared loads (LoadCursorW / LoadCursorA / LoadImageW with LR_SHARED) must
            // return the exact same cached handle without growing the cursor/icon tables.
            assert_eq!(LoadCursorW(img.as_ptr() as HINSTANCE, 202 as LPCWSTR), h_pe_cur);
            assert_eq!(LoadCursorA(img.as_ptr() as HINSTANCE, 202 as LPCSTR), h_pe_cur);
            assert_eq!(
                LoadImageW(img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 32, 32, LR_DEFAULTSIZE | LR_SHARED),
                h_pe_cur
            );
            assert_eq!(cursors().lock().unwrap().len(), cur_count_after_first);
            assert_eq!(icons().lock().unwrap().len(), icon_count_after_first);
            // Non-shared LoadImageW allocates a distinct handle that DestroyCursor frees cleanly
            // without affecting the cached shared cursor.
            let h_nonshared_cur = LoadImageW(img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 32, 32, 0);
            assert_ne!(h_nonshared_cur, 0);
            assert_ne!(h_nonshared_cur, h_pe_cur);
            assert_eq!(DestroyCursor(h_nonshared_cur), TRUE);
            assert!(!cursors().lock().unwrap().contains_key(&h_nonshared_cur));
            assert!(!icons().lock().unwrap().contains_key(&h_nonshared_cur));

            // LoadCursorW requests LR_DEFAULTSIZE (32x32), scaling the 16x16 resource and its (3,5) hotspot to (6,10).
            match cursors().lock().unwrap().get(&h_pe_cur).unwrap().shape.clone() {
                Shape::Custom(ci) => {
                    assert_eq!((ci.width, ci.height, ci.hotspot_x, ci.hotspot_y), (32, 32, 6, 10));
                    assert_eq!(ci.rgba.len(), 32 * 32 * 4);
                    // BGRA [0x10, 0x20, 0x30, 0xFF] -> RGBA [0x30, 0x20, 0x10, 0xFF]
                    assert_eq!(&ci.rgba[0..4], &[0x30, 0x20, 0x10, 0xFF]);
                }
                other => panic!("expected Shape::Custom from RT_CURSOR, got {other:?}"),
            }
            // LoadImageW with (0, 0, 0) keeps native 16x16 dimensions and (3,5) hotspot.
            let h_native_cur = LoadImageW(img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 0, 0, 0);
            assert_ne!(h_native_cur, 0);
            match cursors().lock().unwrap().get(&h_native_cur).unwrap().shape.clone() {
                Shape::Custom(ci) => {
                    assert_eq!((ci.width, ci.height, ci.hotspot_x, ci.hotspot_y), (16, 16, 3, 5));
                    assert_eq!(ci.rgba.len(), 16 * 16 * 4);
                    assert_eq!(&ci.rgba[0..4], &[0x30, 0x20, 0x10, 0xFF]);
                }
                other => panic!("expected native 16x16 Shape::Custom, got {other:?}"),
            }
            assert_eq!(DestroyCursor(h_native_cur), TRUE);

            // LoadImageW requesting DPI-scaled 64x64 resizes pixels/mask and scales hotspot (3,5) -> (12,20).
            let h_dpi64_cur = LoadImageW(img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 64, 64, 0);
            assert_ne!(h_dpi64_cur, 0);
            match cursors().lock().unwrap().get(&h_dpi64_cur).unwrap().shape.clone() {
                Shape::Custom(ci) => {
                    assert_eq!((ci.width, ci.height, ci.hotspot_x, ci.hotspot_y), (64, 64, 12, 20));
                    assert_eq!(ci.rgba.len(), 64 * 64 * 4);
                    assert_eq!(&ci.rgba[0..4], &[0x30, 0x20, 0x10, 0xFF]);
                }
                other => panic!("expected 64x64 Shape::Custom, got {other:?}"),
            }
            let mut ii64 = std::mem::zeroed::<ICONINFO>();
            assert_eq!(GetIconInfo(h_dpi64_cur, &mut ii64), TRUE);
            assert_eq!((ii64.f_icon, ii64.x_hotspot, ii64.y_hotspot), (FALSE, 12, 20));
            let mut bm64 = [0u8; 32];
            assert_eq!(crate::misc::gdi32::GetObjectW(ii64.hbm_color, 32, bm64.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm64[4..8].try_into().unwrap()), 64);
            assert_eq!(i32::from_le_bytes(bm64[8..12].try_into().unwrap()), 64);
            assert_eq!(crate::misc::gdi32::GetObjectW(ii64.hbm_mask, 32, bm64.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm64[4..8].try_into().unwrap()), 64);
            assert_eq!(i32::from_le_bytes(bm64[8..12].try_into().unwrap()), 64);
            crate::misc::gdi32::DeleteObject(ii64.hbm_color);
            crate::misc::gdi32::DeleteObject(ii64.hbm_mask);
            assert_eq!(DestroyCursor(h_dpi64_cur), TRUE);

            // Downscaling 16x16 -> 8x8 scales hotspot (3,5) -> (2,3).
            let h_down8_cur = LoadImageW(img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 8, 8, 0);
            assert_ne!(h_down8_cur, 0);
            match cursors().lock().unwrap().get(&h_down8_cur).unwrap().shape.clone() {
                Shape::Custom(ci) => {
                    assert_eq!((ci.width, ci.height, ci.hotspot_x, ci.hotspot_y), (8, 8, 2, 3));
                    assert_eq!(ci.rgba.len(), 8 * 8 * 4);
                }
                other => panic!("expected 8x8 Shape::Custom, got {other:?}"),
            }
            assert_eq!(DestroyCursor(h_down8_cur), TRUE);

            assert_eq!(DestroyCursor(h_pe_cur), TRUE);
            // Shared cursor remains cached after DestroyCursor.
            assert_eq!(LoadCursorW(img.as_ptr() as HINSTANCE, 202 as LPCWSTR), h_pe_cur);

            // 4. Monochrome 1bpp PE RT_CURSOR: preserve visible invert (AND=1, XOR=1) pixels
            //    so invert-only cursors do not become Shape::Blank, and verify 4-state parity + resize.
            let build_mono_dib = |w: u32, h: u32, and_rows_top_down: &[u8], xor_rows_top_down: &[u8]| -> Vec<u8> {
                let mut d = Vec::new();
                d.extend_from_slice(&40u32.to_le_bytes());
                d.extend_from_slice(&(w as i32).to_le_bytes());
                d.extend_from_slice(&((h * 2) as i32).to_le_bytes()); // bottom-up XOR + AND
                d.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
                d.extend_from_slice(&1u16.to_le_bytes()); // biBitCount = 1bpp
                d.extend_from_slice(&[0u8; 24]);
                // 2-entry palette: 0=black, 1=white
                d.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
                d.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x00]);
                let dib_stride = ((w as usize + 31) & !31) / 8;
                for y in (0..h as usize).rev() {
                    let mut row = vec![0u8; dib_stride];
                    row[0] = xor_rows_top_down[y];
                    d.extend_from_slice(&row);
                }
                for y in (0..h as usize).rev() {
                    let mut row = vec![0u8; dib_stride];
                    row[0] = and_rows_top_down[y];
                    d.extend_from_slice(&row);
                }
                d
            };
            // 4a. Invert-only cursor: all pixels have AND=1, XOR=1 -> must be Shape::Custom (not Shape::Blank).
            let inv_dib = build_mono_dib(4, 2, &[0xFF, 0xFF], &[0xF0, 0xF0]);
            let mut inv_cur_res = vec![1, 0, 0, 0]; // hotspot (1, 0)
            inv_cur_res.extend_from_slice(&inv_dib);
            let mut inv_img = img.clone();
            inv_img[RSRC_RVA + cur_off..RSRC_RVA + cur_off + inv_cur_res.len()].copy_from_slice(&inv_cur_res);
            inv_img[RSRC_RVA + 0x204..RSRC_RVA + 0x208].copy_from_slice(&(inv_cur_res.len() as u32).to_le_bytes());
            let h_inv = LoadImageW(inv_img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 0, 0, 0);
            assert_ne!(h_inv, 0);
            match cursors().lock().unwrap().get(&h_inv).unwrap().shape.clone() {
                Shape::Custom(ci) => {
                    assert_eq!((ci.width, ci.height, ci.hotspot_x, ci.hotspot_y), (4, 2, 1, 0));
                    for px in ci.rgba.chunks_exact(4) {
                        assert_eq!(px, &[0, 0, 0, 255], "AND=1,XOR=1 invert pixel must be visible opaque black");
                    }
                }
                other => panic!("invert-only monochrome cursor must not become Blank, got {other:?}"),
            }
            assert_eq!(DestroyCursor(h_inv), TRUE);

            // 4b. Mixed 4-state monochrome PE cursor: (0,0)=black, (1,0)=white, (2,0)=transparent, (3,0)=invert->black.
            //     Also verify upscaling to 8x4 preserves exact 4-state pixels and resamples AND mask.
            let mix_dib = build_mono_dib(4, 2, &[0b0011_1111, 0xFF], &[0b0101_0000, 0x00]);
            let mut mix_cur_res = vec![1, 0, 0, 0]; // hotspot (1, 0)
            mix_cur_res.extend_from_slice(&mix_dib);
            let mut mix_img = img.clone();
            mix_img[RSRC_RVA + cur_off..RSRC_RVA + cur_off + mix_cur_res.len()].copy_from_slice(&mix_cur_res);
            mix_img[RSRC_RVA + 0x204..RSRC_RVA + 0x208].copy_from_slice(&(mix_cur_res.len() as u32).to_le_bytes());
            let h_mix = LoadImageW(mix_img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 8, 4, 0);
            assert_ne!(h_mix, 0);
            match cursors().lock().unwrap().get(&h_mix).unwrap().shape.clone() {
                Shape::Custom(ci) => {
                    assert_eq!((ci.width, ci.height, ci.hotspot_x, ci.hotspot_y), (8, 4, 2, 0));
                    assert_eq!(&ci.rgba[0..4], &[0, 0, 0, 255]);       // (0,0) black
                    assert_eq!(&ci.rgba[8..12], &[255, 255, 255, 255]); // (2,0) white
                    assert_eq!(&ci.rgba[16..20], &[0, 0, 0, 0]);      // (4,0) transparent
                    assert_eq!(&ci.rgba[24..28], &[0, 0, 0, 255]);    // (6,0) invert -> black
                }
                other => panic!("expected resized 8x4 monochrome Shape::Custom, got {other:?}"),
            }
            // Verify resampled AND mask on 8x4 (stride 2 bytes): row 0 bits = 0000_1111 = 0x0F.
            let mix_and = icons().lock().unwrap().get(&h_mix).unwrap().and_mask.clone();
            assert_eq!(mix_and.len(), 2 * 4);
            assert_eq!(mix_and[0], 0b0000_1111);
            assert_eq!(DestroyCursor(h_mix), TRUE);

            // 4c. All-transparent monochrome PE cursor (AND=1, XOR=0) still produces Shape::Blank.
            let blank_dib = build_mono_dib(4, 2, &[0xFF, 0xFF], &[0x00, 0x00]);
            let mut blank_cur_res = vec![0, 0, 0, 0];
            blank_cur_res.extend_from_slice(&blank_dib);
            let mut blank_img = img.clone();
            blank_img[RSRC_RVA + cur_off..RSRC_RVA + cur_off + blank_cur_res.len()].copy_from_slice(&blank_cur_res);
            blank_img[RSRC_RVA + 0x204..RSRC_RVA + 0x208].copy_from_slice(&(blank_cur_res.len() as u32).to_le_bytes());
            let h_blank = LoadImageW(blank_img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 0, 0, 0);
            assert_ne!(h_blank, 0);
            assert_eq!(cursors().lock().unwrap().get(&h_blank).unwrap().shape, Shape::Blank);
            assert_eq!(DestroyCursor(h_blank), TRUE);

            // 5. PNG-backed RT_CURSOR must decode real pixels into Shape::Custom (never Shape::Blank),
            //    and a corrupt/undecodable PNG cursor resource must fail cleanly rather than returning a blank cursor.
            let png_bytes = build_valid_png_rgba(8, 8, [0x12, 0x34, 0x56, 0xFF]);
            let mut png_cur_res = Vec::with_capacity(4 + png_bytes.len());
            png_cur_res.extend_from_slice(&2u16.to_le_bytes()); // xHotSpot
            png_cur_res.extend_from_slice(&4u16.to_le_bytes()); // yHotSpot
            png_cur_res.extend_from_slice(&png_bytes);
            let mut png_img = img.clone();
            png_img[RSRC_RVA + cur_off..RSRC_RVA + cur_off + png_cur_res.len()].copy_from_slice(&png_cur_res);
            png_img[RSRC_RVA + 0x204..RSRC_RVA + 0x208].copy_from_slice(&(png_cur_res.len() as u32).to_le_bytes());
            let h_png_cur = LoadImageW(png_img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 0, 0, 0);
            assert_ne!(h_png_cur, 0);
            match cursors().lock().unwrap().get(&h_png_cur).unwrap().shape.clone() {
                Shape::Custom(ci) => {
                    assert_eq!((ci.width, ci.height, ci.hotspot_x, ci.hotspot_y), (8, 8, 2, 4));
                    assert_eq!(&ci.rgba[0..4], &[0x12, 0x34, 0x56, 0xFF]);
                }
                other => panic!("expected Shape::Custom for PNG RT_CURSOR, got {other:?}"),
            }
            assert_eq!(DestroyCursor(h_png_cur), TRUE);
            assert!(!cursors().lock().unwrap().contains_key(&h_png_cur));
            assert!(!icons().lock().unwrap().contains_key(&h_png_cur));

            // Truncated/corrupt PNG cursor resource must fail cleanly (return 0), never Shape::Blank.
            let mut bad_png_cur = vec![2, 0, 4, 0];
            bad_png_cur.extend_from_slice(&png_bytes[..28]); // header only, no IDAT/IEND
            let mut bad_img = img.clone();
            bad_img[RSRC_RVA + cur_off..RSRC_RVA + cur_off + bad_png_cur.len()].copy_from_slice(&bad_png_cur);
            bad_img[RSRC_RVA + 0x204..RSRC_RVA + 0x208].copy_from_slice(&(bad_png_cur.len() as u32).to_le_bytes());
            assert_eq!(LoadImageW(bad_img.as_ptr() as HINSTANCE, 202 as LPCWSTR, 2, 0, 0, 0), 0);
        }
    }

    #[test]
    fn load_bitmap_w_pe_rsrc_and_oem_ids() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // Synthetic PE32+ with RT_BITMAP (2) #301 containing a 2x2 24bpp bottom-up DIB.
        let mut img = vec![0u8; 0x3000];
        const RSRC_RVA: usize = 0x1000;
        img[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
        img[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        img[0x80..0x84].copy_from_slice(&0x0000_4550u32.to_le_bytes());
        img[0x84 + 16..0x84 + 18].copy_from_slice(&0xF0u16.to_le_bytes());
        let opt = 0x84 + 20;
        let img_len = img.len() as u32;
        img[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
        img[opt + 56..opt + 60].copy_from_slice(&img_len.to_le_bytes());
        img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        img[opt + 112 + 16..opt + 112 + 20].copy_from_slice(&(RSRC_RVA as u32).to_le_bytes());
        img[opt + 112 + 20..opt + 112 + 24].copy_from_slice(&0x2000u32.to_le_bytes());

        let mut bmp = Vec::new();
        bmp.extend_from_slice(&40u32.to_le_bytes()); // biSize
        bmp.extend_from_slice(&2i32.to_le_bytes()); // biWidth
        bmp.extend_from_slice(&2i32.to_le_bytes()); // biHeight (+2 bottom-up)
        bmp.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        bmp.extend_from_slice(&24u16.to_le_bytes()); // biBitCount
        bmp.extend_from_slice(&[0u8; 24]);
        // Bottom row (y=1): BGR(0x11,0x22,0x33), BGR(0x44,0x55,0x66) + 2B pad
        bmp.extend_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0, 0]);
        // Top row (y=0): BGR(0xAA,0xBB,0xCC), BGR(0xDD,0xEE,0xFF) + 2B pad
        bmp.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0, 0]);

        let bmp_off = 0x300usize;
        img[RSRC_RVA + bmp_off..RSRC_RVA + bmp_off + bmp.len()].copy_from_slice(&bmp);

        let write_dir = |buf: &mut [u8], off: usize, entries: &[(u32, u32)]| {
            let b = RSRC_RVA + off;
            buf[b + 14..b + 16].copy_from_slice(&(entries.len() as u16).to_le_bytes());
            for (i, &(k, v)) in entries.iter().enumerate() {
                let e = b + 16 + i * 8;
                buf[e..e + 4].copy_from_slice(&k.to_le_bytes());
                buf[e + 4..e + 8].copy_from_slice(&v.to_le_bytes());
            }
        };
        write_dir(&mut img, 0x000, &[(RT_BITMAP as u32, 0x8000_0040)]);
        write_dir(&mut img, 0x040, &[(301, 0x8000_0100)]);
        write_dir(&mut img, 0x100, &[(0x0409, 0x200)]);
        img[RSRC_RVA + 0x200..RSRC_RVA + 0x204].copy_from_slice(&((RSRC_RVA + bmp_off) as u32).to_le_bytes());
        img[RSRC_RVA + 0x204..RSRC_RVA + 0x208].copy_from_slice(&(bmp.len() as u32).to_le_bytes());

        unsafe {
            let hinst = img.as_ptr() as HINSTANCE;
            let hbm = LoadBitmapW(hinst, 301 as LPCWSTR);
            assert_ne!(hbm, 0);
            let mut bm = [0u8; 32];
            assert_eq!(crate::misc::gdi32::GetObjectW(hbm, 32, bm.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(bm[4..8].try_into().unwrap()), 2);
            assert_eq!(i32::from_le_bytes(bm[8..12].try_into().unwrap()), 2);
            assert_eq!(u16::from_le_bytes(bm[18..20].try_into().unwrap()), 32);
            let bits = usize::from_le_bytes(bm[24..32].try_into().unwrap()) as *const u8;
            assert!(!bits.is_null());
            // Top-down row 0 pixel (0,0) = [0xAA, 0xBB, 0xCC, 0xFF], bottom row 1 pixel (0,1) = [0x11, 0x22, 0x33, 0xFF].
            assert_eq!(std::slice::from_raw_parts(bits, 4), &[0xAA, 0xBB, 0xCC, 0xFF]);
            assert_eq!(std::slice::from_raw_parts(bits.add(8), 4), &[0x11, 0x22, 0x33, 0xFF]);
            assert_eq!(crate::misc::gdi32::DeleteObject(hbm), TRUE);

            // Missing resource fails cleanly.
            assert_eq!(LoadBitmapW(hinst, 999 as LPCWSTR), 0);
            assert_eq!(crate::teb::last_error(), e::RESOURCE_NAME_NOT_FOUND);

            // OEM bitmaps (OBM_CLOSE = 32754, OBM_CHECK = 32760, OBM_CHECKBOXES = 32759)
            // return real rendered non-blank DIB pixels; unknown OEM IDs fail honestly.
            let hoem = LoadBitmapW(std::ptr::null_mut(), 32754 as LPCWSTR);
            assert_ne!(hoem, 0);
            let mut close_bm = [0u8; 32];
            assert_eq!(crate::misc::gdi32::GetObjectW(hoem, 32, close_bm.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(close_bm[4..8].try_into().unwrap()), 16);
            assert_eq!(i32::from_le_bytes(close_bm[8..12].try_into().unwrap()), 16);
            let close_bits = usize::from_le_bytes(close_bm[24..32].try_into().unwrap()) as *const u8;
            let close_slice = std::slice::from_raw_parts(close_bits, 16 * 16 * 4);
            let dark_pixels = close_slice.chunks_exact(4).filter(|p| p == &[0, 0, 0, 0xFF]).count();
            let face_pixels = close_slice.chunks_exact(4).filter(|p| p == &[0xD4, 0xD4, 0xD4, 0xFF]).count();
            assert!(dark_pixels > 10 && face_pixels > 50, "OBM_CLOSE must render a real visible glyph");

            let hchk = LoadBitmapW(std::ptr::null_mut(), 32760 as LPCWSTR);
            assert_ne!(hchk, 0);
            let mut chk_bm = [0u8; 32];
            assert_eq!(crate::misc::gdi32::GetObjectW(hchk, 32, chk_bm.as_mut_ptr()), 32);
            let chk_bits = usize::from_le_bytes(chk_bm[24..32].try_into().unwrap()) as *const u8;
            let chk_slice = std::slice::from_raw_parts(chk_bits, 16 * 16 * 4);
            assert_ne!(close_slice, chk_slice, "distinct OEM bitmaps must produce distinct pixels");

            let hboxes = LoadBitmapW(std::ptr::null_mut(), 32759 as LPCWSTR);
            assert_ne!(hboxes, 0);
            let mut box_bm = [0u8; 32];
            assert_eq!(crate::misc::gdi32::GetObjectW(hboxes, 32, box_bm.as_mut_ptr()), 32);
            assert_eq!(i32::from_le_bytes(box_bm[4..8].try_into().unwrap()), 52);
            assert_eq!(i32::from_le_bytes(box_bm[8..12].try_into().unwrap()), 39);

            assert_eq!(crate::misc::gdi32::DeleteObject(hoem), TRUE);
            assert_eq!(crate::misc::gdi32::DeleteObject(hchk), TRUE);
            assert_eq!(crate::misc::gdi32::DeleteObject(hboxes), TRUE);

            assert_eq!(LoadBitmapW(std::ptr::null_mut(), 1 as LPCWSTR), 0);
            assert_eq!(crate::teb::last_error(), e::RESOURCE_NAME_NOT_FOUND);

            // BI_BITFIELDS 16bpp RGB565 must decode masks accurately (pure green 0x07E0 -> [0, 255, 0, 255]).
            let mut rgb565 = Vec::new();
            rgb565.extend_from_slice(&40u32.to_le_bytes()); // biSize
            rgb565.extend_from_slice(&3i32.to_le_bytes()); // biWidth
            rgb565.extend_from_slice(&(-1i32).to_le_bytes()); // top-down biHeight
            rgb565.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
            rgb565.extend_from_slice(&16u16.to_le_bytes()); // biBitCount
            rgb565.extend_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
            rgb565.extend_from_slice(&[0u8; 20]);
            // RGB565 masks immediately follow 40-byte BITMAPINFOHEADER.
            rgb565.extend_from_slice(&0xF800u32.to_le_bytes()); // R
            rgb565.extend_from_slice(&0x07E0u32.to_le_bytes()); // G
            rgb565.extend_from_slice(&0x001Fu32.to_le_bytes()); // B
            // 3 pixels: pure red, pure green, pure blue + 2B row padding
            rgb565.extend_from_slice(&0xF800u16.to_le_bytes());
            rgb565.extend_from_slice(&0x07E0u16.to_le_bytes());
            rgb565.extend_from_slice(&0x001Fu16.to_le_bytes());
            rgb565.extend_from_slice(&[0u8; 2]);
            let (w565, h565, px565) = decode_dib_bitmap_to_bgra(&rgb565).expect("RGB565 must decode");
            assert_eq!((w565, h565), (3, 1));
            assert_eq!(&px565[0..4], &[0, 0, 255, 255]);   // pure red in BGRA
            assert_eq!(&px565[4..8], &[0, 255, 0, 255]);   // pure green in BGRA (zero red bleed!)
            assert_eq!(&px565[8..12], &[255, 0, 0, 255]);  // pure blue in BGRA

            // BI_BITFIELDS 32bpp BITMAPV4HEADER with RGBA masks (non-default channel order + alpha mask).
            let mut v4_rgba = vec![0u8; 108];
            v4_rgba[0..4].copy_from_slice(&108u32.to_le_bytes()); // BITMAPV4HEADER
            v4_rgba[4..8].copy_from_slice(&1i32.to_le_bytes());
            v4_rgba[8..12].copy_from_slice(&(-1i32).to_le_bytes());
            v4_rgba[12..14].copy_from_slice(&1u16.to_le_bytes());
            v4_rgba[14..16].copy_from_slice(&32u16.to_le_bytes());
            v4_rgba[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
            v4_rgba[40..44].copy_from_slice(&0x0000_00FFu32.to_le_bytes()); // R in low byte
            v4_rgba[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
            v4_rgba[48..52].copy_from_slice(&0x00FF_0000u32.to_le_bytes()); // B
            v4_rgba[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes()); // A
            // Pixel R=0x12, G=0x34, B=0x56, A=0x78 -> LE u32 0x78563412 -> BGRA [0x56, 0x34, 0x12, 0x78]
            v4_rgba.extend_from_slice(&0x7856_3412u32.to_le_bytes());
            let (wv4, hv4, pxv4) = decode_dib_bitmap_to_bgra(&v4_rgba).expect("32bpp V4 BI_BITFIELDS must decode");
            assert_eq!((wv4, hv4), (1, 1));
            assert_eq!(&pxv4[0..4], &[0x56, 0x34, 0x12, 0x78]);

            // Overlapping or non-contiguous BI_BITFIELDS masks must be rejected cleanly.
            let mut bad_masks = rgb565.clone();
            bad_masks[44..48].copy_from_slice(&0xF800u32.to_le_bytes()); // G overlaps R
            assert!(decode_dib_bitmap_to_bgra(&bad_masks).is_none());
            let mut non_contig = rgb565.clone();
            non_contig[40..44].copy_from_slice(&0xA000u32.to_le_bytes()); // 1010_0000_0000_0000
            assert!(decode_dib_bitmap_to_bgra(&non_contig).is_none());
        }
    }

    #[test]
    fn clip_cursor_validation_clamping_and_unaligned_io() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(ClipCursor(std::ptr::null()), TRUE);
            let vs = super::misc::virtual_screen();

            // Null GetClipCursor fails cleanly.
            assert_eq!(GetClipCursor(std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);

            // Unaligned GetClipCursor returns full virtual screen when unclipped.
            let mut raw = [0u8; std::mem::size_of::<RECT>() + 2];
            let unaligned_r = raw.as_mut_ptr().add(1) as *mut RECT;
            assert_eq!(GetClipCursor(unaligned_r), TRUE);
            assert_eq!(unaligned_r.read_unaligned(), vs);

            // Valid rect is clamped to virtual screen and written/read unaligned safely.
            let want = RECT::new(vs.left - 50, vs.top + 10, vs.left + 200, vs.top + 150);
            unaligned_r.write_unaligned(want);
            assert_eq!(ClipCursor(unaligned_r), TRUE);
            let mut got = RECT::default();
            assert_eq!(GetClipCursor(&mut got), TRUE);
            assert_eq!(got, RECT::new(vs.left, vs.top + 10, (vs.left + 200).min(vs.right), (vs.top + 150).min(vs.bottom)));

            // Inverted rect must be rejected without clobbering the active clip rect.
            let inverted = RECT::new(100, 100, 50, 200);
            assert_eq!(ClipCursor(&inverted), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            let mut still = RECT::default();
            assert_eq!(GetClipCursor(&mut still), TRUE);
            assert_eq!(still, got);

            // Degenerate zero-width rect (left == right) succeeds without panicking in clip_point.
            let thin = RECT::new(vs.left + 10, vs.top + 10, vs.left + 10, vs.top + 50);
            assert_eq!(ClipCursor(&thin), TRUE);
            let clamped_pt = bound_guest_point(POINT { x: vs.left + 99, y: vs.top + 99 });
            assert_eq!(clamped_pt, POINT { x: vs.left + 10, y: vs.top + 49 });

            assert_eq!(ClipCursor(std::ptr::null()), TRUE);
        }
    }
}
