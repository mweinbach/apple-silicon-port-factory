// SPDX-License-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/font.c, tests/core.c and
// include/d3dx9core.h, Copyright 2007-2009 Tony Wasserka. See LICENSE-LGPL-2.1.
//! ID3DXFont keeps an actual selected GDI font, exposes that same DC for
//! character queries, and rasterizes glyphs into managed A8R8G8B8 textures.

use super::checked_range;
use super::children::{create, get_device, query, Child, Object, Out, Session};
use super::image::{D3DERR_INVALIDCALL, D3DXERR_INVALIDDATA};
use super::mesh_object::Interface;
use super::surface_load::{run, Hr};
use crate::com::{com_add_ref, com_release, guid, register_vtable_once, ComObj, Guid};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::d3d9::{D3DDEVICE_CREATION_PARAMETERS, D3DDISPLAYMODE};
use crate::misc::gdi32 as gdi;
use crate::types::{E_OUTOFMEMORY, HRESULT};
use crate::user32::{POINT, RECT};
use std::ptr::{addr_of_mut, null_mut};
use std::sync::OnceLock;

mod atlas;
mod layout;
use atlas::Atlas;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Params {
    height: i32,
    width: u32,
    weight: u32,
    mips: u32,
    italic: i32,
    charset: u8,
    precision: u8,
    quality: u8,
    pitch: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Desc<T> {
    params: Params,
    face: [T; 32],
}
const _: () = assert!(std::mem::size_of::<Desc<u8>>() == 56);
const _: () = assert!(std::mem::size_of::<Desc<u16>>() == 88);

/// Accept negative counts for nul-terminated text, positive counts for
/// fixed buffers (including embedded nuls), and odd-address UTF-16.
unsafe fn units<T: Copy + Default + PartialEq>(
    ptr: *const T,
    count: i32,
    limit: usize,
) -> Hr<Vec<T>> {
    let mut result = Vec::new();
    if count >= 0 {
        let count = count as usize;
        if count > limit {
            return Err(D3DERR_INVALIDCALL);
        }
        checked_range(ptr, count, false)?;
        result.extend((0..count).map(|i| ptr.add(i).read_unaligned()));
        return Ok(result);
    }
    while result.len() < limit {
        let p = ptr.wrapping_add(result.len());
        let n = ((4096 - (p as usize & 4095)) / std::mem::size_of::<T>())
            .max(1)
            .min(limit - result.len());
        checked_range(p, n, false)?;
        for i in 0..n {
            let value = p.add(i).read_unaligned();
            if value == T::default() {
                return Ok(result);
            }
            result.push(value);
        }
    }
    Err(D3DERR_INVALIDCALL)
}

unsafe fn ansi(src: &[u8]) -> Hr<Vec<u16>> {
    if src.is_empty() {
        return Ok(Vec::new());
    }
    mb_to_wide(0, 0, src).map_err(|_| D3DERR_INVALIDCALL)
}

pub(super) unsafe fn text<const W: bool>(ptr: *const u8, count: i32) -> Hr<Vec<u16>> {
    if W {
        units(ptr.cast(), count, 1 << 20)
    } else {
        ansi(&units(ptr, count, 1 << 20)?)
    }
}

fn face<T: Copy + Default>(src: &[T]) -> [T; 32] {
    let mut face = [T::default(); 32];
    let len = src.len().min(31);
    face[..len].copy_from_slice(&src[..len]);
    face
}

struct DeviceContext {
    dc: usize,
    hfont: usize,
}
impl Drop for DeviceContext {
    fn drop(&mut self) {
        unsafe {
            if self.dc != 0 {
                gdi::DeleteDC(self.dc);
            }
            if self.hfont != 0 {
                gdi::DeleteObject(self.hfont);
            }
        }
    }
}

struct Font {
    desc: Desc<u16>,
    context: DeviceContext,
    metrics: gdi::TEXTMETRICW,
    atlas: Session<Atlas>,
    device: Interface,
}
type This = *mut ComObj<Font>;

impl Child for Font {
    const IID: Guid = guid("d79dbb70-5f21-4d36-bbc2-ff525c213cdc");
    fn device(&self) -> &Interface {
        &self.device
    }
    fn table() -> *const usize {
        static TABLE: OnceLock<[usize; 18]> = OnceLock::new();
        register_vtable_once(&TABLE, || {
            [
                query::<Self> as *const () as usize,
                com_add_ref::<Self> as *const () as usize,
                com_release::<Self> as *const () as usize,
                get_device::<Self> as *const () as usize,
                desc_a as *const () as usize,
                desc_w as *const () as usize,
                metrics_a as *const () as usize,
                metrics_w as *const () as usize,
                dc as *const () as usize,
                glyph_data as *const () as usize,
                preload_range::<true> as *const () as usize,
                preload_range::<false> as *const () as usize,
                preload_text::<false> as *const () as usize,
                preload_text::<true> as *const () as usize,
                layout::draw::<false> as *const () as usize,
                layout::draw::<true> as *const () as usize,
                lost as *const () as usize,
                reset as *const () as usize,
            ]
        })
    }
}

unsafe fn check_device(device: &Interface) -> Hr<()> {
    let mut parent = null_mut();
    device.request(6, [addr_of_mut!(parent) as u64])?;
    let parent = Interface::adopt(parent)?;
    let mut params = D3DDEVICE_CREATION_PARAMETERS {
        adapter_ordinal: 0,
        device_type: 0,
        focus_window: null_mut(),
        behavior_flags: 0,
    };
    let mut mode = D3DDISPLAYMODE::default();
    device.request(9, [addr_of_mut!(params) as u64])?;
    device.request(8, [0, addr_of_mut!(mode) as u64])?;
    parent
        .request(
            10,
            [
                params.adapter_ordinal as u64,
                params.device_type as u64,
                mode.format as u64,
                0,
                3,
                21,
            ],
        )
        .map_err(|_| D3DXERR_INVALIDDATA)
}

unsafe fn factory(device: Object, out: Out, desc: Hr<Desc<u16>>) -> HRESULT {
    create(device, out, |device| {
        let desc = desc?;
        let p = desc.params;
        if p.height.unsigned_abs() > 16384 || p.width > 16384 {
            return Err(D3DERR_INVALIDCALL);
        }
        check_device(&device)?;
        let context = DeviceContext {
            dc: gdi::CreateCompatibleDC(0),
            hfont: gdi::CreateFontW(
                p.height,
                p.width as i32,
                0,
                0,
                p.weight as i32,
                p.italic as u32,
                0,
                0,
                p.charset as usize,
                p.precision as usize,
                0,
                p.quality as usize,
                p.pitch as usize,
                desc.face.as_ptr(),
            ),
        };
        let mut metrics = gdi::TEXTMETRICW::default();
        if context.dc == 0
            || context.hfont == 0
            || gdi::SelectObject(context.dc, context.hfont) == 0
            || gdi::GetTextMetricsW(context.dc, &mut metrics) == 0
            || metrics.tmHeight <= 0
        {
            return Err(D3DXERR_INVALIDDATA);
        }
        Ok(Font {
            desc,
            context,
            metrics,
            atlas: Session::new(Atlas::default()),
            device,
        })
    })
}

pub unsafe extern "win64" fn D3DXCreateFontIndirectW(
    device: Object,
    input: *const Desc<u16>,
    out: Out,
) -> HRESULT {
    if checked_range(input, 1, false).is_err() {
        return D3DERR_INVALIDCALL;
    }
    let mut desc = input.read_unaligned();
    desc.face[31] = 0;
    factory(device, out, Ok(desc))
}
pub unsafe extern "win64" fn D3DXCreateFontIndirectA(
    device: Object,
    input: *const Desc<u8>,
    out: Out,
) -> HRESULT {
    if checked_range(input, 1, false).is_err() {
        return D3DERR_INVALIDCALL;
    }
    let desc = input.read_unaligned();
    let n = desc.face.iter().position(|&u| u == 0).unwrap_or(31);
    factory(
        device,
        out,
        ansi(&desc.face[..n]).map(|v| Desc {
            params: desc.params,
            face: face(&v),
        }),
    )
}

pub unsafe extern "win64" fn D3DXCreateFontA(
    device: Object,
    height: i32,
    width: u32,
    weight: u32,
    mips: u32,
    italic: i32,
    charset: u32,
    precision: u32,
    // Win64 gives these stack DWORDs separate eight-byte slots. Darwin
    // AAPCS64 would pack two u32 arguments into the first slot.
    quality: usize,
    pitch: usize,
    name: *const u8,
    out: Out,
) -> HRESULT {
    let params = Params {
        height,
        width,
        weight,
        mips,
        italic,
        charset: charset as u8,
        precision: precision as u8,
        quality: quality as u8,
        pitch: pitch as u8,
    };
    let face_name = if name.is_null() {
        Ok(Vec::new())
    } else {
        units(name, -1, 32).and_then(|v| ansi(&v))
    };
    factory(
        device,
        out,
        face_name.map(|v| Desc {
            params,
            face: face(&v),
        }),
    )
}

pub unsafe extern "win64" fn D3DXCreateFontW(
    device: Object,
    height: i32,
    width: u32,
    weight: u32,
    mips: u32,
    italic: i32,
    charset: u32,
    precision: u32,
    // Win64 gives these stack DWORDs separate eight-byte slots. Darwin
    // AAPCS64 would pack two u32 arguments into the first slot.
    quality: usize,
    pitch: usize,
    name: *const u16,
    out: Out,
) -> HRESULT {
    let params = Params {
        height,
        width,
        weight,
        mips,
        italic,
        charset: charset as u8,
        precision: precision as u8,
        quality: quality as u8,
        pitch: pitch as u8,
    };
    let face_name = if name.is_null() {
        Ok(Vec::new())
    } else {
        units(name, -1, 32)
    };
    factory(
        device,
        out,
        face_name.map(|v| Desc {
            params,
            face: face(&v),
        }),
    )
}

unsafe extern "win64" fn dc(this: This) -> usize {
    ComObj::inner(this).context.dc
}
unsafe extern "win64" fn metrics_a(this: This, out: *mut gdi::TEXTMETRICA) -> i32 {
    gdi::GetTextMetricsA(dc(this), out)
}
unsafe extern "win64" fn metrics_w(this: This, out: *mut gdi::TEXTMETRICW) -> i32 {
    gdi::GetTextMetricsW(dc(this), out)
}
unsafe extern "win64" fn desc_w(this: This, out: *mut Desc<u16>) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        out.write_unaligned(ComObj::inner(this).desc);
        Ok(())
    })
}
unsafe extern "win64" fn desc_a(this: This, out: *mut Desc<u8>) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let desc = ComObj::inner(this).desc;
        let n = desc.face.iter().position(|&u| u == 0).unwrap_or(31);
        let (s, _) = wide_to_mb(0, 0, &desc.face[..=n], None).map_err(|_| D3DERR_INVALIDCALL)?;
        out.write_unaligned(Desc {
            params: desc.params,
            face: face(&s),
        });
        Ok(())
    })
}

