// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{texture.c,tests/texture.c}
// and include/d3dx9tex.h. Copyright (C) 2008-2009 Tony Wasserka,
// 2010 Christian Costa, 2010 Owen Rudge and Matteo Bruni for CodeWeavers.
// See LICENSE-LGPL-2.1.
//! D3DX9 file, memory and resource texture factories. Decode the source
//! before entering guest COM. Only transfer a texture reference to the
//! caller after every face and visible mip level has been populated.

use super::filter::{describe_level, kind as texture_kind, level, level_count, D3DXFilterTexture};
use super::image::*;
use super::requirements::{self, Kind, MAX_LOCKED_BYTES};
use super::surface_load::{
    decode_file_with_palette, expand_dds_palette, load_decoded as load_surface, run, storage,
    validate_filter, FileImage, Hr, Layout, Name, BOX, MAX_BYTES,
};
use super::volume_load::load_decoded as load_volume;
use super::{checked_method, checked_range};
use crate::misc::d3d9::{
    D3DERR_NOTAVAILABLE, D3DLOCKED_BOX, D3DPOOL_DEFAULT, D3DUSAGE_RENDERTARGET,
};
use crate::types::{E_FAIL, E_OUTOFMEMORY, HRESULT};
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null, null_mut};

const NONPOW2: u32 = 0xffff_fffe;
const FROM_FILE: u32 = 0xffff_fffd;
const DYNAMIC: u32 = 0x200;
const AUTOGEN: u32 = 0x400;
const MANAGED: u32 = 1;
const SYSTEMMEM: u32 = 2;

fn succeeded(hr: HRESULT) -> Hr<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

fn mip_filter(raw: u32) -> (u32, u32) {
    // Unlike the main filter, unknown bits are ignored. Only bits 26..30
    // encode the number of DDS levels to skip. Bit 31 is reserved.
    if raw == D3DX_DEFAULT {
        return (BOX, 0);
    }
    let mut flags = raw & 0x007f_0007;
    if !(1..=BOX).contains(&(flags & 7)) {
        flags = (flags & !7) | BOX;
    }
    (flags, (raw >> 26) & 31)
}

fn scaled([w, h, d]: [u32; 3], index: u32) -> [u32; 3] {
    [w, h, d].map(|n| (n >> index).max(1))
}

fn mip_info(mut info: D3DXIMAGE_INFO, index: u32) -> D3DXIMAGE_INFO {
    [info.Width, info.Height, info.Depth] = scaled([info.Width, info.Height, info.Depth], index);
    info.MipLevels -= index;
    info
}

