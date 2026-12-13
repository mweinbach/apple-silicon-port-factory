//! CPU presentation for the NO3D renderer. The successful front/back
//! storage exchange matches swapchain_gdi_present in Wine 12
//! dlls/wined3d/swapchain.c (LGPL-2.1-or-later). Native windows use the
//! runtime's existing d3d12-metal presentation boundary.
use super::*;
use crate::kernel32::threads;
use crate::misc::gdi32;
use crate::user32::window;

pub unsafe extern "win64" fn wined3d_swapchain_get_front_buffer_data(
    chain: usize,
    dst: usize,
    index: u32,
) -> i32 {
    let Some(desc) = chain_desc(chain) else {
        return INVALID;
    };
    let Some((dev, window, front)) = access::<Chain, _>(chain, |c| {
        (c.device.clone(), c.window, c.buffers.front.clone())
    }) else {
        return INVALID;
    };
    let src = [0i32, 0, desc.width as i32, desc.height as i32];
    let mut dest = src;
    if desc.windowed != 0 && window != 0 {
        if window::IsWindow(window as _) == 0 {
            return INVALID;
        }
        window::MapWindowPoints(
            window as _,
            std::ptr::null_mut(),
            dest.as_mut_ptr().cast(),
            2,
        );
    }
    wined3d_device_context_blt(
        wined3d_device_get_immediate_context(dev.key()),
        dst,
        index,
        dest.as_ptr() as usize,
        front.key(),
        0,
        src.as_ptr() as usize,
        0,
        0,
        1,
    )
}

fn flip(front: usize, back: usize) -> i32 {
    if front == back {
        return INVALID;
    }
    // Only presentation ever takes two resource locks. Acquire in key order.
    access::<Resource, _>(front.min(back), |a| {
        access::<Resource, _>(front.max(back), |b| {
            if a.swapchain == 0 || a.swapchain != b.swapchain || a.desc.format != b.desc.format {
                return INVALID;
            }
            let (Some(x), Some(y)) = (a.subs.first_mut(), b.subs.first_mut()) else {
                return INVALID;
            };
            if x.busy() || y.busy() {
                return SURFACE_BUSY;
            }
            if x.dims != y.dims || x.row != y.row || x.size != y.size {
                return INVALID;
            }
            std::mem::swap(&mut x.storage, &mut y.storage);
            std::mem::swap(&mut x.offset, &mut y.offset);
            std::mem::swap(&mut x.dc, &mut y.dc);
            let area = x.full();
            a.mark(0, area);
            b.mark(0, area);
            S_OK
        })
        .unwrap_or(INVALID)
    })
    .unwrap_or(INVALID)
}