unsafe fn glyphs(font: &Font, units: &[u16]) -> Hr<Vec<u16>> {
    let mut indices = vec![0u16; units.len()];
    if !indices.is_empty()
        && gdi::GetGlyphIndicesW(
            font.context.dc,
            units.as_ptr(),
            units.len() as i32,
            indices.as_mut_ptr(),
            0,
        ) == u32::MAX
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(indices)
}

unsafe extern "win64" fn glyph_data(
    this: This,
    index: u32,
    texture: Out,
    rect: *mut RECT,
    cell: *mut POINT,
) -> HRESULT {
    run(|| {
        let validate = || -> Hr<()> {
            if !texture.is_null() {
                checked_range(texture, 1, true)?;
            }
            if !rect.is_null() {
                checked_range(rect, 1, true)?;
            }
            if !cell.is_null() {
                checked_range(cell, 1, true)?;
            }
            Ok(())
        };
        validate()?;
        let font = ComObj::inner(this);
        let index = u16::try_from(index).map_err(|_| D3DERR_INVALIDCALL)?;
        font.atlas.edit(|cache| {
            let glyph = cache.get(font, index)?;
            let retained = if !texture.is_null() {
                glyph
                    .texture
                    .map(|p| Interface::retain(p as Object))
                    .transpose()?
            } else {
                None
            };
            validate()?;
            if !texture.is_null() {
                texture.write_unaligned(retained.map(Interface::into_raw).unwrap_or(null_mut()));
            }
            if !rect.is_null() {
                rect.write_unaligned(glyph.rect);
            }
            if !cell.is_null() {
                cell.write_unaligned(glyph.cell);
            }
            Ok(())
        })
    })
}

