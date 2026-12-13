//! Virtual desktop stock cursors. The drawings are local geometric shapes,
//! so copying and GDI drawing require neither a host window nor a screen
//! capture. Shared handles are stable across SetSystemCursor and
//! SPI_SETCURSORS. No cursor preference is changed outside this process.
//!
//! Reference: Microsoft Learn, SetSystemCursor and LoadImageW. The Wine
//! 12.0-rc2 USER32 SetSystemCursor entry has no replacement implementation.

use super::*;

const LR_MONOCHROME: u32 = 1;
const LR_COLOR: u32 = 2;
const DEFAULT: u32 = 32;
const MAX_CACHED_AREA: u64 = 32 * 1024 * 1024;

#[derive(Copy, Clone, Hash, PartialEq, Eq)]
struct Key {
    id: u16,
    width: u32,
    height: u32,
    mono: bool,
}

impl Key {
    fn base(id: u16) -> Self {
        Self {
            id,
            width: DEFAULT,
            height: DEFAULT,
            mono: false,
        }
    }
}

#[derive(Default)]
struct Stock {
    replacements: HashMap<u16, IconData>,
    shared: HashMap<Key, usize>,
    pixels: u64,
}

fn stock() -> &'static Mutex<Stock> {
    static SYSTEM: std::sync::OnceLock<Mutex<Stock>> = std::sync::OnceLock::new();
    SYSTEM.get_or_init(Default::default)
}

// All components use a 32x32 coordinate grid with a one-pixel outline.
// Distances and rotations here stay well within i32 for a border of 1.
fn ink(id: u16, x: i32, y: i32) -> bool {
    let (u, v) = (x - 16, y - 16);
    let (a, b) = (u.abs(), v.abs());
    let arrow = || {
        let (x, y) = (x - 3, y - 2);
        x >= 0 && (0..=23).contains(&y) && 5 * x <= 4 * y && (x + y <= 22 || y <= 16)
            || (16..=26).contains(&y) && (12..=21).contains(&(3 * x - y))
    };
    let resize = |along: i32, across: i32| {
        let (l, r) = (along.abs(), across.abs());
        l <= 13 && (r <= 1 || l >= 7 && r <= 13 - l)
    };
    match id {
        32512 => arrow(),
        32513 => (a <= 1 && b <= 12) || (b == 12 && a <= 5) || (b == 11 && a == 2),
        32514 => {
            (b == 12 && a <= 9)
                || (b < 12 && a == (b * 2 / 3 + 1))
                || (v < -3 && v >= -7 && a < b * 2 / 3)
                || (v > 7 && b < 12 && a <= b - 7)
                || (a == 0 && b <= 7)
        }
        32515 => {
            (a == 0 && (3..=13).contains(&b))
                || (b == 0 && (3..=13).contains(&a))
                || (a == 0 && b == 0)
        }
        32516 => (a <= 1 && (3..=28).contains(&y)) || (3..=12).contains(&y) && a <= y - 3,
        32642 | 32643 => {
            let v = if id == 32642 { v } else { -v };
            let (l, r) = ((u + v).abs(), (u - v).abs());
            l <= 20 && (r <= 1 || l >= 13 && r <= 20 - l)
        }
        32644 => resize(u, v),
        32645 => resize(v, u),
        32646 => resize(u, v) || resize(v, u),
        32648 => {
            let radius2 = a * a + b * b;
            (105..=156).contains(&radius2) || (radius2 < 105 && (u - v).abs() <= 2)
        }
        32649 => {
            ((10..=13).contains(&x) && (4..=21).contains(&y))
                || ((15..=17).contains(&x) && (11..=20).contains(&y))
                || ((19..=21).contains(&x) && (12..=20).contains(&y))
                || ((23..=25).contains(&x) && (14..=20).contains(&y))
                || ((18..=27).contains(&y) && x >= y - 10 && x <= 25 - (y - 18) / 4)
                || ((5..=13).contains(&x) && (10..=13).contains(&(y - x)))
        }
        32650 => {
            let d = (x - 23).pow(2) + (y - 9).pow(2);
            arrow() || (14..=32).contains(&d) && (x < 25 || y >= 9)
        }
        32651 => {
            arrow()
                || ((20..=26).contains(&x) && y == 3)
                || ((4..=7).contains(&y) && x == 27)
                || ((4..=5).contains(&y) && x == 19)
                || ((23..=26).contains(&x) && y == 8)
                || (x == 23 && matches!(y, 9 | 10 | 13))
        }
        _ => false,
    }
}

