//! D3DX10 font creation and ID3DX10Font. Descriptor handling follows Wine
//! 12 dlls/d3dx10_43/font.c (Tony Wasserka, 2008, LGPL-2.1-or-later).
//! The glyph atlas and DrawText paths reuse the runtime's GDI rasterizer,
//! D3D10 texture methods and D3DX10 sprite renderer.

use super::{
    sprite,
    texture::{overlap, writable},
};
use crate::com::{
    com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, ComPtr, Guid,
};
use crate::kernel32::string::{MultiByteToWideChar, WideCharToMultiByte};
use crate::misc::d3d10core::{
    D3D10_BLEND_DESC, D3D10_BOX, D3D10_SUBRESOURCE_DATA, D3D10_TEXTURE2D_DESC, D3D10_VIEWPORT,
    DXGI_SAMPLE_DESC,
};
use crate::misc::d3dx9_43::{checked_method, checked_range, math::D3DXMATRIX};
use crate::misc::gdi32 as gdi;
use crate::types::{BOOL, E_FAIL, E_OUTOFMEMORY, FALSE, HRESULT, LPCSTR, LPCWSTR, S_OK, TRUE};
use crate::user32::{misc::DrawTextW, POINT, RECT};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

type Object = *mut c_void;
type This = *mut ComObj<Font>;
type Result<T> = std::result::Result<T, HRESULT>;
const INVALID: HRESULT = 0x8876086cu32 as HRESULT;
const IID: Guid = guid("d79dbb70-5f21-4d36-bbc2-ff525c213cdc");
const MAX_TEXT: usize = 1 << 20;
const MAX_MEMORY: usize = 64 << 20;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Options {
    height: i32,
    width: u32,
    weight: u32,
    mip_levels: u32,
    italic: BOOL,
    charset: u8,
    precision: u8,
    quality: u8,
    pitch_family: u8,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Desc<T> {
    options: Options,
    face: [T; 32],
}
const _: () = assert!(size_of::<Desc<u8>>() == 56 && size_of::<Desc<u16>>() == 88);

struct Font {
    device: ComPtr,
    desc: Desc<u16>,
    dc: usize,
    handle: usize,
    old: usize,
    cache: Mutex<Cache>,
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            if self.old != 0 {
                gdi::SelectObject(self.dc, self.old);
            }
            gdi::DeleteDC(self.dc);
            gdi::DeleteObject(self.handle);
        }
    }
}

unsafe fn read<T: Copy + Default + PartialEq>(
    text: *const T,
    count: i32,
    limit: usize,
) -> Result<Vec<T>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if text.is_null() {
        return Err(INVALID);
    }
    let len = if count < 0 {
        let mut n = 0;
        while n < limit {
            let start = text.wrapping_add(n);
            let step = ((4096 - (start as usize & 4095)) / size_of::<T>())
                .max(1)
                .min(limit - n);
            checked_range(start, step, false)?;
            for i in 0..step {
                if start.add(i).read_unaligned() == T::default() {
                    return read(text, (n + i) as i32, limit);
                }
            }
            n += step;
        }
        return Err(INVALID);
    } else {
        count as usize
    };
    if len > limit {
        return Err(E_OUTOFMEMORY);
    }
    checked_range(text, len, false)?;
    Ok((0..len).map(|i| text.add(i).read_unaligned()).collect())
}

unsafe fn wide(bytes: &[u8]) -> Result<Vec<u16>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut value = vec![0; bytes.len()];
    let n = MultiByteToWideChar(
        0,
        0,
        bytes.as_ptr(),
        bytes.len() as i32,
        value.as_mut_ptr(),
        value.len() as i32,
    );
    if n <= 0 {
        return Err(INVALID);
    }
    value.truncate(n as usize);
    Ok(value)
}

unsafe fn convert(desc: Desc<u8>) -> Result<Desc<u16>> {
    let mut result = Desc::<u16> {
        options: desc.options,
        ..Default::default()
    };
    let len = desc.face.iter().position(|&c| c == 0).unwrap_or(31);
    let name = wide(&desc.face[..len])?;
    result.face[..name.len()].copy_from_slice(&name);
    Ok(result)
}