unsafe fn preload(font: &Font, indices: &[u16]) -> Hr<()> {
    font.atlas.edit(|cache| {
        for &index in indices {
            cache.get(font, index)?;
        }
        Ok(())
    })
}
unsafe extern "win64" fn preload_range<const CHAR: bool>(
    this: This,
    first: u32,
    last: u32,
) -> HRESULT {
    run(|| {
        if first > last {
            return Ok(());
        }
        if last > u16::MAX as u32 {
            return Err(D3DERR_INVALIDCALL);
        }
        let font = ComObj::inner(this);
        let mut indices = (first as u16..=last as u16).collect::<Vec<_>>();
        if CHAR {
            indices = glyphs(font, &indices)?;
        }
        preload(font, &indices)
    })
}

unsafe extern "win64" fn preload_text<const W: bool>(
    this: This,
    ptr: *const u8,
    count: i32,
) -> HRESULT {
    run(|| {
        let font = ComObj::inner(this);
        let units = text::<W>(ptr, count)?;
        preload(font, &glyphs(font, &units)?)
    })
}

unsafe extern "win64" fn lost(this: This) -> HRESULT {
    run(|| {
        ComObj::inner(this).atlas.edit(|cache| {
            *cache = Atlas::default();
            Ok(())
        })
    })
}
unsafe extern "win64" fn reset(this: This) -> HRESULT {
    run(|| check_device(&ComObj::inner(this).device))
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct GlyphMetrics {
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub advance: [i16; 2],
}
const _: () = assert!(std::mem::size_of::<GlyphMetrics>() == 20);

pub(super) unsafe fn outline(dc: usize, code: u16, mode: u32) -> Hr<(GlyphMetrics, Vec<u8>)> {
    let mut gm = GlyphMetrics::default();
    let matrix = [65536i32, 0, 0, 65536];
    let mut extract = |size, buffer| {
        gdi::GetGlyphOutlineW(
            dc,
            code as u32,
            mode,
            addr_of_mut!(gm).cast(),
            size,
            buffer,
            matrix.as_ptr(),
        )
    };
    let size = extract(0, null_mut());
    if size == u32::MAX {
        return Err(D3DXERR_INVALIDDATA);
    }
    if size > 64 * 1024 * 1024 {
        return Err(E_OUTOFMEMORY);
    }
    let mut data = vec![0; size as usize];
    if size > 0 && extract(size, data.as_mut_ptr()) != size {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok((gm, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::S_OK;
    use std::ptr::null;
    #[test]
    fn descriptor_metrics_measurement_and_unaligned_arguments() {
        unsafe {
            let device = super::super::children::tests::device();
            let mut raw = 1usize as Object;
            assert_eq!(
                D3DXCreateFontIndirectA(device.ptr(), null(), &mut raw),
                D3DERR_INVALIDCALL
            );
            assert_eq!(raw as usize, 1);
            let desc = Desc {
                params: Params {
                    height: 24,
                    weight: 700,
                    italic: 1,
                    mips: 2,
                    ..Default::default()
                },
                face: face(b"Arial"),
            };
            let mut bytes = [0u8; 58];
            let p = bytes.as_mut_ptr().add(1).cast::<Desc<u8>>();
            p.write_unaligned(desc);
            assert_eq!(D3DXCreateFontIndirectA(device.ptr(), p, &mut raw), S_OK);
            let font = Interface::adopt(raw).unwrap();
            let this = font.ptr().cast();
            bytes.fill(0xaa);
            assert_eq!(desc_a(this, p), S_OK);
            assert_eq!(p.read_unaligned(), desc);
            assert_eq!((bytes[0], bytes[57]), (0xaa, 0xaa));
            assert_eq!(desc_w(this, null_mut()), D3DERR_INVALIDCALL);
            let mut tm = gdi::TEXTMETRICW::default();
            assert_ne!(metrics_w(this, &mut tm), 0);
            assert!(tm.tmHeight > 0);
            assert_ne!(dc(this), 0);
            assert_eq!(preload_text::<true>(this, null(), 0), S_OK);
            assert_eq!(preload_text::<false>(this, null(), -1), D3DERR_INVALIDCALL);
            assert_eq!(preload_range::<false>(this, 2, 1), S_OK);
            let mut rect = RECT {
                left: 8,
                top: 21,
                ..Default::default()
            };
            let height = layout::draw::<false>(
                this,
                null_mut(),
                c"ABC\r\nDEF".as_ptr().cast(),
                -2,
                &mut rect,
                0x400,
                0,
            );
            assert_eq!(height, tm.tmHeight * 2);
            assert_eq!(rect.bottom, 21 + height);
            assert!(rect.right > rect.left);
            let mut wide = [0u8; 9];
            let ptr = wide.as_mut_ptr().add(1).cast::<u16>();
            for (i, u) in "ABC".encode_utf16().enumerate() {
                ptr.add(i).write_unaligned(u);
            }
            assert_eq!(
                layout::draw::<true>(this, null_mut(), ptr.cast(), -1, &mut rect, 0x400, 0),
                tm.tmHeight
            );
            assert_eq!(rect.bottom, 21 + tm.tmHeight);
            assert_eq!(
                layout::draw::<true>(this, null_mut(), null(), -1, &mut rect, 0, 0),
                0
            );
        }
    }

    #[test]
    fn managed_glyph_texture_is_retained_reused_and_has_real_coverage() {
        unsafe {
            use super::super::fill::TextureLevel;
            let device = super::super::children::tests::device();
            let mut raw = null_mut();
            assert_eq!(
                D3DXCreateFontA(
                    device.ptr(),
                    24,
                    0,
                    400,
                    0,
                    0,
                    1,
                    0,
                    0,
                    0,
                    c"Arial".as_ptr().cast(),
                    &mut raw
                ),
                S_OK
            );
            let font = Interface::adopt(raw).unwrap();
            let this = font.ptr().cast();
            assert_eq!(preload_text::<false>(this, c"WW".as_ptr().cast(), -1), S_OK);
            let index = glyphs(ComObj::inner(this), &[87]).unwrap()[0] as u32;
            let mut rect = RECT::default();
            let mut tex = null_mut();
            assert_eq!(
                glyph_data(this, index, &mut tex, &mut rect, null_mut()),
                S_OK
            );
            let texture = Interface::adopt(tex).unwrap();
            assert_eq!(
                glyph_data(this, index, &mut tex, null_mut(), null_mut()),
                S_OK
            );
            let repeated = Interface::adopt(tex).unwrap();
            assert_eq!(texture.ptr(), repeated.ptr());
            assert!(rect.right - rect.left > 2 && rect.bottom - rect.top > 2);
            assert_eq!(lost(this), S_OK);
            assert_eq!(reset(this), S_OK);
            let level = TextureLevel::describe(texture.ptr(), 0).unwrap();
            level
                .map(texture.ptr(), 0, true, |p, span, _| {
                    let mut has_ink = false;
                    for y in rect.top..rect.bottom {
                        for x in rect.left..rect.right {
                            let a = p.add(y as usize * span.pitch + x as usize * 4 + 3).read();
                            if y == rect.top
                                || y == rect.bottom - 1
                                || x == rect.left
                                || x == rect.right - 1
                            {
                                assert_eq!(a, 0);
                            }
                            has_ink |= a > 0;
                        }
                    }
                    assert!(has_ink);
                    Ok(())
                })
                .unwrap();
        }
    }
}