fn builtin(id: u16) -> IconData {
    let (x_hotspot, y_hotspot) = match id {
        32512 | 32650 | 32651 => (3, 2),
        32516 => (16, 3),
        32649 => (11, 4),
        _ => (16, 16),
    };
    let mut bgra_pixels = vec![0; 32 * 32 * 4];
    let mut and_mask = vec![0; 4 * 32];
    for y in 0i32..32 {
        for x in 0i32..32 {
            let i = (32 * y + x) as usize;
            let dark = ink(id, x, y);
            let outline = !dark && (-1..=1).any(|dx| (-1..=1).any(|dy| ink(id, x + dx, y + dy)));
            if dark || outline {
                let gray = if dark { 0 } else { 255 };
                bgra_pixels[4 * i..4 * i + 4].copy_from_slice(&[gray, gray, gray, 255]);
            } else {
                and_mask[i / 8] |= 0x80 >> (i % 8);
            }
        }
    }
    IconData {
        origin: Some(icon_api::Origin::stock(id)),
        alpha: true,
        mono_xor: None,
        f_icon: false,
        x_hotspot,
        y_hotspot,
        width: 32,
        height: 32,
        bpp: 32,
        is_png: false,
        raw_data: Vec::new(),
        bgra_pixels,
        and_mask,
        shared: true,
    }
}

pub(super) fn monochrome(data: &mut IconData) {
    if data.mono_xor.is_some() {
        return;
    }
    let w = data.width as usize;
    let stride = w.div_ceil(16) * 2;
    let mut xor = vec![0; stride * data.height as usize];
    // A true alpha channel supersedes the legacy AND plane. For a
    // color XOR bitmap without alpha, the mask remains independent.
    // In particular, AND=1 and bright XOR means invert, not transparent.
    if data.alpha {
        data.and_mask.fill(0);
    }
    for (i, pixel) in data.bgra_pixels.chunks_exact_mut(4).enumerate() {
        let bit = 0x80 >> ((i % w) % 8);
        let index = (i / w) * stride + (i % w) / 8;
        if data.alpha && pixel[3] < 128 {
            data.and_mask[index] |= bit;
            pixel.fill(0);
            continue;
        }
        let bright = (pixel[0] as u32 * 29 + pixel[1] as u32 * 150 + pixel[2] as u32 * 77)
            >= 128 * 256;
        if bright {
            xor[index] |= bit;
        }
        let masked = data.and_mask[index] & bit != 0;
        let gray = if bright && !masked { 255 } else { 0 };
        // NSCursor has no inversion mode. Match decode_monochrome_cursor_bgra
        // while keeping the exact XOR plane for GDI and GetIconInfo.
        let alpha = if masked && !bright { 0 } else { 255 };
        pixel.copy_from_slice(&[gray, gray, gray, alpha]);
    }
    data.alpha = false;
    data.mono_xor = Some(xor);
    data.bpp = 1;
}

fn render(stock: &Stock, key: Key, shared: bool) -> (Cursor, IconData) {
    let custom = stock.replacements.get(&key.id);
    let mut data = custom.cloned().unwrap_or_else(|| builtin(key.id));
    data.shared = shared;
    data.origin = Some(icon_api::Origin::stock(key.id));
    data.raw_data.clear();
    data.is_png = false;
    if key.mono {
        monochrome(&mut data);
    }
    // A replacement's actual dimensions and hotspot belong to the
    // ordinary system handle. Explicit alternate sizes are scaled copies.
    if key != Key::base(key.id) {
        resize_icon_data(&mut data, key.width, key.height);
    }
    let shape = if custom.is_none() && key == Key::base(key.id) {
        system_shape(key.id).unwrap()
    } else {
        shape_from_icon_data(&data)
    };
    (Cursor { shape }, data)
}

fn put(handle: usize, entry: (Cursor, IconData)) {
    // Keep this lock order consistent with SetSystemCursor. No guest
    // callback or host UI work may run under either lock.
    let mut images = icons().lock().unwrap();
    let mut shapes = cursors().lock().unwrap();
    images.insert(handle, entry.1);
    shapes.insert(handle, entry.0);
}

fn install(stock: &mut Stock, key: Key, shared: bool) -> usize {
    if shared {
        if let Some(&handle) = stock.shared.get(&key) {
            return handle;
        }
        if key != Key::base(key.id) {
            let pixels = key.width as u64 * key.height as u64;
            if stock.shared.len() >= 4096 || stock.pixels + pixels > MAX_CACHED_AREA {
                set_error(crate::types::err::ERROR_NOT_ENOUGH_MEMORY);
                return 0;
            }
            stock.pixels += pixels;
        }
    }
    let handle = if shared && key == Key::base(key.id) {
        SYSTEM_BASE + key.id as usize
    } else {
        NEXT_ICON.fetch_add(4, Ordering::Relaxed)
    };
    put(handle, render(stock, key, shared));
    if shared {
        stock.shared.insert(key, handle);
    }
    handle
}