unsafe fn create(device: Object, mut desc: Desc<u16>, out: *mut Object) -> HRESULT {
    if !writable(out) || checked_method(device, 1).is_err() || checked_method(device, 2).is_err() {
        return INVALID;
    }
    let opt = desc.options;
    if opt.height.unsigned_abs() > 32767 || opt.width > 32767 {
        return INVALID;
    }
    desc.face[31] = 0;
    out.write_unaligned(null_mut());
    let dc = gdi::CreateCompatibleDC(0);
    if dc == 0 {
        return E_FAIL;
    }
    let handle = gdi::CreateFontW(
        opt.height,
        opt.width as i32,
        0,
        0,
        opt.weight as i32,
        opt.italic as u32,
        0,
        0,
        opt.charset as usize,
        opt.precision as usize,
        0,
        opt.quality as usize,
        opt.pitch_family as usize,
        desc.face.as_ptr(),
    );
    let old = if handle != 0 {
        gdi::SelectObject(dc, handle)
    } else {
        0
    };
    if old == 0 {
        gdi::DeleteDC(dc);
        if handle != 0 {
            gdi::DeleteObject(handle);
        }
        return E_FAIL;
    }
    let font = Font {
        device: ComPtr::retain(device).unwrap(),
        desc,
        dc,
        handle,
        old,
        cache: Mutex::default(),
    };
    if !writable(out) {
        return INVALID;
    }
    out.write_unaligned(ComObj::new(table(), font).cast());
    S_OK
}

