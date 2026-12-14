//! Style text, measurements and image-list drawing adapted from Wine
//! 12.0-rc2 dlls/uxtheme/draw.c and include/uxtheme.h, Copyright 2003
//! Kevin Koltzau and 2021 Zhiyi Zhang for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

mod effects;
use crate::misc::comctl32_v6 as images;
use crate::user32::misc::{DrawTextW, GetSysColor};

const DT_CALCRECT: u32 = 0x0400;
const DT_MODIFYSTRING: u32 = 0x10000;
const DTT_TEXTCOLOR: u32 = 0x1;
const DTT_BORDERCOLOR: u32 = 0x2;
const DTT_SHADOWCOLOR: u32 = 0x4;
const DTT_SHADOWTYPE: u32 = 0x8;
const DTT_SHADOWOFFSET: u32 = 0x10;
const DTT_BORDERSIZE: u32 = 0x20;
const DTT_FONTPROP: u32 = 0x40;
const DTT_COLORPROP: u32 = 0x80;
const DTT_STATEID: u32 = 0x100;
const DTT_CALCRECT: u32 = 0x200;
const DTT_APPLYOVERLAY: u32 = 0x400;
const DTT_GLOWSIZE: u32 = 0x800;
const DTT_CALLBACK: u32 = 0x1000;
const DTT_COMPOSITED: u32 = 0x2000;
const SUPPORTED: u32 = DTT_TEXTCOLOR
    | DTT_BORDERCOLOR
    | DTT_BORDERSIZE
    | DTT_GLOWSIZE
    | DTT_SHADOWCOLOR
    | DTT_SHADOWTYPE
    | DTT_SHADOWOFFSET
    | DTT_FONTPROP
    | DTT_COLORPROP
    | DTT_STATEID
    | DTT_CALCRECT
    | DTT_APPLYOVERLAY
    | DTT_CALLBACK
    | DTT_COMPOSITED;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TextOptions {
    size: u32,
    flags: u32,
    color: u32,
    border: u32,
    shadow: u32,
    shadow_type: i32,
    shadow_offset: [i32; 2],
    border_size: i32,
    font_prop: i32,
    color_prop: i32,
    state: i32,
    overlay: BOOL,
    glow: i32,
    callback: usize,
    param: isize,
}
const _: () = assert!(std::mem::size_of::<TextOptions>() == 72);

unsafe fn options(raw: *const u8) -> Result<TextOptions, HRESULT> {
    if raw.is_null() {
        return Ok(TextOptions::default());
    }
    let size = buffered::input(raw.cast::<u32>()).map_err(|_| E_POINTER)?;
    if size as usize != std::mem::size_of::<TextOptions>() {
        return Err(E_INVALIDARG);
    }
    let opts = buffered::input(raw.cast::<TextOptions>()).map_err(|_| E_POINTER)?;
    if opts.flags & !SUPPORTED != 0 {
        return Err(E_INVALIDARG);
    }
    if opts.flags & DTT_CALLBACK != 0
        && (opts.callback <= 0xffff
            || crate::audit_guest_callable(opts.callback, "DrawThemeTextEx").is_err())
    {
        return Err(E_INVALIDARG);
    }
    Ok(opts)
}

unsafe fn with_font(part: Part<'_>, dc: usize, id: i32, run: impl FnOnce() -> HRESULT) -> HRESULT {
    let saved = gdi::SaveDC(dc);
    if saved == 0 {
        return E_HANDLE;
    }
    let mut font = None;
    let result = if let Some(data) = part.class.font(part.id, part.state, id, dc) {
        let handle = gdi::CreateFontIndirectW(data.as_ptr());
        if handle == 0 {
            E_FAIL
        } else {
            font = Some(Object(handle));
            if gdi::SelectObject(dc, handle) == 0 {
                E_FAIL
            } else {
                run()
            }
        }
    } else {
        run()
    };
    let restored = gdi::RestoreDC(dc, saved);
    drop(font);
    if restored == FALSE {
        E_FAIL
    } else {
        result
    }
}

unsafe fn text_units(text: LPCWSTR, count: i32) -> Result<Vec<u16>, HRESULT> {
    if text.is_null() {
        return Err(E_POINTER);
    }
    if count == -1 {
        return read_units(text, crate::strings::DEFAULT_MAX_STR_LEN);
    }
    let n = usize::try_from(count).map_err(|_| E_INVALIDARG)?;
    if n > crate::strings::DEFAULT_MAX_STR_LEN {
        return Err(E_INVALIDARG);
    }
    if !guest_io_accessible(text as usize, n * 2, false) {
        return Err(E_POINTER);
    }
    let mut units = vec![0u16; n];
    let bytes = std::slice::from_raw_parts_mut(units.as_mut_ptr().cast::<u8>(), n * 2);
    crate::kernel32::memory::read_guest_io_bytes(text.cast(), bytes).map_err(|_| E_POINTER)?;
    Ok(units)
}