pub(super) fn load(id: u16, cx: i32, cy: i32, flags: u32) -> usize {
    if !(0..=1024).contains(&cx) || !(0..=1024).contains(&cy) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if flags & !(LR_SHARED | LR_DEFAULTSIZE | LR_MONOCHROME | LR_COLOR) != 0 {
        log::warn!("LoadImage: unsupported stock cursor flags {flags:#x}");
        set_error(e::NOT_SUPPORTED);
        return 0;
    }
    let key = Key {
        id,
        width: if cx == 0 { DEFAULT } else { cx as u32 },
        height: if cy == 0 { DEFAULT } else { cy as u32 },
        mono: flags & LR_MONOCHROME != 0,
    };
    install(&mut stock().lock().unwrap(), key, flags & LR_SHARED != 0)
}

// GetCursor initially returns the arrow before the application calls
// LoadCursor for any resource. Synthesize the backing image on first use.
pub(super) fn ensure(handle: usize) {
    if let Some(id) = handle
        .checked_sub(SYSTEM_BASE)
        .and_then(|v| u16::try_from(v).ok())
    {
        if system_shape(id).is_some() {
            install(&mut stock().lock().unwrap(), Key::base(id), true);
        }
    }
}

fn refresh(state: &mut Stock, id: u16) -> bool {
    let mut active = false;
    let current = CURRENT.load(Ordering::Acquire);
    for (&key, &handle) in &state.shared {
        if key.id == id {
            put(handle, render(state, key, true));
            active |= handle == current;
        }
    }
    active
}

pub(super) fn replace(handle: usize, id: u32) -> BOOL {
    let Ok(id) = u16::try_from(id) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    // IDC_HELP can be loaded but is not an OCR_* replacement ID.
    if system_shape(id).is_none() || id == 32651 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut state = stock().lock().unwrap();
    let data = {
        let mut images = icons().lock().unwrap();
        let mut shapes = cursors().lock().unwrap();
        if !images.get(&handle).is_some_and(|v| !v.shared && !v.f_icon)
            || !shapes.contains_key(&handle)
        {
            set_error(e::INVALID_CURSOR_HANDLE);
            return FALSE;
        }
        shapes.remove(&handle);
        images.remove(&handle).unwrap()
    };
    state.replacements.insert(id, data);
    let target = install(&mut state, Key::base(id), true);
    let _ = CURRENT.compare_exchange(handle, target, Ordering::AcqRel, Ordering::Acquire);
    let active = refresh(&mut state, id);
    drop(state);
    if active {
        update_state();
    }
    TRUE
}