pub unsafe extern "win64" fn D3DX10CreateFontIndirectA(
    device: Object,
    desc: *const Desc<u8>,
    out: *mut Object,
) -> HRESULT {
    if checked_range(desc, 1, false).is_err() {
        return INVALID;
    }
    match convert(desc.read_unaligned()) {
        Ok(desc) => create(device, desc, out),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn D3DX10CreateFontIndirectW(
    device: Object,
    desc: *const Desc<u16>,
    out: *mut Object,
) -> HRESULT {
    if checked_range(desc, 1, false).is_err() {
        return INVALID;
    }
    create(device, desc.read_unaligned(), out)
}

unsafe fn direct<T: Copy + Default + PartialEq>(
    options: Options,
    face: *const T,
) -> Result<Desc<T>> {
    let mut desc = Desc {
        options,
        ..Default::default()
    };
    if !face.is_null() {
        let name = read(face, -1, 32768)?;
        let count = name.len().min(31);
        desc.face[..count].copy_from_slice(&name[..count]);
    }
    Ok(desc)
}

pub unsafe extern "win64" fn D3DX10CreateFontA(
    device: Object,
    height: i32,
    width: u32,
    weight: u32,
    mip_levels: u32,
    italic: BOOL,
    charset: u32,
    precision: u32,
    // Win64 stack parameters 9 and 10 occupy separate eight-byte slots.
    // Darwin's C ABI would pack adjacent u32 arguments into one slot.
    quality: usize,
    pitch_family: usize,
    face: LPCSTR,
    out: *mut Object,
) -> HRESULT {
    let options = Options {
        height,
        width,
        weight,
        mip_levels,
        italic,
        charset: charset as u8,
        precision: precision as u8,
        quality: quality as u8,
        pitch_family: pitch_family as u8,
    };
    match direct(options, face).and_then(|desc| convert(desc)) {
        Ok(desc) => create(device, desc, out),
        Err(hr) => hr,
    }
}
pub unsafe extern "win64" fn D3DX10CreateFontW(
    device: Object,
    height: i32,
    width: u32,
    weight: u32,
    mip_levels: u32,
    italic: BOOL,
    charset: u32,
    precision: u32,
    // Win64 stack parameters 9 and 10 occupy separate eight-byte slots.
    // Darwin's C ABI would pack adjacent u32 arguments into one slot.
    quality: usize,
    pitch_family: usize,
    face: LPCWSTR,
    out: *mut Object,
) -> HRESULT {
    let options = Options {
        height,
        width,
        weight,
        mip_levels,
        italic,
        charset: charset as u8,
        precision: precision as u8,
        quality: quality as u8,
        pitch_family: pitch_family as u8,
    };
    match direct(options, face) {
        Ok(desc) => create(device, desc, out),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn query(this: This, id: *const Guid, out: *mut Object) -> HRESULT {
    if !writable(out) || checked_range(id, 1, false).is_err() {
        return INVALID;
    }
    qi_helper(this, id, out, &[IID])
}
unsafe extern "win64" fn get_device(this: This, out: *mut Object) -> HRESULT {
    if !writable(out) {
        return INVALID;
    }
    let device = ComObj::inner(this).device.clone();
    if !writable(out) {
        return INVALID;
    }
    out.write_unaligned(device.into_raw());
    S_OK
}

unsafe extern "win64" fn get_desc_a(this: This, out: *mut Desc<u8>) -> HRESULT {
    if !writable(out) {
        return INVALID;
    }
    let desc = ComObj::inner(this).desc;
    let mut result = Desc {
        options: desc.options,
        ..Default::default()
    };
    let mut len = desc.face.iter().position(|&u| u == 0).unwrap_or(31);
    while len > 0 {
        if WideCharToMultiByte(
            0,
            0,
            desc.face.as_ptr(),
            len as i32,
            result.face.as_mut_ptr(),
            31,
            null(),
            null_mut(),
        ) > 0
        {
            break;
        }
        len -= 1;
    }
    out.write_unaligned(result);
    S_OK
}
unsafe extern "win64" fn get_desc_w(this: This, out: *mut Desc<u16>) -> HRESULT {
    if !writable(out) {
        return INVALID;
    }
    out.write_unaligned(ComObj::inner(this).desc);
    S_OK
}
unsafe extern "win64" fn metrics_a(this: This, out: *mut gdi::TEXTMETRICA) -> BOOL {
    gdi::GetTextMetricsA(ComObj::inner(this).dc, out)
}
unsafe extern "win64" fn metrics_w(this: This, out: *mut gdi::TEXTMETRICW) -> BOOL {
    gdi::GetTextMetricsW(ComObj::inner(this).dc, out)
}
unsafe extern "win64" fn get_dc(this: This) -> usize {
    ComObj::inner(this).dc
}

fn table() -> *const usize {
    static TABLE: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Font> as *const () as usize,
            com_release::<Font> as *const () as usize,
            get_device as *const () as usize,
            get_desc_a as *const () as usize,
            get_desc_w as *const () as usize,
            metrics_a as *const () as usize,
            metrics_w as *const () as usize,
            get_dc as *const () as usize,
            get_glyph as *const () as usize,
            preload_characters as *const () as usize,
            preload_glyphs as *const () as usize,
            preload_text_a as *const () as usize,
            preload_text_w as *const () as usize,
            draw_a as *const () as usize,
            draw_w as *const () as usize,
        ]
    })
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct GlyphMetrics {
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    cell_x: i16,
    cell_y: i16,
}

#[derive(Default)]
struct Cache {
    glyphs: HashMap<u16, Arc<Glyph>>,
    // Open atlas page per cell size. Completed pages remain referenced
    // by their glyphs, so their shader-resource views stay valid.
    pages: HashMap<u32, (Arc<Page>, u32)>,
    bytes: usize,
}
struct Glyph {
    page: Option<Arc<Page>>,
    origin: POINT,
    bounds: RECT,
    alpha: Vec<u8>,
    uploaded: OnceLock<()>,
}
struct Page {
    side: u32,
    cell: u32,
    levels: u32,
    resources: OnceLock<Image>,
}
struct Image {
    view: ComPtr,
    texture: ComPtr,
}

impl Cache {
    fn cell(
        &mut self,
        height: u32,
        requested_levels: u32,
        width: u32,
        rows: u32,
    ) -> Result<(Arc<Page>, u32, u32)> {
        let extent = height.max(width).max(rows).max(1);
        if extent > 2048 {
            return Err(E_OUTOFMEMORY);
        }
        let cell = extent.next_power_of_two();
        let side = (cell * 16).min(256).max(cell);
        let per_row = side / cell;
        if self
            .pages
            .get(&cell)
            .is_none_or(|(_, n)| *n >= per_row * per_row)
        {
            let max_levels = cell.ilog2() + 1;
            let levels = if requested_levels == 0 {
                max_levels
            } else {
                requested_levels.min(max_levels)
            };
            let bytes = (0..levels)
                .map(|l| ((side >> l) as usize).pow(2) * 4)
                .sum::<usize>();
            if bytes > MAX_MEMORY - self.bytes {
                return Err(E_OUTOFMEMORY);
            }
            self.bytes += bytes;
            let page = Page {
                side,
                cell,
                levels,
                resources: OnceLock::new(),
            };
            self.pages.insert(cell, (Arc::new(page), 0));
        }
        let (page, n) = self.pages.get_mut(&cell).unwrap();
        let x = (*n % per_row) * cell;
        let y = (*n / per_row) * cell;
        *n += 1;
        Ok((Arc::clone(page), x, y))
    }
}

impl Font {
    unsafe fn glyph(&self, id: u16) -> Result<Arc<Glyph>> {
        if let Some(v) = self.cache.lock().unwrap().glyphs.get(&id).cloned() {
            return Ok(v);
        }
        let mut tm = gdi::TEXTMETRICW::default();
        if gdi::GetTextMetricsW(self.dc, &mut tm) == FALSE {
            return Err(E_FAIL);
        }
        let mut metrics = GlyphMetrics::default();
        // GetGlyphOutlineW(GGO_GLYPH_INDEX | GGO_GRAY8_BITMAP) produces
        // top-down, DWORD-pitched rows with coverage in the range 0..64.
        let identity = [65536, 0, 0, 65536];
        let ptr = (&mut metrics as *mut GlyphMetrics).cast();
        let len = gdi::GetGlyphOutlineW(
            self.dc,
            id as u32,
            0x86,
            ptr,
            0,
            null_mut(),
            identity.as_ptr(),
        );
        if len == u32::MAX {
            return Err(E_FAIL);
        }
        if len > 2048 * 2048 || metrics.width > 2046 || metrics.height > 2046 {
            return Err(E_OUTOFMEMORY);
        }
        let mut alpha = Vec::new();
        if len != 0 {
            let pitch = metrics.width.next_multiple_of(4);
            if len != pitch * metrics.height || pitch == 0 {
                return Err(E_FAIL);
            }
            let before = (metrics.width, metrics.height);
            let mut image = vec![0; len as usize];
            if gdi::GetGlyphOutlineW(
                self.dc,
                id as u32,
                0x86,
                ptr,
                len,
                image.as_mut_ptr(),
                identity.as_ptr(),
            ) != len
                || (metrics.width, metrics.height) != before
            {
                return Err(E_FAIL);
            }
            alpha.reserve((metrics.width * metrics.height) as usize);
            for row in image.chunks_exact(pitch as usize) {
                alpha.extend(
                    row[..metrics.width as usize]
                        .iter()
                        .map(|&c| ((c.min(64) as u16 * 255 + 32) / 64) as u8),
                );
            }
        }

        let mut cache = self.cache.lock().unwrap();
        if let Some(v) = cache.glyphs.get(&id) {
            return Ok(Arc::clone(v));
        }
        let origin = POINT {
            x: metrics.left.saturating_sub(1),
            y: tm.tmAscent.saturating_sub(metrics.top).saturating_sub(1),
        };
        let (page, bounds) = if alpha.is_empty() {
            (None, RECT::default())
        } else {
            let w = metrics.width + 2;
            let h = metrics.height + 2;
            let (page, x, y) = cache.cell(
                tm.tmHeight.unsigned_abs(),
                self.desc.options.mip_levels,
                w,
                h,
            )?;
            (
                Some(page),
                RECT::new(x as i32, y as i32, (x + w) as i32, (y + h) as i32),
            )
        };
        let glyph = Arc::new(Glyph {
            page,
            origin,
            bounds,
            alpha,
            uploaded: OnceLock::new(),
        });
        cache.glyphs.insert(id, Arc::clone(&glyph));
        Ok(glyph)
    }
    unsafe fn preload(&self, chars: &[u16]) -> Result<()> {
        if chars.is_empty() {
            return Ok(());
        }
        let mut indices = vec![0; chars.len()];
        if gdi::GetGlyphIndicesW(
            self.dc,
            chars.as_ptr(),
            chars.len() as i32,
            indices.as_mut_ptr(),
            0,
        ) != chars.len() as u32
        {
            return Err(E_FAIL);
        }
        let mut seen = HashSet::new();
        for index in indices {
            if seen.insert(index) {
                self.glyph(index)?;
            }
        }
        Ok(())
    }
}

impl Image {
    unsafe fn new(
        device: Object,
        width: u32,
        height: u32,
        levels: u32,
        pixels: &[u32],
    ) -> Result<Self> {
        let desc = D3D10_TEXTURE2D_DESC {
            width,
            height,
            mip_levels: levels,
            array_size: 1,
            format: 28,
            sample_desc: DXGI_SAMPLE_DESC {
                count: 1,
                quality: 0,
            },
            bind_flags: 8,
            ..Default::default()
        };
        if pixels.len() != width as usize * height as usize {
            return Err(E_FAIL);
        }
        // Additional levels are initialized only for a blank atlas page.
        let data = (0..levels)
            .map(|level| D3D10_SUBRESOURCE_DATA {
                sys_mem: pixels.as_ptr().cast(),
                sys_mem_pitch: (width >> level).max(1) * 4,
                sys_mem_slice_pitch: 0,
            })
            .collect::<Vec<_>>();
        let texture = sprite::create(
            device,
            73,
            &[&desc as *const _ as u64, data.as_ptr() as u64],
        )?;
        let view = sprite::create(device, 75, &[texture.as_usize() as u64, 0])?;
        Ok(Self { view, texture })
    }
}

fn mip(pixels: &[u32], side: usize) -> Vec<u32> {
    let half = side / 2;
    (0..half * half)
        .map(|i| {
            let start = (i / half) * 2 * side + (i % half) * 2;
            let sum = [0, 1, side, side + 1]
                .iter()
                .map(|&k| pixels[start + k] >> 24)
                .sum::<u32>();
            0x00ffffff | (((sum + 2) / 4) << 24)
        })
        .collect()
}

impl Glyph {
    unsafe fn view(&self, device: Object) -> Result<Option<ComPtr>> {
        let Some(page) = &self.page else {
            return Ok(None);
        };
        if page.resources.get().is_none() {
            let blank = vec![0x00ffffff; (page.side as usize).pow(2)];
            let image = Image::new(device, page.side, page.side, page.levels, &blank)?;
            let _ = page.resources.set(image);
        }
        let resources = page.resources.get().ok_or(E_FAIL)?;
        if self.uploaded.get().is_none() {
            let mut side = page.cell as usize;
            let mut pixels = vec![0x00ffffff; side * side];
            let stride = (self.bounds.width() - 2) as usize;
            for (y, row) in self.alpha.chunks_exact(stride).enumerate() {
                for (x, &alpha) in row.iter().enumerate() {
                    pixels[(y + 1) * side + x + 1] |= (alpha as u32) << 24;
                }
            }
            for level in 0..page.levels {
                let left = (self.bounds.left as u32) >> level;
                let top = (self.bounds.top as u32) >> level;
                let region = D3D10_BOX {
                    left,
                    top,
                    front: 0,
                    right: left + side as u32,
                    bottom: top + side as u32,
                    back: 1,
                };
                sprite::invoke(
                    device,
                    34,
                    &[
                        resources.texture.as_usize() as u64,
                        level as u64,
                        &region as *const _ as u64,
                        pixels.as_ptr() as u64,
                        (side * 4) as u64,
                        0,
                    ],
                )?;
                if level + 1 < page.levels {
                    pixels = mip(&pixels, side);
                    side /= 2;
                }
            }
            let _ = self.uploaded.set(());
        }
        Ok(Some(resources.view.clone()))
    }
}

unsafe extern "win64" fn get_glyph(
    this: This,
    glyph: u32,
    view: *mut Object,
    bounds: *mut RECT,
    origin: *mut POINT,
) -> HRESULT {
    let valid = || {
        (view.is_null() || writable(view))
            && (bounds.is_null() || writable(bounds))
            && (origin.is_null() || writable(origin))
            && !overlap(view, bounds)
            && !overlap(view, origin)
            && !overlap(origin, bounds)
    };
    if glyph > u16::MAX as u32 || !valid() {
        return INVALID;
    }
    ComObj::add_ref(this);
    let font = ComObj::inner(this);
    let result = font.glyph(glyph as u16).and_then(|entry| {
        let texture = if view.is_null() {
            None
        } else {
            entry.view(font.device.as_ptr())?
        };
        if !valid() {
            return Err(INVALID);
        }
        if !bounds.is_null() {
            bounds.write_unaligned(entry.bounds);
        }
        if !origin.is_null() {
            origin.write_unaligned(entry.origin);
        }
        if !view.is_null() {
            view.write_unaligned(texture.map_or(null_mut(), ComPtr::into_raw));
        }
        Ok(())
    });
    ComObj::release(this);
    result.err().unwrap_or(S_OK)
}

unsafe extern "win64" fn preload_characters(this: This, first: u32, last: u32) -> HRESULT {
    if first > last {
        return S_OK;
    }
    if last > u16::MAX as u32 {
        return INVALID;
    }
    let chars = (first as u16..=last as u16).collect::<Vec<_>>();
    ComObj::inner(this).preload(&chars).err().unwrap_or(S_OK)
}
unsafe extern "win64" fn preload_glyphs(this: This, first: u32, last: u32) -> HRESULT {
    if first > last {
        return S_OK;
    }
    if last > u16::MAX as u32 {
        return INVALID;
    }
    let font = ComObj::inner(this);
    for id in first as u16..=last as u16 {
        if let Err(hr) = font.glyph(id) {
            return hr;
        }
    }
    S_OK
}
unsafe extern "win64" fn preload_text_a(this: This, text: LPCSTR, count: i32) -> HRESULT {
    read(text, count, MAX_TEXT)
        .and_then(|bytes| wide(&bytes))
        .and_then(|chars| ComObj::inner(this).preload(&chars))
        .err()
        .unwrap_or(S_OK)
}
unsafe extern "win64" fn preload_text_w(this: This, text: LPCWSTR, count: i32) -> HRESULT {
    read(text, count, MAX_TEXT)
        .and_then(|chars| ComObj::inner(this).preload(&chars))
        .err()
        .unwrap_or(S_OK)
}

const CALC_RECT: u32 = 0x400;
const NO_CLIP: u32 = 0x100;

struct Canvas {
    dc: usize,
    dib: usize,
    old: usize,
    bits: *mut u32,
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            if self.old != 0 {
                gdi::SelectObject(self.dc, self.old);
            }
            gdi::DeleteDC(self.dc);
            if self.dib != 0 {
                gdi::DeleteObject(self.dib);
            }
        }
    }
}
impl Canvas {
    unsafe fn new(font: &Font, width: u32, height: u32) -> Result<Self> {
        let dc = gdi::CreateCompatibleDC(font.dc);
        if dc == 0 {
            return Err(E_FAIL);
        }
        let mut target = Self {
            dc,
            dib: 0,
            old: 0,
            bits: null_mut(),
        };
        if gdi::SelectObject(dc, font.handle) == 0 {
            return Err(E_FAIL);
        }
        let mut header = [0u32; 10];
        header[..4].copy_from_slice(&[40, width, 0u32.wrapping_sub(height), (32 << 16) | 1]);
        let mut ptr = null_mut();
        target.dib = gdi::CreateDIBSection(dc, header.as_ptr().cast(), 0, &mut ptr, null_mut(), 0);
        if target.dib == 0 || ptr.is_null() {
            return Err(E_FAIL);
        }
        target.old = gdi::SelectObject(dc, target.dib);
        if target.old == 0 {
            return Err(E_FAIL);
        }
        target.bits = ptr.cast();
        target.bits.write_bytes(0, width as usize * height as usize);
        gdi::SetBkMode(dc, 1);
        gdi::SetTextColor(dc, 0x00ffffff);
        Ok(target)
    }
}