unsafe fn render(
    part: Part<'_>,
    dc: usize,
    text: LPCWSTR,
    count: i32,
    flags: u32,
    mut rect: RECT,
    opts: TextOptions,
    result: Option<*mut RECT>,
) -> HRESULT {
    if flags & DT_MODIFYSTRING != 0 {
        return E_INVALIDARG;
    }
    let mut units = match text_units(text, count) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    units.push(0);
    let use_opt = |flag| opts.flags & flag != 0;
    let part = Part {
        state: if use_opt(DTT_STATEID) {
            opts.state
        } else {
            part.state
        },
        ..part
    };
    let font = if use_opt(DTT_FONTPROP) {
        opts.font_prop
    } else {
        210
    };
    let color_prop = if use_opt(DTT_COLORPROP) {
        opts.color_prop
    } else {
        3803
    };
    let format = if use_opt(DTT_CALCRECT) {
        flags | DT_CALCRECT
    } else {
        flags
    };
    let measure = format & DT_CALCRECT != 0;
    if !measure && gdi::GetCurrentObject(dc, 7) == 0 {
        return E_HANDLE;
    }
    // CoreText writes antialiased coverage into the selected DIB's alpha
    // channel. The public DIBSECTION reports an unsigned height even for a
    // top-down bitmap, so inspect the actual bitmap before enabling it.
    if !measure && use_opt(DTT_COMPOSITED) && !gdi::is_top_down_dib32(gdi::GetCurrentObject(dc, 7))
    {
        return E_INVALIDARG;
    }
    let mut paint = |dc: usize, bounds: &mut RECT| -> bool {
        if use_opt(DTT_CALLBACK) {
            // DTT_CALLBACK_PROC takes writable LPWSTR and RECT arguments.
            // Pass private copies and preserve the opaque 64-bit LPARAM.
            crate::call_guest8(
                opts.callback,
                dc as u64,
                units.as_mut_ptr() as u64,
                count as u32 as u64,
                bounds as *mut RECT as u64,
                format as u64,
                opts.param as u64,
                0,
                0,
            ) as i32
                != 0
        } else {
            DrawTextW(dc, units.as_ptr(), count, bounds, format) != 0
        }
    };
    with_font(part, dc, font, || {
        let color = if use_opt(DTT_TEXTCOLOR) {
            opts.color
        } else {
            part.class
                .property(part.id, part.state, color_prop, Kind::Color)
                .and_then(Property::color)
                .unwrap_or_else(|| gdi::GetTextColor(dc))
        };
        if gdi::SetBkMode(dc, 1) == 0 {
            return E_FAIL;
        }
        if !measure {
            let effects = effects::Effects {
                border: if use_opt(DTT_BORDERSIZE) {
                    opts.border_size
                } else {
                    part.number(2414).unwrap_or(0)
                },
                border_color: if use_opt(DTT_BORDERCOLOR) {
                    opts.border
                } else {
                    part.number(3817).map_or(color, |c| c as u32)
                },
                glow: if use_opt(DTT_GLOWSIZE) {
                    opts.glow
                } else if part.number(2217) == Some(FALSE) {
                    0
                } else {
                    part.number(2425).unwrap_or(0)
                },
                glow_color: part
                    .number(3816)
                    .map_or_else(|| gdi::GetBkColor(dc), |c| c as u32),
                shadow: if use_opt(DTT_SHADOWTYPE) {
                    opts.shadow_type
                } else {
                    part.number(4010).unwrap_or(0)
                },
                shadow_color: if use_opt(DTT_SHADOWCOLOR) {
                    opts.shadow
                } else {
                    part.number(3818).unwrap_or(0) as u32
                },
                offset: if use_opt(DTT_SHADOWOFFSET) {
                    opts.shadow_offset
                } else {
                    part.class
                        .property(part.id, part.state, 3402, Kind::Position)
                        .and_then(Property::coordinates)
                        .unwrap_or_default()
                },
            };
            if let Err(hr) = effects.paint(dc, rect, &mut paint) {
                return hr;
            }
        }
        let overlay = if use_opt(DTT_APPLYOVERLAY) {
            opts.overlay != FALSE
        } else {
            part.number(2216) != Some(FALSE)
        };
        if measure || overlay {
            gdi::SetTextColor(dc, color);
            if !paint(dc, &mut rect) {
                return E_FAIL;
            }
        }
        if let (true, Some(out)) = (measure, result) {
            return output(out, Ok(rect));
        }
        S_OK
    })
}

pub unsafe extern "win64" fn DrawThemeText(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    text: LPCWSTR,
    count: i32,
    flags: u32,
    flags2: u32,
    rect: *const RECT,
) -> HRESULT {
    if let Some(hr) = crate::misc::uxtheme::retail::draw_text(theme, dc, id, state, text, count, flags, flags2, rect) {
        return hr;
    }
    let Ok(c) = class(theme) else { return E_HANDLE };
    let Ok(rect) = buffered::input(rect) else {
        return E_POINTER;
    };
    let mut opts = TextOptions::default();
    if flags2 & 1 != 0 {
        opts.flags = DTT_TEXTCOLOR;
        opts.color = GetSysColor(17); // COLOR_GRAYTEXT
    }
    render(
        Part {
            class: &c,
            id,
            state,
        },
        dc,
        text,
        count,
        flags,
        rect,
        opts,
        None,
    )
}