pub(super) fn reset() {
    let mut state = stock().lock().unwrap();
    let ids: Vec<u16> = state.replacements.drain().map(|(id, _)| id).collect();
    let mut active = false;
    for id in ids {
        active |= refresh(&mut state, id);
    }
    drop(state);
    if active {
        update_state();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32 as gdi;
    use std::ptr::{null, null_mut};

    #[test]
    fn stock_cursor_masks_private_ownership_and_custom_sizes() {
        let _g = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut seen = std::collections::HashSet::new();
        unsafe {
            for id in (32512..=32516).chain(32642..=32646).chain(32648..=32651) {
                let normal = LoadCursorW(null_mut(), id as LPCWSTR);
                assert_ne!(normal, 0);
                assert_eq!(LoadCursorA(null_mut(), id as LPCSTR), normal);
                let (w, h, bytes, mask, depth) = icon_frame(normal).unwrap();
                assert_eq!((w, h, depth), (32, 32, 32));
                assert!(bytes.chunks_exact(4).any(|b| b[3] != 0));
                assert!(mask.iter().any(|&b| b != 0));
                assert!(seen.insert(bytes));
                assert_eq!(DestroyCursor(normal), TRUE);
                let owned = LoadImageW(null_mut(), id as LPCWSTR, 2, 17, 12, LR_MONOCHROME);
                assert_ne!(owned, 0);
                assert_ne!(owned, normal);
                let mut info = std::mem::zeroed::<ICONINFO>();
                assert_eq!(GetIconInfo(owned, &mut info), TRUE);
                assert_eq!((info.f_icon, info.hbm_color), (FALSE, 0));
                let mut bitmap = [0u8; 32];
                assert_eq!(gdi::GetObjectW(info.hbm_mask, 32, bitmap.as_mut_ptr()), 32);
                assert_eq!(i32::from_le_bytes(bitmap[4..8].try_into().unwrap()), 17);
                assert_eq!(i32::from_le_bytes(bitmap[8..12].try_into().unwrap()), 24);
                assert_eq!(gdi::DeleteObject(info.hbm_mask), TRUE);
                assert_eq!(DestroyCursor(owned), TRUE);
                assert_eq!(DestroyCursor(owned), FALSE);
            }
            assert_eq!(
                LoadImageW(null_mut(), 32514 as LPCWSTR, 2, 32, 32, 0x4000),
                0
            );
            assert_eq!(LoadImageW(null_mut(), 32514 as LPCWSTR, 2, 1025, 5, 0), 0);
            assert_eq!(
                CreateCursor(null_mut(), 0, 0, i32::MAX, i32::MAX, null(), null()),
                0
            );
            assert_eq!(
                CreateCursor(
                    null_mut(),
                    0,
                    0,
                    32,
                    32,
                    usize::MAX as *const u8,
                    1 as *const u8
                ),
                0
            );
            assert_eq!(
                GetIconInfo(SYSTEM_BASE + 1, usize::MAX as *mut ICONINFO),
                FALSE
            );
        }
    }

    #[test]
    fn replacement_updates_every_shared_size_and_reset_keeps_handles_live() {
        let _g = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let api: unsafe extern "win64" fn(usize, u32) -> BOOL = SetSystemCursor;
        assert_eq!(
            crate::lookup("user32.dll", "SetSystemCursor"),
            Some(api as *const ())
        );
        unsafe {
            let id = 32642; // OCR_SIZENWSE
            let shared = LoadCursorW(null_mut(), id as LPCWSTR);
            let large = LoadImageW(null_mut(), id as LPCWSTR, 2, 48, 48, LR_SHARED);
            let saved = icon_frame(shared).unwrap();
            let old_large = icon_frame(large).unwrap();
            let snapshot = CopyIcon(shared);
            assert_eq!(api(shared, id), FALSE);
            assert_eq!(api(0, id), FALSE);
            let icon = LoadImageW(null_mut(), 32512 as LPCWSTR, 1, 32, 32, 0);
            assert_eq!(api(icon, id), FALSE);
            assert_eq!(DestroyIcon(icon), TRUE);
            let a = [0x80, 0, 0x40, 0];
            let x = [0x40, 0, 0x80, 0];
            let src = CreateCursor(null_mut(), 1, 0, 2, 2, a.as_ptr(), x.as_ptr());
            assert_ne!(src, 0);
            assert_eq!(api(src, u32::MAX), FALSE);
            let source = icon_frame(src).unwrap();
            assert_eq!(api(src, id), TRUE);
            assert_eq!(DestroyCursor(src), FALSE);
            assert_eq!(LoadCursorW(null_mut(), id as LPCWSTR), shared);
            assert_eq!(icon_frame(shared).unwrap(), source);
            assert_eq!(icon_frame(snapshot).unwrap(), saved);
            assert_ne!(icon_frame(large).unwrap(), old_large);
            let mut info = std::mem::zeroed::<ICONINFO>();
            assert_eq!(GetIconInfo(large, &mut info), TRUE);
            assert_eq!((info.x_hotspot, info.y_hotspot, info.hbm_color), (24, 0, 0));
            assert_eq!(gdi::DeleteObject(info.hbm_mask), TRUE);
            assert_eq!(
                crate::user32::misc::SystemParametersInfoW(0x57, 0, null_mut(), 0),
                TRUE
            );
            assert_eq!(icon_frame(shared).unwrap(), saved);
            assert_eq!(icon_frame(large).unwrap(), old_large);
            assert_eq!(DestroyCursor(snapshot), TRUE);
        }
    }

    #[test]
    fn cursor_info_checks_size_without_touching_unaligned_guards() {
        let _g = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut data = [0xabu8; 26];
            let p = data.as_mut_ptr().add(1).cast::<CURSORINFO>();
            assert_eq!(GetCursorInfo(p), FALSE);
            assert_eq!(data, [0xab; 26]);
            p.cast::<u32>().write_unaligned(24);
            assert_eq!(GetCursorInfo(p), TRUE);
            let ci = p.read_unaligned();
            assert_eq!(ci.cursor, GetCursor());
            assert_eq!((data[0], data[25]), (0xab, 0xab));
        }
    }
}