unsafe fn render(
    font: &Font,
    target: Object,
    rect: RECT,
    color: [f32; 4],
    pixels: &[u32],
) -> Result<()> {
    let device = font.device.as_ptr();
    let mut count = 1u32;
    let mut viewport = D3D10_VIEWPORT::default();
    sprite::invoke(
        device,
        61,
        &[&mut count as *mut _ as u64, &mut viewport as *mut _ as u64],
    )?;
    if count == 0 || viewport.width == 0 || viewport.height == 0 {
        return Err(E_FAIL);
    }
    let width = rect.width() as u32;
    let height = rect.height() as u32;
    let image = Image::new(device, width, height, 1, pixels)?;
    let mut world = D3DXMATRIX::identity();
    let w = viewport.width as f32;
    let h = viewport.height as f32;
    world.m[0][0] = 2. * width as f32 / w;
    world.m[1][1] = 2. * height as f32 / h;
    world.m[3][0] =
        (rect.left as f32 + rect.right as f32 - 2. * viewport.top_left_x as f32) / w - 1.;
    world.m[3][1] =
        1. - (rect.top as f32 + rect.bottom as f32 - 2. * viewport.top_left_y as f32) / h;
    let item = sprite::Item {
        world,
        uv: [0., 0.],
        span: [1., 1.],
        color,
        texture: image.view.as_usize(),
        index: 0,
    };
    let draw = |sprite: Object| -> Result<()> {
        let hr = sprite::invoke(
            sprite,
            6,
            &[
                &item as *const _ as u64,
                1,
                size_of::<sprite::Item>() as u64,
                0,
            ],
        )?;
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    };
    if !target.is_null() {
        return draw(target);
    }
    // A caller-supplied batch controls its own blend state. A private
    // sprite restores every binding after the coverage draw.
    let mut sprite_ptr = null_mut();
    let hr = sprite::D3DX10CreateSprite(device, 1, &mut sprite_ptr);
    if hr < 0 {
        return Err(hr);
    }
    let sprite = ComPtr::from_raw(sprite_ptr).ok_or(E_FAIL)?;
    let desc = D3D10_BLEND_DESC {
        blend_enable: [TRUE; 8],
        src_blend: 5,
        dest_blend: 6,
        blend_op: 1,
        src_blend_alpha: 2,
        dest_blend_alpha: 6,
        blend_op_alpha: 1,
        render_target_write_mask: [15; 8],
        ..Default::default()
    };
    let blend = sprite::create(device, 83, &[&desc as *const _ as u64])?;
    let hr = sprite::invoke(sprite.as_ptr(), 3, &[8])?;
    if hr < 0 {
        return Err(hr);
    }
    let result = sprite::invoke(device, 25, &[blend.as_usize() as u64, 0, u32::MAX as u64])
        .and_then(|_| draw(sprite.as_ptr()));
    let end = sprite::invoke(sprite.as_ptr(), 7, &[])?;
    result.and(if end < 0 { Err(end) } else { Ok(()) })
}