unsafe fn rgba(image: &Sub, format: u32, palette: Option<[[u8; 4]; 256]>) -> Result<Vec<u8>, i32> {
    let [w, h, _] = image.dims;
    let n = (w as usize)
        .checked_mul(h as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or(E_OUTOFMEMORY)?;
    let mut out = Vec::new();
    out.try_reserve_exact(n).map_err(|_| E_OUTOFMEMORY)?;
    // An sRGB scanout transmits the encoded bytes, without linearisation.
    let format = match format {
        121 => BGRA,
        123 => BGRX,
        59 => RGBA,
        f => f,
    };
    let codec = Codec::new(format).ok_or(NOT_AVAILABLE)?;
    let target = Codec::new(RGBA).ok_or(NOT_AVAILABLE)?;
    for y in 0..h {
        for x in 0..w {
            let raw = load_texel(texel(image, codec.size, x, y, 0), codec.size);
            let bytes = match format {
                P8 => {
                    let [r, g, b, _] = palette.as_ref().ok_or(INVALID)?[raw as u8 as usize];
                    [r, g, b, 255]
                }
                BGRA | BGRX => {
                    let [b, g, r, a] = (raw as u32).to_le_bytes();
                    [r, g, b, if format == BGRX { 255 } else { a }]
                }
                RGBA => (raw as u32).to_le_bytes(),
                _ => (target.encode(codec.decode(raw)) as u32).to_le_bytes(),
            };
            out.extend_from_slice(&bytes);
        }
    }
    Ok(out)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn main_sync(f: Box<dyn FnOnce() + Send + '_>) {
    if crate::macos::run_sync(f).is_none() {
        log::warn!("wined3d: main thread unavailable during presentation");
    }
}

unsafe fn present(
    hwnd: usize,
    client: Rect,
    dst: Rect,
    source: &Sub,
    mut pixels: Vec<u8>,
    interval: u32,
) -> i32 {
    let [w, h, _] = source.dims;
    let [x, y, r, b] = dst;
    let (Some(dw), Some(dh)) = (r.checked_sub(x), b.checked_sub(y)) else {
        return INVALID_RECT;
    };
    if dw <= 0 || dh <= 0 {
        return INVALID_RECT;
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(layer) = crate::macos::metal_layer_for_hwnd(hwnd) {
        // The native upload path presents the whole drawable.
        if dst != client || interval > 1 {
            return NOT_AVAILABLE;
        }
        return match d3d12_metal::metal::swapchain::present_rgba_to_layer(
            layer,
            w,
            h,
            &pixels,
            interval != 0,
            &main_sync,
        ) {
            Ok(()) => S_OK,
            Err(e) => {
                log::warn!("wined3d: presentation failed ({e})");
                E_FAIL
            }
        };
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = interval;
    let dc = window::GetDC(hwnd as _);
    if dc == 0 {
        return INVALID;
    }
    let ok = if dst == client {
        gdi32::blit_rgba_top_down_to_dc_bitmap(dc, w, h, &pixels)
    } else {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let bmi = [
            40u32,
            w,
            (-(h as i32)) as u32,
            1 | (32 << 16),
            0,
            pixels.len() as u32,
            0,
            0,
            0,
            0,
        ];
        gdi32::StretchDIBits(
            dc,
            x,
            y,
            dw,
            dh,
            0,
            0,
            w as i32,
            h as i32,
            pixels.as_ptr(),
            bmi.as_ptr().cast(),
            0,
            0x00cc0020,
        ) > 0
    };
    window::ReleaseDC(hwnd as _, dc);
    if ok {
        S_OK
    } else {
        E_FAIL
    }
}

pub unsafe extern "win64" fn wined3d_swapchain_present(
    chain: usize,
    src: usize,
    dst: usize,
    window_override: usize,
    interval: u32,
    flags: u32,
) -> i32 {
    let Some(_pin) = Owned::acquire::<Chain>(chain) else {
        return INVALID;
    };
    let Some(desc) = chain_desc(chain) else {
        return INVALID;
    };
    let Some((front, back, palette, window, semaphore)) = access::<Chain, _>(chain, |c| {
        Some((
            c.buffers.front.clone(),
            c.buffers.back.first()?.clone(),
            c.palette.clone(),
            c.window,
            c.semaphore,
        ))
    })
    .flatten() else {
        return INVALID;
    };
    let hwnd = if window_override == 0 {
        window
    } else {
        window_override
    };
    if hwnd == 0 || hwnd == window::DESKTOP_HWND || window::IsWindow(hwnd as _) == 0 || interval > 4
    {
        return INVALID;
    }
    // No special presentation flags are advertised by the software renderer.
    if flags != 0 {
        return NOT_AVAILABLE;
    }
    let Some(client) = client(hwnd) else {
        return INVALID;
    };
    let Some(s) = surface(back.key(), 0) else {
        return INVALID;
    };
    if s.busy || surface(front.key(), 0).is_none_or(|f| f.busy) {
        return SURFACE_BUSY;
    }
    let source = if src == 0 {
        Some(s.rect())
    } else {
        read::<Rect>(src)
    };
    let dest = if dst == 0 {
        Some(if desc.windowed != 0 { client } else { s.rect() })
    } else {
        read::<Rect>(dst)
    };
    let (Some(source), Some(dest)) = (source, dest) else {
        return INVALID;
    };
    let area = match s.area(source) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let image = match capture(back.key(), 0, area) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let colors = palette.and_then(|p| access::<Palette, _>(p.key(), |p| p.colors));
    let pixels = match rgba(&image, s.desc.format, colors) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let wait = desc.flags & WAITABLE == 0;
    if wait && threads::WaitForSingleObject(semaphore as _, 0) != 0 {
        return 0x8876021cu32 as i32;
    }
    let mut hr = present(hwnd, client, dest, &image, pixels, interval);
    if hr == S_OK {
        hr = flip(front.key(), back.key());
    }
    if (wait || hr == S_OK)
        && threads::ReleaseSemaphore(semaphore as _, 1, std::ptr::null_mut()) == 0
    {
        return E_FAIL;
    }
    hr
}