pub unsafe extern "win64" fn DrawThemeTextEx(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    text: LPCWSTR,
    count: i32,
    flags: u32,
    rect: *mut RECT,
    raw_options: *const u8,
) -> HRESULT {
    if let Some(hr) = crate::misc::uxtheme::retail::draw_text_ex(theme, dc, id, state, text, count, flags, rect, raw_options) {
        return hr;
    }
    let Ok(c) = class(theme) else { return E_HANDLE };
    let Ok(bounds) = buffered::input(rect) else {
        return E_POINTER;
    };
    let opts = match options(raw_options) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    render(
        Part {
            class: &c,
            id,
            state,
        },
        dc,
        text,
        count,
        flags,
        bounds,
        opts,
        Some(rect),
    )
}

pub unsafe extern "win64" fn GetThemeTextExtent(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    text: LPCWSTR,
    count: i32,
    flags: u32,
    rect: *const RECT,
    extent: *mut RECT,
) -> HRESULT {
    let Ok(c) = class(theme) else { return E_HANDLE };
    if extent.is_null() {
        return E_POINTER;
    }
    let bounds = if rect.is_null() {
        RECT::new(0, 0, 0xffff, 0xffff)
    } else if let Ok(r) = buffered::input(rect) {
        r
    } else {
        return E_POINTER;
    };
    render(
        Part {
            class: &c,
            id,
            state,
        },
        dc,
        text,
        count,
        flags | DT_CALCRECT,
        bounds,
        TextOptions::default(),
        Some(extent),
    )
}

pub unsafe extern "win64" fn GetThemeTextMetrics(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    metrics: *mut gdi::TEXTMETRICW,
) -> HRESULT {
    let Ok(c) = class(theme) else { return E_HANDLE };
    if metrics.is_null() {
        return E_POINTER;
    }
    with_font(
        Part {
            class: &c,
            id,
            state,
        },
        dc,
        210,
        || {
            let mut local = gdi::TEXTMETRICW::default();
            if gdi::GetTextMetricsW(dc, &mut local) == FALSE {
                return E_FAIL;
            }
            // TEXTMETRICW has three trailing padding bytes. Do not expose them
            // through the guest staging helper.
            const N: usize = std::mem::offset_of!(gdi::TEXTMETRICW, tmCharSet) + 1;
            let mut bytes = [0u8; std::mem::size_of::<gdi::TEXTMETRICW>()];
            std::ptr::copy_nonoverlapping(std::ptr::addr_of!(local).cast(), bytes.as_mut_ptr(), N);
            output(metrics.cast(), Ok(bytes))
        },
    )
}

pub unsafe extern "win64" fn DrawThemeIcon(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    list: HANDLE,
    index: i32,
) -> HRESULT {
    let Ok(c) = class(theme) else { return E_HANDLE };
    let Ok(rect) = buffered::input(rect) else {
        return E_POINTER;
    };
    let Ok([cx, cy]) = rect_size(rect) else {
        return E_INVALIDARG;
    };
    if list.is_null() || index < 0 {
        return E_INVALIDARG;
    }
    if gdi::GetCurrentObject(dc, 7) == 0 {
        return E_HANDLE;
    }
    let part = Part {
        class: &c,
        id,
        state,
    };
    let (f_state, frame) = match part.value(4009, 0) {
        Ok(0) => (0, 0),
        Ok(3) => (4, part.number(2413).unwrap_or(0) as u32),
        Ok(4) => (8, part.number(2402).unwrap_or(128) as u32),
        Ok(effect) => {
            // Microsoft IMAGELISTSTATEFLAGS marks ILS_GLOW and ILS_SHADOW
            // unsupported. Do not silently draw an unmodified icon.
            log::warn!("uxtheme!DrawThemeIcon unsupported image-list effect {effect}");
            return E_NOTIMPL;
        }
        Err(hr) => return hr,
    };
    let mut params = images::ImageListDrawParams {
        cb_size: std::mem::size_of::<images::ImageListDrawParams>() as u32,
        himl: list,
        i: index,
        hdc_dst: dc,
        x: rect.left,
        y: rect.top,
        cx,
        cy,
        x_bitmap: 0,
        y_bitmap: 0,
        rgb_bk: u32::MAX,
        rgb_fg: u32::MAX,
        f_style: 1,
        dw_rop: 0x00cc_0020,
        f_state,
        frame,
        cr_effect: 0,
    };
    if images::ImageList_DrawIndirect(&mut params) == FALSE {
        E_FAIL
    } else {
        S_OK
    }
}