unsafe fn draw(
    font: &Font,
    sprite: Object,
    mut text: Vec<u16>,
    rect: *mut RECT,
    format: u32,
    color: *const [f32; 4],
) -> Result<i32> {
    if let Some(i) = text.iter().position(|&c| c == 0) {
        text.truncate(i);
    }
    if text.is_empty() {
        return Ok(0);
    }
    let count = text.len() as i32;
    let calc = format & CALC_RECT != 0;
    // The SDK declares immutable input. A local copy keeps GDI's
    // DT_MODIFYSTRING extension from ever writing into guest memory.
    let format = format & !0x10000;
    let mut destination = if rect.is_null() {
        RECT::default()
    } else {
        checked_range(rect, 1, calc)?;
        rect.read_unaligned()
    };
    let mut measured = RECT::new(
        0,
        0,
        destination
            .right
            .checked_sub(destination.left)
            .ok_or(INVALID)?
            .max(0),
        destination
            .bottom
            .checked_sub(destination.top)
            .ok_or(INVALID)?
            .max(0),
    );
    let total = DrawTextW(
        font.dc,
        text.as_ptr(),
        count,
        &mut measured,
        format | CALC_RECT,
    );
    if total <= 0 {
        return Ok(0);
    }
    let width = measured.width().max(0);
    let height = measured.height().max(0);
    if calc || rect.is_null() {
        destination.right = destination.left.checked_add(width).ok_or(INVALID)?;
        destination.bottom = destination.top.checked_add(height).ok_or(INVALID)?;
        if calc {
            if !rect.is_null() {
                rect.write_unaligned(destination);
            }
            return Ok(total);
        }
    }
    let layout_width = destination.width().max(0);
    let layout_height = destination.height().max(0);
    if format & NO_CLIP != 0 {
        destination.right = destination
            .left
            .checked_add(width.max(layout_width))
            .ok_or(INVALID)?;
        destination.bottom = destination
            .top
            .checked_add(height.max(layout_height))
            .ok_or(INVALID)?;
    }
    let w = destination.width();
    let h = destination.height();
    if w <= 0 || h <= 0 {
        return Ok(0);
    }
    let n = w as usize * h as usize;
    if n > MAX_MEMORY / 4 || w > 8192 || h > 8192 {
        return Err(E_OUTOFMEMORY);
    }
    checked_range(color, 1, false)?;
    let color = color.read_unaligned();
    let target = Canvas::new(font, w as u32, h as u32)?;
    let mut local = RECT::new(0, 0, layout_width, layout_height);
    let drawn = DrawTextW(target.dc, text.as_ptr(), count, &mut local, format);
    if drawn <= 0 {
        return Ok(0);
    }
    let pixels = (0..n)
        .map(|i| {
            let pixel = target.bits.add(i).read_unaligned();
            0x00ffffff | ((pixel & 255) << 24)
        })
        .collect::<Vec<u32>>();
    drop(target);
    render(font, sprite, destination, color, &pixels)?;
    Ok(drawn)
}