fn word(bytes: &[u8], offset: usize) -> Hr<u32> {
    let b = bytes.get(offset..offset + 4).ok_or(D3DXERR_INVALIDDATA)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

struct Images {
    info: D3DXIMAGE_INFO,
    // DDS order is +X, -X, +Y, -Y, +Z, -Z. Each face stores its complete
    // mip chain. Each volume level stores all of that level's Z slices.
    layers: Vec<FileImage>,
    palette: Vec<[u8; 4]>,
}

impl Images {
    fn decode(data: &[u8], kind: Kind, skip: u32) -> Hr<Self> {
        let (mut first, palette) = decode_file_with_palette(data)?;
        if palette.len() > 256 {
            return Err(D3DXERR_INVALIDDATA);
        }
        let info = first.info;
        let cube = info.ResourceType == D3DRTYPE_CUBETEXTURE;
        if kind == Kind::Cube && !cube {
            return Err(E_FAIL);
        }
        if info.ImageFileFormat != D3DXIFF_DDS {
            return Ok(Self {
                info,
                layers: vec![first],
                palette,
            });
        }
        let parsed = parse_d3d9_image_info(data)?;
        let faces = if cube { 6 } else { 1 };
        if parsed.array_size != faces
            || (cube
                && (parsed.d3d11_dimension != D3D11_RESOURCE_DIMENSION_TEXTURE2D
                    || info.Depth != 1
                    || (parsed.dds_data_offset != 148 && word(data, 112)? & 0xfc00 != 0xfc00)))
        {
            return Err(D3DXERR_INVALIDDATA);
        }
        let skip = skip.min(info.MipLevels - 1);
        // A legacy indexed DDS has a single 256-entry palette before
        // the first face. The top image is already expanded. Walk the
        // original row pitches to find the remaining faces and mips.
        let indexed = matches!(info.Format, D3DFMT_P8 | D3DFMT_A8P8);
        let layout = Layout::get(info.Format)?;
        let top_pitch = if !indexed {
            first.pitch
        } else if word(data, 8)? & 8 != 0 {
            word(data, 20)? as usize
        } else {
            layout.row(info.Width as usize)
        };
        let mut pos = parsed.dds_data_offset;
        let mut decoded = 0usize;
        let mut layers = Vec::new();
        for face in 0..faces {
            for index in 0..info.MipLevels {
                let mip = mip_info(info, index);
                let pitch = if index == 0 {
                    top_pitch
                } else {
                    layout.row(mip.Width as usize)
                };
                let slice_pitch = pitch
                    .checked_mul((mip.Height as usize).div_ceil(layout.block_h))
                    .ok_or(D3DXERR_INVALIDDATA)?;
                let end = slice_pitch
                    .checked_mul(mip.Depth as usize)
                    .and_then(|size| pos.checked_add(size))
                    .ok_or(D3DXERR_INVALIDDATA)?;
                let bytes = data.get(pos..end).ok_or(D3DXERR_INVALIDDATA)?;
                pos = end;
                // 2D and volume factories read only the first face. Still
                // validate the full input before calling the device.
                if index < skip || (kind != Kind::Cube && face != 0) {
                    continue;
                }
                let size = if indexed {
                    (mip.Width as usize)
                        .checked_mul(mip.Height as usize)
                        .and_then(|n| n.checked_mul(mip.Depth as usize))
                        .and_then(|n| n.checked_mul(4))
                        .ok_or(D3DXERR_INVALIDDATA)?
                } else {
                    bytes.len()
                };
                decoded = decoded
                    .checked_add(size)
                    .filter(|&n| n <= MAX_BYTES)
                    .ok_or(E_OUTOFMEMORY)?;
                let mut layer = FileImage {
                    info: mip,
                    format: info.Format,
                    pitch,
                    slice_pitch,
                    bytes: Vec::new(),
                };
                if face == 0 && index == 0 {
                    layer.format = first.format;
                    layer.pitch = first.pitch;
                    layer.slice_pitch = first.slice_pitch;
                    layer.bytes = std::mem::take(&mut first.bytes);
                } else {
                    layer.bytes = storage(bytes.len())?;
                    layer.bytes.copy_from_slice(bytes);
                    if indexed {
                        expand_dds_palette(&mut layer, &palette)?;
                    }
                }
                layers.push(layer);
            }
        }
        Ok(Self {
            info: mip_info(info, skip),
            layers,
            palette,
        })
    }
}

enum Source {
    Memory(*const c_void, u32),
    File(Name),
    Resource(*mut c_void, Name),
}

impl Source {
    unsafe fn read(self, kind: Kind, skip: u32) -> Hr<Images> {
        match self {
            Self::Memory(ptr, len) => {
                if len as usize > MAX_BYTES {
                    return Err(D3DXERR_INVALIDDATA);
                }
                checked_range(ptr.cast::<u8>(), len as usize, false)?;
                Images::decode(
                    std::slice::from_raw_parts(ptr.cast(), len as usize),
                    kind,
                    skip,
                )
            }
            Self::File(name) => Images::decode(&name.file()?, kind, skip),
            Self::Resource(module, name) => {
                // RT_RCDATA holds complete files. RT_BITMAP holds a DIB.
                let bytes = name.resource_types(module, &[10, 2])?;
                Images::decode(&bytes, kind, skip)
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Request {
    kind: Kind,
    dims: [u32; 3],
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    filter: u32,
    mip_filter: u32,
    key: u32,
}

impl Request {
    fn standard(kind: Kind) -> Self {
        Self {
            kind,
            dims: [D3DX_DEFAULT; 3],
            levels: D3DX_DEFAULT,
            usage: 0,
            format: D3DFMT_UNKNOWN,
            pool: MANAGED,
            filter: D3DX_DEFAULT,
            mip_filter: D3DX_DEFAULT,
            key: 0,
        }
    }

    fn input_dims(&self, info: D3DXIMAGE_INFO) -> [u32; 3] {
        match self.kind {
            Kind::Texture => [info.Width, info.Height, 1],
            Kind::Volume => [info.Width, info.Height, info.Depth],
            Kind::Cube => {
                let size = info.Width.max(info.Height);
                [size, size, 1]
            }
        }
    }

    fn initial(&self, info: D3DXIMAGE_INFO) -> [u32; 5] {
        let input = self.input_dims(info);
        let dim = |i: usize| match self.dims[i] {
            0 | NONPOW2 | FROM_FILE => input[i],
            D3DX_DEFAULT => input[i].next_power_of_two(),
            value => value,
        };
        let levels = if self.levels == FROM_FILE {
            info.MipLevels
        } else {
            self.levels
        };
        let format = match self.format {
            // The decoder expands indexed images and their alpha before
            // filtering. Keep P8 in the reported source metadata.
            D3DFMT_UNKNOWN | D3DX_DEFAULT if matches!(info.Format, D3DFMT_P8 | D3DFMT_A8P8) => {
                D3DFMT_A8R8G8B8
            }
            D3DFMT_UNKNOWN | D3DX_DEFAULT | FROM_FILE => info.Format,
            explicit => explicit,
        };
        [dim(0), dim(1), dim(2), levels, format]
    }

    unsafe fn prepare(&self, device: *mut c_void, info: D3DXIMAGE_INFO) -> Hr<Parameters> {
        let rt = self.usage & D3DUSAGE_RENDERTARGET != 0;
        let dynamic = self.usage & DYNAMIC != 0;
        let autogen = self.usage & AUTOGEN != 0;
        if self.pool > 3
            || self.usage & !(D3DUSAGE_RENDERTARGET | DYNAMIC | AUTOGEN) != 0
            || (rt && dynamic)
            || ((rt || dynamic) && self.pool != D3DPOOL_DEFAULT)
            || (self.kind == Kind::Volume && (rt || autogen))
            || (autogen && self.pool > MANAGED)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let initial = self.initial(info);
        let fit = |values: [u32; 5]| {
            requirements::requirements(device, self.kind, values.map(Some), self.usage, self.pool)
        };
        let mut values = fit(initial)?;
        let format = values[4];
        let plain = matches!(self.format, D3DFMT_UNKNOWN | D3DX_DEFAULT);
        let mut replacement = format;
        if self.key != 0 && plain {
            replacement = match format {
                D3DFMT_X8R8G8B8 | D3DFMT_R8G8B8 => D3DFMT_A8R8G8B8,
                D3DFMT_X1R5G5B5 => D3DFMT_A1R5G5B5,
                D3DFMT_X4R4G4B4 => D3DFMT_A4R4G4B4,
                D3DFMT_X8B8G8R8 => D3DFMT_A8B8G8R8,
                D3DFMT_L8 => D3DFMT_A8L8,
                _ => format,
            };
        }
        if replacement != format {
            let mut adjusted = initial;
            adjusted[4] = replacement;
            values = fit(adjusted)?;
        }
        // D3DX_FROM_FILE requires an exact match, including when caps
        // would otherwise round or clamp a dimension.
        let strict = [
            self.dims[0],
            self.dims[1],
            self.dims[2],
            self.levels,
            self.format,
        ];
        if (0..5).any(|i| strict[i] == FROM_FILE && initial[i] != values[i]) {
            return Err(D3DERR_NOTAVAILABLE);
        }
        let parameters = Parameters {
            kind: self.kind,
            values,
            usage: self.usage,
            pool: self.pool,
        };
        parameters.check_size()?;
        Ok(parameters)
    }
}

#[derive(Clone, Copy)]
struct Parameters {
    kind: Kind,
    values: [u32; 5],
    usage: u32,
    pool: u32,
}

impl Parameters {
    fn check_size(self) -> Hr<()> {
        let [width, height, depth, levels, format] = self.values;
        let layout = Layout::get(format)?;
        let maximum = max_mip_levels(width, height, depth);
        if levels > maximum || [width, height, depth].contains(&0) {
            return Err(D3DERR_INVALIDCALL);
        }
        let levels = if levels == 0 { maximum } else { levels };
        let faces = if self.kind == Kind::Cube { 6 } else { 1 };
        let mut bytes = 0usize;
        for index in 0..levels {
            let [w, h, d] = scaled([width, height, depth], index).map(|n| n as usize);
            let data = layout
                .row(w)
                .checked_mul(h.div_ceil(layout.block_h))
                .and_then(|area| area.checked_mul(d))
                .filter(|&size| size <= MAX_LOCKED_BYTES)
                .ok_or(E_OUTOFMEMORY)?;
            // The built-in CPU device reserves four bytes per texel for
            // unknown FourCCs. Bound that allocation as well as packed data.
            let estimate = w
                .checked_mul(h)
                .and_then(|area| area.checked_mul(d))
                .and_then(|n| n.checked_mul(4))
                .ok_or(E_OUTOFMEMORY)?;
            bytes = data
                .max(estimate)
                .checked_mul(faces)
                .and_then(|size| bytes.checked_add(size))
                .filter(|&size| size <= MAX_BYTES)
                .ok_or(E_OUTOFMEMORY)?;
        }
        Ok(())
    }
}

struct Texture {
    object: *mut c_void,
    release: usize,
    params: Parameters,
    levels: u32,
}

impl Drop for Texture {
    fn drop(&mut self) {
        if !self.object.is_null() {
            unsafe { crate::call_guest8(self.release, self.object as u64, 0, 0, 0, 0, 0, 0, 0) };
        }
    }
}

impl Texture {
    unsafe fn create(device: *mut c_void, params: Parameters) -> Hr<Self> {
        let mut object = null_mut();
        requirements::create_prepared(
            device,
            params.kind,
            params.values,
            params.usage,
            params.pool,
            addr_of_mut!(object),
        )?;
        let mut texture = Self {
            object,
            release: checked_method(object, 2)?,
            params,
            levels: 0,
        };
        let [w, h, d, requested, _] = params.values;
        let levels = level_count(object)?;
        if texture_kind(object)? != params.kind
            || levels > max_mip_levels(w, h, d)
            || (requested != 0 && levels != requested)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        texture.levels = levels;
        Ok(texture)
    }

    unsafe fn needs_staging(&self) -> Hr<bool> {
        if self.params.pool != D3DPOOL_DEFAULT || self.params.usage & DYNAMIC != 0 {
            return Ok(false);
        }
        // Default-pool objects from the CPU implementation are lockable.
        // Use a system-memory upload only for devices that reject a direct
        // lock. Never rely on the built-in device's empty UpdateTexture.
        let top = level(self.object, self.params.kind, 0, 0)?;
        let obj = top.object();
        let slot = if self.params.kind == Kind::Volume {
            9
        } else {
            13
        };
        let lock = checked_method(obj, slot)?;
        let unlock = checked_method(obj, slot + 1)?;
        // Both LOCKED_RECT and LOCKED_BOX are 16 bytes on Win64. pBits
        // starts at byte eight. The extra DWORD is padding for rectangles.
        let mut data = D3DLOCKED_BOX {
            row_pitch: 0,
            slice_pitch: 0,
            bits: null_mut(),
        };
        let hr = crate::call_guest8(
            lock,
            obj as u64,
            addr_of_mut!(data) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr == D3DERR_INVALIDCALL {
            let [w, h, d, _, format] = self.params.values;
            for index in 0..self.levels {
                if describe_level(self.object, self.params.kind, index)?
                    != (scaled([w, h, d], index), format)
                {
                    return Err(D3DERR_INVALIDCALL);
                }
            }
            return Ok(true);
        }
        succeeded(hr)?;
        succeeded(crate::call_guest8(unlock, obj as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT)?;
        if data.bits.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(false)
    }

    unsafe fn fill(&self, images: &Images, request: &Request) -> Hr<()> {
        let kind = self.params.kind;
        let faces = if kind == Kind::Cube { 6 } else { 1 };
        let count = images.info.MipLevels.min(self.levels);
        for face in 0..faces {
            for index in 0..count {
                let src = &images.layers[(face * images.info.MipLevels + index) as usize];
                let dst = level(self.object, kind, face, index)?;
                let [w, h, d, _, format] = self.params.values;
                let dims = scaled([w, h, d], index);
                if kind == Kind::Volume {
                    load_volume(
                        dst.object(),
                        src,
                        request.filter,
                        request.key,
                        Some((dims, format)),
                    )?;
                } else {
                    load_surface(
                        dst.object(),
                        src,
                        request.filter,
                        request.key,
                        ([dims[0], dims[1]], format),
                    )?;
                }
            }
        }
        if self.levels > count {
            succeeded(D3DXFilterTexture(
                self.object,
                null(),
                count - 1,
                request.mip_filter,
            ))?;
        }
        Ok(())
    }

    unsafe fn upload(&self, device: *mut c_void, images: &Images, request: &Request) -> Hr<()> {
        if !self.needs_staging()? {
            return self.fill(images, request);
        }
        let mut params = Parameters {
            usage: 0,
            pool: SYSTEMMEM,
            ..self.params
        };
        params.values[3] = self.levels;
        let staging = Self::create(device, params)?;
        staging.fill(images, request)?;
        let update = checked_method(device, 31)?;
        succeeded(crate::call_guest8(
            update,
            device as u64,
            staging.object as u64,
            self.object as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT)
    }
}

struct Output {
    info: *mut D3DXIMAGE_INFO,
    palette: *mut [u8; 4],
    texture: *mut *mut c_void,
}

impl Output {
    fn check(&self) -> Hr<()> {
        checked_range(self.texture, 1, true)?;
        if !self.info.is_null() {
            checked_range(self.info, 1, true)?;
        }
        if !self.palette.is_null() {
            checked_range(self.palette, 256, true)?;
        }
        Ok(())
    }
}

unsafe fn create(
    device: *mut c_void,
    source: Source,
    mut request: Request,
    out: Output,
) -> HRESULT {
    run(|| {
        let invalid_source = match source {
            Source::Memory(ptr, len) => ptr.is_null() || len == 0,
            Source::File(Name::Ansi(p)) => p.is_null(),
            Source::File(Name::Wide(p)) => p.is_null(),
            Source::Resource(..) => false,
        };
        if device.is_null() || invalid_source {
            return Err(D3DERR_INVALIDCALL);
        }
        out.check()?;
        request.filter = validate_filter(request.filter)?;
        let (filter, skip) = mip_filter(request.mip_filter);
        request.mip_filter = filter;
        out.texture.write_unaligned(null_mut());
        let images = source.read(request.kind, skip)?;
        let params = request.prepare(device, images.info)?;
        let mut texture = Texture::create(device, params)?;
        texture.upload(device, &images, &request)?;
        // COM calls may have invalidated guest buffers. Recheck all outputs
        // before either publishing the source information or giving away
        // the reference owned by Texture.
        out.check()?;
        if !out.info.is_null() {
            out.info.write_unaligned(images.info);
        }
        if !out.palette.is_null() {
            for (i, entry) in images.palette.into_iter().enumerate() {
                out.palette.add(i).write_unaligned(entry);
            }
        }
        out.texture.write_unaligned(texture.object);
        texture.object = null_mut();
        Ok(())
    })
}

// Each pair has the same source arguments, followed in the Ex form by
// one, two or three dimensions. On Darwin ARM64 every Win64 DWORD after
// argument eight needs its own eight-byte stack slot. The final types in
// each invocation describe Format, Pool and Filter, which straddle that
// boundary. MipFilter and ColorKey are always on the stack.
macro_rules! factory {
    ($simple:ident, $extended:ident, $kind:ident,
     ($($arg:ident: $ty:ty),+) => $source:expr,
     ($($axis:ident),+) => $dims:expr, $fmt:ty, $pool:ty, $filter:ty) => {
        pub unsafe extern "win64" fn $simple(
            device: *mut c_void, $($arg: $ty,)+ texture: *mut *mut c_void,
        ) -> HRESULT {
            create(device,$source,Request::standard(Kind::$kind),Output {
                info:null_mut(),palette:null_mut(),texture,
            })
        }

        pub unsafe extern "win64" fn $extended(
            device: *mut c_void, $($arg: $ty,)+ $($axis: u32,)+
            levels: u32, usage: u32, format: $fmt, pool: $pool,
            filter: $filter, mip_filter: usize, key: usize,
            info: *mut D3DXIMAGE_INFO, palette: *mut [u8;4], texture: *mut *mut c_void,
        ) -> HRESULT {
            let request = Request {
                kind: Kind::$kind, dims: $dims, levels, usage, format: format as u32,
                pool: pool as u32, filter: filter as u32, mip_filter: mip_filter as u32, key: key as u32,
            };
            create(device,$source,request,Output {info,palette,texture})
        }
    };
}

factory!(D3DXCreateTextureFromFileA, D3DXCreateTextureFromFileExA, Texture,
    (file: *const u8) => Source::File(Name::Ansi(file)),
    (width, height) => [width, height, 1], u32, u32, usize);
factory!(D3DXCreateTextureFromFileW, D3DXCreateTextureFromFileExW, Texture,
    (file: *const u16) => Source::File(Name::Wide(file)),
    (width, height) => [width, height, 1], u32, u32, usize);
factory!(D3DXCreateTextureFromFileInMemory, D3DXCreateTextureFromFileInMemoryEx, Texture,
    (data: *const c_void, len: u32) => Source::Memory(data, len),
    (width, height) => [width, height, 1], u32, usize, usize);
factory!(D3DXCreateTextureFromResourceA, D3DXCreateTextureFromResourceExA, Texture,
    (module: *mut c_void, name: *const u8) => Source::Resource(module, Name::Ansi(name)),
    (width, height) => [width, height, 1], u32, usize, usize);
factory!(D3DXCreateTextureFromResourceW, D3DXCreateTextureFromResourceExW, Texture,
    (module: *mut c_void, name: *const u16) => Source::Resource(module, Name::Wide(name)),
    (width, height) => [width, height, 1], u32, usize, usize);

factory!(D3DXCreateCubeTextureFromFileA, D3DXCreateCubeTextureFromFileExA, Cube,
    (file: *const u8) => Source::File(Name::Ansi(file)),
    (size) => [size, size, 1], u32, u32, u32);
factory!(D3DXCreateCubeTextureFromFileW, D3DXCreateCubeTextureFromFileExW, Cube,
    (file: *const u16) => Source::File(Name::Wide(file)),
    (size) => [size, size, 1], u32, u32, u32);
factory!(D3DXCreateCubeTextureFromFileInMemory, D3DXCreateCubeTextureFromFileInMemoryEx, Cube,
    (data: *const c_void, len: u32) => Source::Memory(data, len),
    (size) => [size, size, 1], u32, u32, usize);
factory!(D3DXCreateCubeTextureFromResourceA, D3DXCreateCubeTextureFromResourceExA, Cube,
    (module: *mut c_void, name: *const u8) => Source::Resource(module, Name::Ansi(name)),
    (size) => [size, size, 1], u32, u32, usize);
factory!(D3DXCreateCubeTextureFromResourceW, D3DXCreateCubeTextureFromResourceExW, Cube,
    (module: *mut c_void, name: *const u16) => Source::Resource(module, Name::Wide(name)),
    (size) => [size, size, 1], u32, u32, usize);

factory!(D3DXCreateVolumeTextureFromFileA, D3DXCreateVolumeTextureFromFileExA, Volume,
    (file: *const u8) => Source::File(Name::Ansi(file)),
    (width, height, depth) => [width, height, depth], u32, usize, usize);
factory!(D3DXCreateVolumeTextureFromFileW, D3DXCreateVolumeTextureFromFileExW, Volume,
    (file: *const u16) => Source::File(Name::Wide(file)),
    (width, height, depth) => [width, height, depth], u32, usize, usize);
factory!(D3DXCreateVolumeTextureFromFileInMemory, D3DXCreateVolumeTextureFromFileInMemoryEx, Volume,
    (data: *const c_void, len: u32) => Source::Memory(data, len),
    (width, height, depth) => [width, height, depth], usize, usize, usize);
factory!(D3DXCreateVolumeTextureFromResourceA, D3DXCreateVolumeTextureFromResourceExA, Volume,
    (module: *mut c_void, name: *const u8) => Source::Resource(module, Name::Ansi(name)),
    (width, height, depth) => [width, height, depth], usize, usize, usize);
factory!(D3DXCreateVolumeTextureFromResourceW, D3DXCreateVolumeTextureFromResourceExW, Volume,
    (module: *mut c_void, name: *const u16) => Source::Resource(module, Name::Wide(name)),
    (width, height, depth) => [width, height, depth], usize, usize, usize);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::d3d9::{D3DCAPS9, D3DDISPLAYMODE, D3DSURFACE_DESC, D3DVOLUME_DESC};
    use crate::types::S_OK;
    use std::sync::OnceLock;

    #[test]
    fn resolves_all_texture_factories() {
        macro_rules! verify {
            ($($name:ident),* $(,)?) => {
                for version in 24..=43 {
                    let dll = format!("d3dx9_{version}.dll");
                    $(assert_eq!(crate::lookup(&dll,stringify!($name)),Some($name as *const ()),
                        "{dll}!{}",stringify!($name));)*
                }
            }
        }
        verify!(
            D3DXCreateTextureFromFileA,
            D3DXCreateTextureFromFileW,
            D3DXCreateTextureFromFileExA,
            D3DXCreateTextureFromFileExW,
            D3DXCreateTextureFromFileInMemory,
            D3DXCreateTextureFromFileInMemoryEx,
            D3DXCreateTextureFromResourceA,
            D3DXCreateTextureFromResourceW,
            D3DXCreateTextureFromResourceExA,
            D3DXCreateTextureFromResourceExW,
            D3DXCreateCubeTextureFromFileA,
            D3DXCreateCubeTextureFromFileW,
            D3DXCreateCubeTextureFromFileExA,
            D3DXCreateCubeTextureFromFileExW,
            D3DXCreateCubeTextureFromFileInMemory,
            D3DXCreateCubeTextureFromFileInMemoryEx,
            D3DXCreateCubeTextureFromResourceA,
            D3DXCreateCubeTextureFromResourceW,
            D3DXCreateCubeTextureFromResourceExA,
            D3DXCreateCubeTextureFromResourceExW,
            D3DXCreateVolumeTextureFromFileA,
            D3DXCreateVolumeTextureFromFileW,
            D3DXCreateVolumeTextureFromFileExA,
            D3DXCreateVolumeTextureFromFileExW,
            D3DXCreateVolumeTextureFromFileInMemory,
            D3DXCreateVolumeTextureFromFileInMemoryEx,
            D3DXCreateVolumeTextureFromResourceA,
            D3DXCreateVolumeTextureFromResourceW,
            D3DXCreateVolumeTextureFromResourceExA,
            D3DXCreateVolumeTextureFromResourceExW,
        );
        unsafe {
            let create: unsafe extern "win64" fn(
                *mut c_void,
                *const c_void,
                u32,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(
                crate::lookup("d3dx9_24", "D3DXCreateTextureFromFileInMemory").unwrap(),
            );
            assert_eq!(
                create(null_mut(), null(), 0, null_mut()),
                D3DERR_INVALIDCALL
            );
        }
    }

    fn put(data: &mut [u8], offset: usize, n: u32) {
        data[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
    }

    // Synthetic two-by-two DDS. Distinct faces, slices and file mips
    // expose wrong ordering and accidental regeneration of file levels.
    fn dds(kind: Kind, levels: u32) -> Vec<u8> {
        let mut buf = vec![0; 128];
        buf[..4].copy_from_slice(b"DDS ");
        let volume = kind == Kind::Volume;
        let cube = kind == Kind::Cube;
        let depth = if volume { 2 } else { 1 };
        let faces = if cube { 6 } else { 1 };
        let caps = if cube {
            0xfe00
        } else if volume {
            0x20_0000
        } else {
            0
        };
        for (off, value) in [
            (4, 124),
            (8, 0x2100f | if volume { 0x80_0000 } else { 0 }),
            (12, 2),
            (16, 2),
            (20, 8),
            (24, depth),
            (28, levels),
            (76, 32),
            (80, 0x41),
            (88, 32),
            (92, 0xff0000),
            (96, 0xff00),
            (100, 0xff),
            (104, 0xff00_0000),
            (108, 0x401008),
            (112, caps),
        ] {
            put(&mut buf, off, value);
        }
        for face in 0..faces {
            for z in 0..depth {
                for _ in 0..4 {
                    buf.extend_from_slice(&[10 + face, z as u8, 30, 255]);
                }
            }
            if levels == 2 {
                buf.extend_from_slice(&[210 + face, 101, 102, 255]);
            }
        }
        buf
    }

    #[test]
    fn source_defaults_skip_bits_and_truncation() {
        assert_eq!(mip_filter(D3DX_DEFAULT), (BOX, 0));
        assert_eq!(mip_filter(0x8380_0001), (1, 0));
        assert_eq!(mip_filter(0x7c04_0007), (0x40000 | BOX, 31));
        let mut data = dds(Kind::Cube, 2);
        let images = Images::decode(&data, Kind::Cube, 31).unwrap();
        assert_eq!(
            (images.info.Width, images.info.Height, images.info.MipLevels),
            (1, 1, 1)
        );
        assert_eq!(images.layers.len(), 6);
        for (face, mip) in images.layers.iter().enumerate() {
            assert_eq!(mip.bytes, [210 + face as u8, 101, 102, 255]);
        }
        let mut info = images.info;
        info.Width = 3;
        info.Height = 5;
        let mut request = Request::standard(Kind::Cube);
        assert_eq!(&request.initial(info)[..2], &[8, 8]);
        request.kind = Kind::Texture;
        request.dims = [FROM_FILE, NONPOW2, 1];
        assert_eq!(&request.initial(info)[..2], &[3, 5]);
        for end in 0..data.len() {
            assert!(
                Images::decode(&data[..end], Kind::Texture, 0).is_err(),
                "truncated at {end}"
            );
        }
        put(&mut data, 112, 0x7e00);
        assert!(Images::decode(&data, Kind::Cube, 0).is_err());
        let mut bad = dds(Kind::Volume, 1);
        put(&mut bad, 20, u32::MAX);
        assert!(Images::decode(&bad, Kind::Volume, 0).is_err());
        assert!(matches!(
            Images::decode(&dds(Kind::Texture, 1), Kind::Cube, 0),
            Err(E_FAIL)
        ));
        let huge = Parameters {
            kind: Kind::Volume,
            values: [u32::MAX, u32::MAX, u32::MAX, 1, 21],
            pool: MANAGED,
            usage: 0,
        };
        assert_eq!(huge.check_size(), Err(E_OUTOFMEMORY));
    }

    // A device and caller-owned resources with the documented COM slots.
    // Each level has a padded row stride, a padded slice and guard bytes.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Mip {
        table: *const usize,
        dims: [u32; 3],
        format: u32,
        refs: i32,
        locks: u32,
        unlocks: u32,
        nonlockable: bool,
        msaa: bool,
        fail_unlock: bool,
        bytes: [u8; 80],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Resource {
        table: *const usize,
        kind: u32,
        levels: u32,
        usage: u32,
        pool: u32,
        releases: u32,
        mips: [Mip; 12],
    }

    #[repr(C)]
    struct Device {
        table: *const usize,
        parent_refs: i32,
        creates: u32,
        updates: u32,
        update_hr: HRESULT,
        target: Resource,
        staging: Resource,
    }

    const FAIL: u64 = E_FAIL as u32 as u64;

    unsafe fn describe(m: Mip, out: u64, volume: bool) {
        let [width, height, depth] = m.dims;
        if volume {
            (out as *mut D3DVOLUME_DESC).write_unaligned(D3DVOLUME_DESC {
                format: m.format,
                width,
                height,
                depth,
                ..D3DVOLUME_DESC::default()
            });
        } else {
            (out as *mut D3DSURFACE_DESC).write_unaligned(D3DSURFACE_DESC {
                format: m.format,
                width,
                height,
                multi_sample_type: u32::from(m.msaa),
                ..D3DSURFACE_DESC::default()
            });
        }
    }

    unsafe extern "win64" fn sub<const SLOT: usize>(
        this: u64,
        a: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ptr = this as *mut Mip;
        let mut m = ptr.read_unaligned();
        let mut hr = 0;
        match SLOT {
            2 => m.refs -= 1,
            8 | 12 => describe(m, a, SLOT == 8),
            9 | 13 if m.nonlockable => return D3DERR_INVALIDCALL as u32 as u64,
            9 | 13 => {
                (a as *mut D3DLOCKED_BOX).write_unaligned(D3DLOCKED_BOX {
                    row_pitch: 12,
                    slice_pitch: 32,
                    bits: addr_of_mut!((*ptr).bytes).cast::<u8>().add(1).cast(),
                });
                m.locks += 1;
            }
            10 | 14 => {
                m.unlocks += 1;
                if m.fail_unlock {
                    hr = FAIL;
                }
            }
            _ => return FAIL,
        }
        ptr.write_unaligned(m);
        hr
    }

    unsafe extern "win64" fn resource<const SLOT: usize>(
        this: u64,
        a: u64,
        b: u64,
        c: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ptr = this as *mut Resource;
        let mut t = ptr.read_unaligned();
        match SLOT {
            2 => t.releases += 1,
            10 => return t.kind as u64,
            13 => return t.levels as u64,
            17 if a < t.levels as u64 => {
                describe(t.mips[a as usize], b, t.kind == D3DRTYPE_VOLUMETEXTURE)
            }
            18 => {
                let (face, index, out) = if t.kind == D3DRTYPE_CUBETEXTURE {
                    (a, b, c)
                } else {
                    (0, a, b)
                };
                if face >= 6 || index >= t.levels as u64 || out == 0 {
                    return FAIL;
                }
                let i = (face * 2 + index) as usize;
                t.mips[i].refs += 1;
                (out as *mut *mut Mip).write_unaligned(addr_of_mut!((*ptr).mips[i]));
            }
            _ => return FAIL,
        }
        ptr.write_unaligned(t);
        0
    }

    unsafe fn allocate(this: u64, kind: Kind, dims: [u32; 3], args: [u64; 6]) -> u64 {
        let [levels, usage, format, pool, out, shared] = args;
        if out == 0
            || shared != 0
            || !(1..=2).contains(&levels)
            || dims
                .iter()
                .any(|&n| n > if format == D3DFMT_DXT1 as u64 { 4 } else { 2 })
        {
            return FAIL;
        }
        let d = this as *mut Device;
        let count = addr_of_mut!((*d).creates);
        count.write_unaligned(count.read_unaligned() + 1);
        let ptr = if pool == SYSTEMMEM as u64 {
            addr_of_mut!((*d).staging)
        } else {
            addr_of_mut!((*d).target)
        };
        let mut t = ptr.read_unaligned();
        t.kind = kind as u32;
        t.levels = levels as u32;
        t.pool = pool as u32;
        t.usage = usage as u32;
        for (index, mip) in t.mips.iter_mut().enumerate() {
            mip.dims = scaled(dims, index as u32 % 2);
            mip.format = format as u32;
        }
        ptr.write_unaligned(t);
        (out as *mut *mut Resource).write_unaligned(ptr);
        0
    }

    unsafe extern "win64" fn make_2d(
        this: u64,
        w: u64,
        h: u64,
        n: u64,
        u: u64,
        f: u64,
        p: u64,
        out: u64,
        shared: u64,
    ) -> u64 {
        allocate(
            this,
            Kind::Texture,
            [w as u32, h as u32, 1],
            [n, u, f, p, out, shared],
        )
    }
    unsafe extern "win64" fn make_volume(
        this: u64,
        w: u64,
        h: u64,
        d: u64,
        n: u64,
        u: u64,
        f: u64,
        p: u64,
        out: u64,
        shared: u64,
    ) -> u64 {
        allocate(
            this,
            Kind::Volume,
            [w as u32, h as u32, d as u32],
            [n, u, f, p, out, shared],
        )
    }

    unsafe extern "win64" fn device<const SLOT: usize>(
        this: u64,
        a: u64,
        b: u64,
        c: u64,
        d: u64,
        e: u64,
        f: u64,
        g: u64,
    ) -> u64 {
        let dev = this as *mut Device;
        let refs = addr_of_mut!((*dev).parent_refs);
        match SLOT {
            2 => refs.write_unaligned(refs.read_unaligned() - 1),
            6 => {
                refs.write_unaligned(refs.read_unaligned() + 1);
                (a as *mut *mut Device).write_unaligned(dev);
            }
            7 => (a as *mut D3DCAPS9).write_unaligned(D3DCAPS9 {
                max_texture_width: 8,
                max_texture_height: 8,
                max_volume_extent: 8,
                texture_caps: 0x1e800,
                caps2: 0x6000_0000,
                ..D3DCAPS9::default()
            }),
            8 => (b as *mut D3DDISPLAYMODE).write_unaligned(D3DDISPLAYMODE {
                width: 640,
                height: 480,
                format: 22,
                refresh_rate: 60,
            }),
            9 => (a as *mut u32).write_unaligned(0),
            10 if matches!(f, 20..=22 | 32) || f == D3DFMT_DXT1 as u64 => {}
            25 => {
                return allocate(
                    this,
                    Kind::Cube,
                    [a as u32, a as u32, 1],
                    [b, c, d, e, f, g],
                )
            }
            31 => {
                if a != addr_of_mut!((*dev).staging) as u64
                    || b != addr_of_mut!((*dev).target) as u64
                {
                    return FAIL;
                }
                let calls = addr_of_mut!((*dev).updates);
                calls.write_unaligned(calls.read_unaligned() + 1);
                let hr = addr_of_mut!((*dev).update_hr).read_unaligned();
                if hr < 0 {
                    return hr as u32 as u64;
                }
                let stage = (a as *const Resource).read_unaligned();
                let mut target = (b as *const Resource).read_unaligned();
                for (dst, src) in target.mips.iter_mut().zip(stage.mips) {
                    dst.bytes = src.bytes;
                }
                (b as *mut Resource).write_unaligned(target);
            }
            _ => return FAIL,
        }
        0
    }

    fn fixture() -> Device {
        macro_rules! table {
            ($len:expr; $($slot:literal => $method:expr),+ $(,)?) => {{
                static TABLE:OnceLock<[usize;$len]>=OnceLock::new();
                TABLE.get_or_init(|| {
                    let mut v=[0;$len];
                    $(v[$slot]=$method as *const () as usize;)+
                    crate::com::register_vtable(v)
                }).as_ptr()
            }}
        }
        let mip = Mip {
            table: table!(15;2=>sub::<2>,8=>sub::<8>,9=>sub::<9>,10=>sub::<10>,
                        12=>sub::<12>,13=>sub::<13>,14=>sub::<14>),
            dims: [0; 3],
            format: 0,
            refs: 0,
            locks: 0,
            unlocks: 0,
            nonlockable: false,
            msaa: false,
            fail_unlock: false,
            bytes: [0xcd; 80],
        };
        let target = Resource {
            table: table!(19;2=>resource::<2>,10=>resource::<10>,13=>resource::<13>,
                        17=>resource::<17>,18=>resource::<18>),
            kind: 0,
            levels: 0,
            usage: 0,
            pool: 0,
            releases: 0,
            mips: [mip; 12],
        };
        Device {
            table: table!(32;2=>device::<2>,6=>device::<6>,7=>device::<7>,8=>device::<8>,
                         9=>device::<9>,10=>device::<10>,23=>make_2d,24=>make_volume,
                         25=>device::<25>,31=>device::<31>),
            parent_refs: 0,
            creates: 0,
            updates: 0,
            update_hr: S_OK,
            target,
            staging: target,
        }
    }

    fn balanced(d: &Device) {
        assert_eq!(d.parent_refs, 0);
        for mip in d.target.mips.iter().chain(&d.staging.mips) {
            assert_eq!(mip.refs, 0);
            assert_eq!(mip.locks, mip.unlocks);
        }
    }

    #[test]
    fn unaligned_outputs_color_key_and_generated_mip() {
        unsafe {
            let mut d = fixture();
            let mut data = vec![0xcd];
            data.extend_from_slice(&dds(Kind::Texture, 1));
            let mut info = [0xcd; 30];
            let mut palette = [[0x5a; 4]; 256];
            let mut bytes = [0xcd; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            let metadata = info.as_mut_ptr().add(1).cast::<D3DXIMAGE_INFO>();
            let high = 0xa5a5_1234_0000_0000usize;
            let hr = D3DXCreateTextureFromFileInMemoryEx(
                addr_of_mut!(d).cast(),
                data.as_ptr().add(1).cast(),
                (data.len() - 1) as u32,
                FROM_FILE,
                FROM_FILE,
                2,
                0,
                21,
                high | 1,
                high | 2,
                high | 5,
                high | 0xff1e000a,
                metadata,
                palette.as_mut_ptr(),
                out,
            );
            assert_eq!(hr, S_OK);
            assert_eq!(out.read_unaligned(), addr_of_mut!(d.target).cast());
            assert_eq!(
                (bytes[0], bytes[9], info[0], info[29]),
                (0xcd, 0xcd, 0xcd, 0xcd)
            );
            let metadata = metadata.read_unaligned();
            assert_eq!(
                (
                    metadata.Width,
                    metadata.Height,
                    metadata.MipLevels,
                    metadata.Format
                ),
                (2, 2, 1, 21)
            );
            assert_eq!(palette, [[0x5a; 4]; 256]);
            assert_eq!(
                (d.target.levels, d.target.pool, d.target.releases),
                (2, MANAGED, 0)
            );
            let top = d.target.mips[0];
            assert_eq!(&top.bytes[1..9], &[0; 8]);
            assert_eq!(&top.bytes[9..13], &[0xcd; 4]);
            assert_eq!(&top.bytes[13..21], &[0; 8]);
            assert_eq!(&d.target.mips[1].bytes[1..5], &[0; 4]);
            balanced(&d);
            crate::com::com_call_release(out.read_unaligned());
            assert_eq!(d.target.releases, 1);
        }
    }

    #[test]
    fn cube_loads_each_face_and_preserves_file_mips() {
        unsafe {
            for mips in [1, 2] {
                let mut d = fixture();
                let data = dds(Kind::Cube, mips);
                let mut out = null_mut();
                assert_eq!(
                    D3DXCreateCubeTextureFromFileInMemory(
                        addr_of_mut!(d).cast(),
                        data.as_ptr().cast(),
                        data.len() as u32,
                        &mut out
                    ),
                    S_OK
                );
                assert_eq!(out, addr_of_mut!(d.target).cast());
                assert_eq!((d.target.kind, d.target.levels), (D3DRTYPE_CUBETEXTURE, 2));
                for face in 0..6 {
                    let top = [10 + face, 0, 30, 255];
                    let lower = if mips == 2 {
                        [210 + face, 101, 102, 255]
                    } else {
                        top
                    };
                    let index = face as usize * 2;
                    assert_eq!(&d.target.mips[index].bytes[1..5], &top);
                    assert_eq!(&d.target.mips[index + 1].bytes[1..5], &lower);
                }
                balanced(&d);
                crate::com::com_call_release(out);
                assert_eq!(d.target.releases, 1);
            }
        }
    }

    #[test]
    fn volume_slices_and_skipped_mips_have_independent_pitches() {
        unsafe {
            let data = dds(Kind::Volume, 2);
            for skip in [0, 1, 31] {
                let mut d = fixture();
                let mut out = null_mut();
                let mut info = D3DXIMAGE_INFO::default();
                let high = 0xbade_1234_0000_0000usize;
                assert_eq!(
                    D3DXCreateVolumeTextureFromFileInMemoryEx(
                        addr_of_mut!(d).cast(),
                        data.as_ptr().cast(),
                        data.len() as u32,
                        FROM_FILE,
                        FROM_FILE,
                        FROM_FILE,
                        FROM_FILE,
                        0,
                        high | 21,
                        high | 1,
                        high | 2,
                        high | (skip << 26) | 2,
                        high,
                        &mut info,
                        null_mut(),
                        &mut out
                    ),
                    S_OK
                );
                assert_eq!(out, addr_of_mut!(d.target).cast());
                let n = if skip == 0 { 2 } else { 1 };
                assert_eq!(
                    (info.Width, info.Height, info.Depth, info.MipLevels),
                    (n, n, n, n)
                );
                assert_eq!(d.target.levels, n);
                if skip == 0 {
                    let top = d.target.mips[0];
                    assert_eq!(&top.bytes[1..5], &[10, 0, 30, 255]);
                    assert_eq!(&top.bytes[33..37], &[10, 1, 30, 255]);
                    assert_eq!(&top.bytes[21..33], &[0xcd; 12]);
                }
                assert_eq!(
                    &d.target.mips[n as usize - 1].bytes[1..5],
                    &[210, 101, 102, 255]
                );
                balanced(&d);
                crate::com::com_call_release(out);
            }
        }
    }

    #[test]
    fn indexed_source_defaults_to_expanded_colors_but_from_file_is_exact() {
        let info = D3DXIMAGE_INFO {
            Width: 2,
            Height: 2,
            Depth: 1,
            MipLevels: 1,
            Format: D3DFMT_P8,
            ..D3DXIMAGE_INFO::default()
        };
        let mut req = Request::standard(Kind::Texture);
        assert_eq!(req.initial(info)[4], D3DFMT_A8R8G8B8);
        req.format = D3DX_DEFAULT;
        assert_eq!(req.initial(info)[4], D3DFMT_A8R8G8B8);
        req.format = FROM_FILE;
        assert_eq!(req.initial(info)[4], D3DFMT_P8);
        req.format = D3DFMT_R5G6B5;
        assert_eq!(req.initial(info)[4], D3DFMT_R5G6B5);
    }

    #[test]
    fn indexed_dib_preserves_palette_and_transparency() {
        unsafe {
            let mut dib = vec![0u8; 40];
            for (off, val) in [(0, 40), (4, 2), (8, 1), (12, 0x80001), (32, 2)] {
                put(&mut dib, off, val);
            }
            dib.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0, 0, 1, 0, 0]);
            let mut d = fixture();
            let mut palette = [[0xcd; 4]; 256];
            let mut out = null_mut();
            let mut info = D3DXIMAGE_INFO::default();
            let mut upload = |src: &[u8]| {
                D3DXCreateTextureFromFileInMemoryEx(
                    addr_of_mut!(d).cast(),
                    src.as_ptr().cast(),
                    src.len() as u32,
                    0,
                    0,
                    1,
                    0,
                    0,
                    1,
                    2,
                    5,
                    0xffff0000,
                    &mut info,
                    palette.as_mut_ptr(),
                    &mut out,
                )
            };
            assert_eq!(upload(&dib), S_OK);
            assert_eq!(info.ImageFileFormat, D3DXIFF_DIB);
            assert_eq!(
                palette[..3],
                [[255, 0, 0, 255], [0, 0, 255, 255], [0xcd; 4]]
            );
            assert_eq!(d.target.mips[0].format, D3DFMT_A8R8G8B8);
            assert_eq!(&d.target.mips[0].bytes[1..9], &[0, 0, 0, 0, 255, 0, 0, 255]);
            balanced(&d);
            crate::com::com_call_release(out);
            dib[49] = 2;
            assert!(matches!(
                Images::decode(&dib, Kind::Texture, 0),
                Err(D3DXERR_INVALIDDATA)
            ));
        }
    }

    #[test]
    fn default_pool_lock_and_staging_upload_cleanup() {
        unsafe {
            for (blocked, update_hr) in [(false, S_OK), (true, S_OK), (true, E_FAIL)] {
                let data = dds(Kind::Texture, 2);
                let mut d = fixture();
                d.target.mips[0].nonlockable = blocked;
                d.update_hr = update_hr;
                let mut out = null_mut();
                let mut info = D3DXIMAGE_INFO {
                    Width: 999,
                    ..D3DXIMAGE_INFO::default()
                };
                let hr = D3DXCreateTextureFromFileInMemoryEx(
                    addr_of_mut!(d).cast(),
                    data.as_ptr().cast(),
                    data.len() as u32,
                    2,
                    2,
                    2,
                    1,
                    21,
                    0,
                    1,
                    5,
                    0,
                    &mut info,
                    null_mut(),
                    &mut out,
                );
                assert_eq!(hr, update_hr);
                assert_eq!(d.updates, u32::from(blocked));
                assert_eq!(d.creates, 1 + u32::from(blocked));
                assert_eq!(d.staging.releases, u32::from(blocked));
                assert_eq!((d.target.pool, d.target.usage), (0, 1));
                if blocked {
                    assert_eq!((d.staging.pool, d.staging.usage), (2, 0));
                }
                if hr == S_OK {
                    assert_eq!(info.Width, 2);
                    assert_eq!(&d.target.mips[0].bytes[1..5], &[10, 0, 30, 255]);
                    assert_eq!(&d.target.mips[1].bytes[1..5], &[210, 101, 102, 255]);
                    crate::com::com_call_release(out);
                } else {
                    assert!(out.is_null());
                    assert_eq!(info.Width, 999);
                }
                balanced(&d);
                assert_eq!(d.target.releases, 1);
            }
        }
    }

    #[test]
    fn errors_release_partial_results_without_publishing() {
        unsafe {
            let data = dds(Kind::Cube, 2);
            for msaa in [true, false] {
                let mut d = fixture();
                d.target.mips[10].msaa = msaa;
                d.target.mips[10].fail_unlock = !msaa;
                let mut out = 1usize as *mut c_void;
                let hr = D3DXCreateCubeTextureFromFileInMemory(
                    addr_of_mut!(d).cast(),
                    data.as_ptr().cast(),
                    data.len() as u32,
                    &mut out,
                );
                assert_eq!(hr, if msaa { D3DERR_INVALIDCALL } else { E_FAIL });
                assert!(out.is_null());
                assert_eq!(d.target.releases, 1);
                assert_eq!(d.target.mips[11].locks, 0);
                assert_eq!(d.target.mips[10].locks, u32::from(!msaa));
                balanced(&d);
            }
            let mut d = fixture();
            let dev = addr_of_mut!(d).cast();
            let mut out = 1usize as *mut c_void;
            let ptr = data.as_ptr().cast();
            let len = data.len() as u32;
            assert_eq!(
                D3DXCreateTextureFromFileInMemoryEx(
                    dev,
                    ptr,
                    len,
                    0,
                    0,
                    1,
                    0,
                    21,
                    1,
                    0,
                    1,
                    0,
                    null_mut(),
                    null_mut(),
                    &mut out
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out as usize, 1);
            assert_eq!(
                D3DXCreateTextureFromFileInMemory(dev, ptr, 0, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXCreateTextureFromFileA(dev, null(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXCreateTextureFromFileInMemory(dev, ptr, len - 1, &mut out),
                D3DXERR_INVALIDDATA
            );
            assert!(out.is_null());
            assert_eq!(
                D3DXCreateTextureFromResourceW(dev, null_mut(), null(), &mut out),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(
                D3DXCreateTextureFromFileInMemoryEx(
                    dev,
                    ptr,
                    len,
                    0,
                    0,
                    1,
                    DYNAMIC,
                    21,
                    1,
                    1,
                    1,
                    0,
                    null_mut(),
                    null_mut(),
                    &mut out
                ),
                D3DERR_INVALIDCALL
            );
            let mut oversized = dds(Kind::Texture, 1);
            put(&mut oversized, 16, 9);
            put(&mut oversized, 20, 36);
            oversized.resize(128 + 72, 0);
            assert_eq!(
                D3DXCreateTextureFromFileInMemoryEx(
                    dev,
                    oversized.as_ptr().cast(),
                    oversized.len() as u32,
                    FROM_FILE,
                    0,
                    1,
                    0,
                    21,
                    1,
                    1,
                    1,
                    0,
                    null_mut(),
                    null_mut(),
                    &mut out
                ),
                D3DERR_NOTAVAILABLE
            );
            assert_eq!(d.creates, 0);
            balanced(&d);
        }
    }

    #[test]
    fn resized_dxt_output_reencodes_generated_mips_and_applies_color_key() {
        unsafe {
            for key in [0, 0xff1e_000a] {
                let mut d = fixture();
                let data = dds(Kind::Texture, 1);
                let mut out = null_mut();
                assert_eq!(
                    D3DXCreateTextureFromFileInMemoryEx(
                        addr_of_mut!(d).cast(),
                        data.as_ptr().cast(),
                        data.len() as u32,
                        4,
                        4,
                        2,
                        0,
                        D3DFMT_DXT1,
                        1,
                        2,
                        5,
                        key,
                        null_mut(),
                        null_mut(),
                        &mut out
                    ),
                    S_OK
                );
                for mip in &d.target.mips[..2] {
                    assert_eq!(mip.format, D3DFMT_DXT1);
                    assert_eq!((mip.bytes[0], mip.bytes[9]), (0xcd, 0xcd));
                    let pixel = super::super::dxt::dxt_pixel(D3DFMT_DXT1, &mip.bytes[1..9], 0)
                        .map(|v| (v * 255.).round() as u8);
                    if key == 0 {
                        assert!(pixel[0].abs_diff(30) <= 5 && pixel[2].abs_diff(10) <= 5);
                        assert_eq!((pixel[1], pixel[3]), (0, 255));
                    } else {
                        assert_eq!(pixel, [0; 4]);
                    }
                }
                balanced(&d);
                crate::com::com_call_release(out);
            }
        }
    }

    #[test]
    fn indexed_dds_expands_every_face_mip_and_depth_slice() {
        for kind in [Kind::Texture, Kind::Cube, Kind::Volume] {
            for alpha in [false, true] {
                let mut data = dds(kind, 2);
                data.truncate(128);
                let unit = if alpha { 2 } else { 1 };
                put(&mut data, 20, 2 * unit + 1); // padded top-level rows
                put(&mut data, 80, if alpha { 0x21 } else { 0x20 });
                put(&mut data, 88, 8 * unit);
                for offset in [92, 96, 100, 104] {
                    put(&mut data, offset, 0);
                }
                if alpha {
                    put(&mut data, 104, 0xff00);
                }
                for i in 0..=255u8 {
                    data.extend_from_slice(&[i, 5, 9, 250]);
                }
                let depth = if kind == Kind::Volume { 2 } else { 1 };
                let faces = if kind == Kind::Cube { 6 } else { 1 };
                for f in 0..faces {
                    for z in 0..depth {
                        for y in 0..2 {
                            for x in 0..2 {
                                let value = 12 * f + z * 4 + y * 2 + x;
                                data.push(value);
                                if alpha {
                                    data.push(value + 10);
                                }
                            }
                            data.push(239);
                        }
                    }
                    data.push(f + 128);
                    if alpha {
                        data.push(75);
                    }
                }
                let images = Images::decode(&data, kind, 0).unwrap();
                let format = if alpha { D3DFMT_A8P8 } else { D3DFMT_P8 };
                assert_eq!(images.info.Format, format);
                assert_eq!(images.palette.len(), 256);
                assert_eq!(images.palette[193], [193, 5, 9, 250]);
                assert_eq!(
                    Request::standard(kind).initial(images.info)[4],
                    D3DFMT_A8R8G8B8
                );
                let skipped = Images::decode(&data, kind, 1).unwrap();
                assert_eq!(skipped.layers.len(), faces as usize);
                assert_eq!(skipped.palette, images.palette);
                assert_eq!(
                    (
                        skipped.info.Width,
                        skipped.info.Depth,
                        skipped.info.MipLevels
                    ),
                    (1, 1, 1)
                );
                for f in 0..faces {
                    let top = &images.layers[2 * f as usize];
                    assert_eq!((top.pitch, top.slice_pitch), (8, 16));
                    assert_eq!(top.format, D3DFMT_A8B8G8R8);
                    for i in 0..4 * depth {
                        let v = f * 12 + i;
                        let start = i as usize * 4;
                        assert_eq!(
                            &top.bytes[start..start + 4],
                            &[v, 5, 9, if alpha { v + 10 } else { 250 }]
                        );
                    }
                    let mip = &images.layers[2 * f as usize + 1];
                    assert_eq!(mip.bytes, [f + 128, 5, 9, if alpha { 75 } else { 250 }]);
                    assert_eq!(skipped.layers[f as usize].bytes, mip.bytes);
                }
                if kind == Kind::Texture {
                    unsafe {
                        let mut d = fixture();
                        let mut out = null_mut();
                        let mut palette = [[0; 4]; 256];
                        let mut info = D3DXIMAGE_INFO::default();
                        assert_eq!(
                            D3DXCreateTextureFromFileInMemoryEx(
                                addr_of_mut!(d).cast(),
                                data.as_ptr().cast(),
                                data.len() as u32,
                                0,
                                0,
                                2,
                                0,
                                0,
                                1,
                                2,
                                5,
                                0,
                                &mut info,
                                palette.as_mut_ptr(),
                                &mut out
                            ),
                            S_OK
                        );
                        assert_eq!(info.Format, format);
                        assert_eq!(palette[193], [193, 5, 9, 250]);
                        let mip = &d.target.mips[1];
                        assert_eq!(mip.format, D3DFMT_A8R8G8B8);
                        assert_eq!(&mip.bytes[1..5], &[9, 5, 128, if alpha { 75 } else { 250 }]);
                        balanced(&d);
                        crate::com::com_call_release(out);
                    }
                }
                if kind == Kind::Cube {
                    put(&mut data, 112, 0xfa00);
                    assert!(matches!(
                        Images::decode(&data, kind, 0),
                        Err(D3DXERR_INVALIDDATA)
                    ));
                    put(&mut data, 112, 0xfe00);
                }
                data.pop();
                assert!(matches!(
                    Images::decode(&data, kind, 1),
                    Err(D3DXERR_INVALIDDATA)
                ));
            }
        }
    }
}