unsafe fn draw_text(
    this: This,
    sprite: Object,
    text: Result<Vec<u16>>,
    rect: *mut RECT,
    format: u32,
    color: *const [f32; 4],
) -> i32 {
    ComObj::add_ref(this);
    let result = text.and_then(|s| draw(ComObj::inner(this), sprite, s, rect, format, color));
    ComObj::release(this);
    result.unwrap_or_else(|hr| {
        log::warn!("ID3DX10Font::DrawText failed with HRESULT {hr:#x}");
        0
    })
}
// Win64 passes the 16-byte D3DXCOLOR value by indirect reference.
unsafe extern "win64" fn draw_a(
    this: This,
    sprite: Object,
    text: LPCSTR,
    count: i32,
    rect: *mut RECT,
    format: u32,
    color: *const [f32; 4],
) -> i32 {
    draw_text(
        this,
        sprite,
        read(text, count, MAX_TEXT).and_then(|v| wide(&v)),
        rect,
        format,
        color,
    )
}
unsafe extern "win64" fn draw_w(
    this: This,
    sprite: Object,
    text: LPCWSTR,
    count: i32,
    rect: *mut RECT,
    format: u32,
    color: *const [f32; 4],
) -> i32 {
    draw_text(
        this,
        sprite,
        read(text, count, MAX_TEXT),
        rect,
        format,
        color,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;

    #[test]
    fn glyph_page_geometry_mip_levels_and_alpha() {
        for (height, side, levels) in [
            (2, 32, 2),
            (6, 128, 4),
            (10, 256, 5),
            (72, 256, 8),
            (250, 256, 9),
            (258, 512, 10),
        ] {
            let mut cache = Cache::default();
            let (page, x, y) = cache.cell(height, 0, 1, 1).unwrap();
            assert_eq!((page.side, page.levels, x, y), (side, levels, 0, 0));
            let (other, left, top) = cache.cell(height, 0, 1, 1).unwrap();
            if page.cell < page.side {
                assert!(Arc::ptr_eq(&page, &other));
                assert_eq!((left, top), (page.cell, 0));
            } else {
                assert!(!Arc::ptr_eq(&page, &other));
            }
        }
        assert_eq!(
            mip(&[0xffffffff, 0x00ffffff, 0xffffffff, 0x00ffffff], 2),
            [0x80ffffff]
        );
    }

    #[test]
    fn font_descriptors_own_a_dc_and_preserve_unaligned_boundaries() {
        unsafe {
            static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
            let vt = register_vtable_once(&TABLE, || {
                [
                    0,
                    com_add_ref::<()> as *const () as usize,
                    com_release::<()> as *const () as usize,
                ]
            });
            let device = ComObj::new(vt, ());
            let mut font = 0x7777 as Object;
            let mut source = Desc::<u8>::default();
            source.face[..6].copy_from_slice(b"Tahoma");
            source.options = Options {
                height: 14,
                width: 8,
                weight: 700,
                mip_levels: 2,
                italic: TRUE,
                charset: 0,
                precision: 6,
                quality: 4,
                pitch_family: 2,
            };
            assert_eq!(
                D3DX10CreateFontIndirectA(null_mut(), &source, &mut font),
                INVALID
            );
            assert_eq!(font as usize, 0x7777);
            let mut unaligned = [0xadu8; 58];
            let p = unaligned.as_mut_ptr().add(1).cast::<Desc<u8>>();
            p.write_unaligned(source);
            assert_eq!(D3DX10CreateFontIndirectA(device.cast(), p, &mut font), S_OK);
            assert_eq!(ComObj::ref_count(device), 2);
            let this = font as This;
            assert_eq!(get_desc_a(this, null_mut()), INVALID);
            assert_eq!(get_desc_a(this, p), S_OK);
            assert_eq!(p.read_unaligned(), source);
            assert_eq!((unaligned[0], unaligned[57]), (0xad, 0xad));

            let dc = get_dc(this);
            assert_ne!(dc, 0);
            assert_eq!(preload_text_w(this, null(), -1), INVALID);
            assert_eq!(preload_text_a(this, null(), 0), S_OK);
            assert_eq!(preload_characters(this, 9, 8), S_OK);
            assert_eq!(preload_glyphs(this, 65536, 65536), INVALID);
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            {
                let mut tm = gdi::TEXTMETRICW::default();
                assert_eq!(metrics_w(this, &mut tm), TRUE);
                assert!(tm.tmHeight > 0);
                let s = c"Measured";
                assert_eq!(preload_text_a(this, s.as_ptr().cast(), -1), S_OK);
                let mut rect = RECT::new(4, 5, 400, 300);
                let h = draw_a(
                    this,
                    null_mut(),
                    s.as_ptr().cast(),
                    -1,
                    &mut rect,
                    CALC_RECT,
                    null(),
                );
                assert!(h > 0 && rect.width() > 0 && rect.height() == h);
                let mut id = 0;
                assert_eq!(gdi::GetGlyphIndicesW(dc, &(b'M' as u16), 1, &mut id, 0), 1);
                let mut bounds = RECT::default();
                let mut cell = POINT::default();
                assert_eq!(
                    get_glyph(this, id as u32, null_mut(), &mut bounds, &mut cell),
                    S_OK
                );
                assert!(bounds.width() > 2 && bounds.height() > 2);
            }
            assert_eq!(com_call_release(font), 0);
            assert_eq!(ComObj::release(device), 0);
        }
    }
}
