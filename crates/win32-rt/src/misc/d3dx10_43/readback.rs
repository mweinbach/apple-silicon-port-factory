//! CPU mappings of caller-supplied D3D10 and D3D11 Texture2D arrays. ABI
//! and vtable layouts follow Wine 12 d3d10.idl and d3d11.idl.
//! Readable arrays map directly. For other textures we reuse one staging
//! slice with just the requested mip levels, on the caller's own device.
//! Writes always require a caller-provided CPU-writable staging surface.

use super::texture::{is_block_compressed as is_bc_dxgi_format, surface_pitch, LIMIT};
use crate::d3d11::types::{cpu_access, map_type, usage, D3D11_MAPPED_SUBRESOURCE};
use crate::kernel32::memory::inaccessible;
use crate::misc::d3d10core::{D3D10_MAPPED_TEXTURE2D, D3D10_TEXTURE2D_DESC as Desc};
use crate::misc::d3dx9_43::{
    checked_method,
    image::{
        max_mip_levels, DecodedSubresource, D3D11_RESOURCE_DIMENSION_TEXTURE1D,
        D3D11_RESOURCE_DIMENSION_TEXTURE2D, D3D11_RESOURCE_DIMENSION_TEXTURE3D,
        D3D11_RESOURCE_MISC_TEXTURECUBE,
    },
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HRESULT};
use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr::{addr_of, addr_of_mut, null_mut};

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;

#[derive(Clone, Copy)]
pub(super) enum Api {
    Ten,
    Eleven(Object),
}

unsafe fn method(obj: Object, slot: usize) -> Hr<usize> {
    checked_method(obj, slot).map_err(|_| E_INVALIDARG)
}

// GetDevice and CreateTexture2D each return an owned reference. Retain
// the checked Release address across the subsequent foreign calls.
pub(in crate::misc) struct Owned {
    pub(in crate::misc) object: Object,
    release: usize,
}

impl Owned {
    pub(in crate::misc) unsafe fn take(object: Object) -> Hr<Self> {
        let release = method(object, 2).map_err(|_| E_FAIL)?;
        Ok(Self { object, release })
    }

    pub(super) unsafe fn duplicate(&self) -> Hr<Self> {
        // A detached reference has to be releasable through the public
        // vtable. Recheck it across a potentially reentrant AddRef.
        let add_ref = method(self.object, 1)?;
        if method(self.object, 2)? != self.release {
            return Err(E_INVALIDARG);
        }
        crate::call_guest8(add_ref, self.object as u64, 0, 0, 0, 0, 0, 0, 0);
        let retained = Self {
            object: self.object,
            release: self.release,
        };
        if method(self.object, 2)? != self.release {
            return Err(E_INVALIDARG);
        }
        Ok(retained)
    }

    pub(super) fn into_raw(self) -> Object {
        let result = self.object;
        std::mem::forget(self);
        result
    }

    pub(in crate::misc) unsafe fn device(child: Object) -> Hr<Self> {
        let mut device = null_mut();
        crate::call_guest8(
            method(child, 3)?,
            child as u64,
            addr_of_mut!(device) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        Self::take(device)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            crate::call_guest8(self.release, self.object as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

// ID3D11Device::GetFeatureLevel. Only consult the device for automatic
// mipmap generation of formats above the minimum feature level.
pub(super) unsafe fn feature_level11(texture: Object) -> Hr<u32> {
    let device = Owned::device(texture)?;
    let get = method(device.object, 37)?;
    Ok(crate::call_guest8(get, device.object as u64, 0, 0, 0, 0, 0, 0, 0) as u32)
}

struct Staging {
    face: Owned,
    device: Owned,
}

impl Api {
    pub(super) unsafe fn describe_resource(self, texture: Object) -> Hr<Desc> {
        // Both ID3D10Resource and ID3D11Resource place GetType at slot 7.
        // GetDesc has a dimension-specific layout, so never guess that slot.
        let mut dimension = 0u32;
        crate::call_guest8(
            method(texture, 7)?,
            texture as u64,
            std::ptr::addr_of_mut!(dimension) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        match dimension {
            D3D11_RESOURCE_DIMENSION_TEXTURE2D => {}
            D3D11_RESOURCE_DIMENSION_TEXTURE1D | D3D11_RESOURCE_DIMENSION_TEXTURE3D => {
                log::warn!("D3DX10/11 requires a 2D texture, got resource dimension {dimension}");
                return Err(E_NOTIMPL);
            }
            _ => return Err(E_INVALIDARG),
        }
        let desc = self.describe(texture)?;
        self.valid_shape(desc).then_some(desc).ok_or(E_INVALIDARG)
    }

    fn valid_shape(self, desc: Desc) -> bool {
        // D3D10_REQ_TEXTURE2D_* and D3D11_REQ_TEXTURE2D_* from the SDK.
        let (edge, slices) = match self {
            Api::Ten => (8192, 512),
            Api::Eleven(_) => (16384, 2048),
        };
        desc.width > 0
            && desc.height > 0
            && desc.width.max(desc.height) <= edge
            && (1..=slices).contains(&desc.array_size)
            && (1..=max_mip_levels(desc.width, desc.height, 1)).contains(&desc.mip_levels)
            && (desc.misc_flags & D3D11_RESOURCE_MISC_TEXTURECUBE == 0
                || (desc.width == desc.height && desc.array_size % 6 == 0))
    }

    // Both APIs expose the same 44-byte TEXTURE2D_DESC. Map and Unmap
    // are methods of the texture in D3D10 and of the context in D3D11.
    pub(super) unsafe fn describe(self, texture: Object) -> Hr<Desc> {
        let slot = match self {
            Self::Ten => 12,
            Self::Eleven(_) => 10,
        };
        let mut desc = Desc::default();
        crate::call_guest8(
            method(texture, slot)?,
            texture as u64,
            addr_of_mut!(desc) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        Ok(desc)
    }

    unsafe fn staging(self, texture: Object, desc: Desc, levels: u32) -> Hr<Staging> {
        let device = Owned::device(texture)?;
        let slot = match self {
            Self::Ten => 73,
            Self::Eleven(context) => {
                // CopySubresourceRegion is void, so detect a foreign device
                // before queueing an operation that would silently fail.
                if Owned::device(context)?.object != device.object {
                    return Err(E_INVALIDARG);
                }
                5
            }
        };
        let requested = Desc {
            mip_levels: levels,
            array_size: 1,
            usage: usage::STAGING,
            bind_flags: 0,
            cpu_access_flags: cpu_access::READ,
            misc_flags: 0,
            ..desc
        };
        let mut temp: Object = null_mut();
        let hr = crate::call_guest8(
            method(device.object, slot)?,
            device.object as u64,
            addr_of!(requested) as u64,
            0,
            addr_of_mut!(temp) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            // COM out pointers confer ownership only on success.
            return Err(hr);
        }
        let face = Owned::take(temp)?;
        if face.object == texture || self.describe(face.object)? != requested {
            return Err(E_FAIL);
        }
        Ok(Staging { face, device })
    }

    unsafe fn copy_level(
        self,
        source: Object,
        subresource: u32,
        stage: &Staging,
        level: u32,
    ) -> Hr<()> {
        let (copier, slot) = match self {
            Self::Ten => (stage.device.object, 32),
            Self::Eleven(context) => (context, 46),
        };
        // CopySubresourceRegion(dst, dstSub, x, y, z, src, srcSub, box).
        // A null source box copies the complete matching mip level.
        crate::call_guest9(
            method(copier, slot)?,
            [
                copier as u64,
                stage.face.object as u64,
                level as u64,
                0,
                0,
                0,
                source as u64,
                subresource as u64,
                0,
            ],
        )
        .ok_or(E_FAIL)?;
        Ok(())
    }

    unsafe fn map(self, texture: Object, sub: u32, mode: u32) -> Hr<RawMapping> {
        let (object, slot, first, second) = match self {
            Self::Ten => (texture, 10, sub as u64, 0),
            Self::Eleven(context) => (context, 14, texture as u64, sub as u64),
        };
        let map = method(object, slot)?;
        let unmap = method(object, slot + 1)?;
        let (hr, data, pitch) = match self {
            Self::Ten => {
                let mut rect = D3D10_MAPPED_TEXTURE2D {
                    data: null_mut(),
                    row_pitch: 0,
                };
                let hr = crate::call_guest8(
                    map,
                    object as u64,
                    first,
                    mode as u64,
                    0,
                    addr_of_mut!(rect) as u64,
                    0,
                    0,
                    0,
                ) as HRESULT;
                (hr, rect.data, rect.row_pitch)
            }
            Self::Eleven(_) => {
                let mut rect = D3D11_MAPPED_SUBRESOURCE {
                    pData: null_mut(),
                    RowPitch: 0,
                    DepthPitch: 0,
                };
                let hr = crate::call_guest8(
                    map,
                    object as u64,
                    first,
                    second,
                    mode as u64,
                    0,
                    addr_of_mut!(rect) as u64,
                    0,
                    0,
                ) as HRESULT;
                (hr, rect.pData, rect.RowPitch)
            }
        };
        if hr < 0 {
            return Err(hr);
        }
        Ok(RawMapping {
            data: data.cast(),
            pitch: pitch as usize,
            object,
            unmap,
            first,
            second,
        })
    }
}

// A successful Map must be paired with Unmap even if a pitch or pixel
// pointer is unusable. No mapped pointers survive the current level.
struct RawMapping {
    data: *mut u8,
    pitch: usize,
    object: Object,
    unmap: usize,
    first: u64,
    second: u64,
}

impl Drop for RawMapping {
    fn drop(&mut self) {
        unsafe {
            crate::call_guest8(
                self.unmap,
                self.object as u64,
                self.first,
                self.second,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }
}

impl RawMapping {
    fn validate(&self, layout: &Layout, write: bool) -> Hr<usize> {
        if self.data.is_null() || self.pitch < layout.row {
            return Err(E_FAIL);
        }
        let span = (layout.rows - 1)
            .checked_mul(self.pitch)
            .and_then(|n| n.checked_add(layout.row))
            .ok_or(E_FAIL)?;
        if span > LIMIT || inaccessible(self.data as usize, span, write).is_some() {
            return Err(E_FAIL);
        }
        Ok(span)
    }
}

struct Layout {
    row: usize,
    rows: usize,
}

impl Layout {
    fn new(desc: Desc, level: u32) -> Hr<Self> {
        let width = (desc.width >> level).max(1);
        let height = (desc.height >> level).max(1);
        let (row, _) = surface_pitch(desc.format, width, 1)?;
        let rows = if is_bc_dxgi_format(desc.format) {
            height.div_ceil(4)
        } else {
            height
        };
        Ok(Self {
            row: row as usize,
            rows: rows as usize,
        })
    }
}

pub(super) struct Reader {
    api: Api,
    texture: Object,
    desc: Desc,
    levels: u32,
    stage: Option<Staging>,
}

impl Api {
    fn validate(self, texture: Object, desc: Desc, levels: u32) -> Hr<()> {
        if texture.is_null() || matches!(self, Self::Eleven(ctx) if ctx.is_null()) {
            return Err(E_INVALIDARG);
        }
        let direct = desc.cpu_access_flags & cpu_access::READ != 0;
        if !self.valid_shape(desc)
            || desc.sample_desc.count != 1
            || desc.sample_desc.quality != 0
            || levels == 0
            || levels > desc.mip_levels
            || desc.usage > usage::STAGING
            || (direct && desc.usage != usage::STAGING)
        {
            return Err(E_FAIL);
        }
        // Check the logical plane sizes before asking the device to allocate.
        // Recheck the actual row pitches after each successful Map.
        let mut budget = LIMIT;
        for level in 0..levels {
            let layout = Layout::new(desc, level)?;
            budget = budget
                .checked_sub(layout.row * layout.rows)
                .ok_or(E_OUTOFMEMORY)?;
        }
        Ok(())
    }

    // Pass the unmodified result of describe(). Borrow the source and
    // context for the lifetime of the reader and its mappings.
    pub(super) unsafe fn readback(self, texture: Object, desc: Desc, levels: u32) -> Hr<Reader> {
        self.validate(texture, desc, levels)?;
        let direct = desc.cpu_access_flags & cpu_access::READ != 0;
        let stage = if direct {
            None
        } else {
            Some(self.staging(texture, desc, levels)?)
        };
        Ok(Reader {
            api: self,
            texture,
            desc,
            levels,
            stage,
        })
    }
}

impl Reader {
    // Snapshot once and unmap before the next foreign call. D3DX level
    // generation and in-place texture copies cannot retain this Map.
    pub(super) unsafe fn read(&mut self, slice: u32, level: u32) -> Hr<DecodedSubresource> {
        let view = self.map(slice, level)?;
        let stride = view.layout.row;
        let size = stride * view.rows();
        let mut data = Vec::new();
        data.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
        for y in 0..view.rows() {
            data.extend_from_slice(view.row(y));
        }
        Ok(DecodedSubresource {
            data,
            row_pitch: stride as u32,
            slice_pitch: size as u32,
        })
    }

    pub(super) unsafe fn map(&mut self, slice: u32, level: u32) -> Hr<Mapping<'_>> {
        if slice >= self.desc.array_size || level >= self.levels {
            return Err(E_INVALIDARG);
        }
        let layout = Layout::new(self.desc, level)?;
        let sub = slice * self.desc.mip_levels + level;
        let raw = if let Some(stage) = &self.stage {
            self.api.copy_level(self.texture, sub, stage, level)?;
            self.api.map(stage.face.object, level, map_type::READ)?
        } else {
            self.api.map(self.texture, sub, map_type::READ)?
        };
        raw.validate(&layout, false)?;
        Ok(Mapping {
            raw,
            layout,
            borrow: PhantomData,
        })
    }
}

// Borrow the reader exclusively so a second copy cannot overwrite an
// outstanding mapping. Row views exclude padding, even on the last row.
pub(super) struct Mapping<'a> {
    raw: RawMapping,
    layout: Layout,
    borrow: PhantomData<&'a mut Reader>,
}

impl Mapping<'_> {
    pub(super) fn rows(&self) -> usize {
        self.layout.rows
    }

    pub(super) fn row(&self, y: usize) -> &[u8] {
        assert!(y < self.rows());
        unsafe {
            std::slice::from_raw_parts(self.raw.data.add(y * self.raw.pitch), self.layout.row)
        }
    }
}

// Writes never queue a GPU upload. Render the complete plane to private
// memory first, then take one write lock and copy only the active pixels.
pub(super) struct Writer {
    api: Api,
    texture: Object,
    desc: Desc,
}

impl Api {
    pub(super) fn writer(self, texture: Object, desc: Desc) -> Hr<Writer> {
        self.validate(texture, desc, desc.mip_levels)?;
        if desc.usage != usage::STAGING
            || desc.cpu_access_flags & cpu_access::WRITE == 0
            || desc.bind_flags != 0
        {
            log::warn!(
                "D3DX10/11 requires CPU-writable staging output, got usage {} and CPU access {:#x}",
                desc.usage,
                desc.cpu_access_flags
            );
            return Err(E_INVALIDARG);
        }
        Ok(Writer {
            api: self,
            texture,
            desc,
        })
    }
}

impl Writer {
    pub(super) unsafe fn write(&mut self, slice: u32, level: u32, pixels: &[u8]) -> Hr<()> {
        self.upload(slice, level, None, pixels)
    }

    // Offsets and strides are bytes horizontally and physical rows
    // vertically. A BC row spans four texel rows, including at the edge.
    pub(super) unsafe fn write_region(
        &mut self,
        slice: u32,
        level: u32,
        x_bytes: usize,
        y_rows: usize,
        row_bytes: usize,
        pixels: &[u8],
    ) -> Hr<()> {
        self.upload(slice, level, Some((x_bytes, y_rows, row_bytes)), pixels)
    }

    unsafe fn upload(
        &mut self,
        slice: u32,
        level: u32,
        region: Option<(usize, usize, usize)>,
        pixels: &[u8],
    ) -> Hr<()> {
        if slice >= self.desc.array_size || level >= self.desc.mip_levels {
            return Err(E_INVALIDARG);
        }
        let layout = Layout::new(self.desc, level)?;
        let (x, y, width) = region.unwrap_or((0, 0, layout.row));
        if width == 0
            || pixels.is_empty()
            || pixels.len() % width != 0
            || width > layout.row
            || x > layout.row - width
            || y >= layout.rows
            || pixels.len() / width > layout.rows - y
            || (region.is_none() && pixels.len() != layout.rows * layout.row)
        {
            return Err(E_INVALIDARG);
        }
        // The runtime uploads the entire staging plane on Unmap. A WRITE
        // map need not download the old contents first. Preserve untouched
        // texels via READ_WRITE or, for write-only targets, a temporary
        // readable copy made before acquiring the destination lock.
        let partial = pixels.len() != layout.row * layout.rows;
        let mut prior;
        let (x, y, width, pixels, mode) = if !partial {
            (x, y, width, pixels, map_type::WRITE)
        } else if self.desc.cpu_access_flags & cpu_access::READ != 0 {
            (x, y, width, pixels, map_type::READ_WRITE)
        } else {
            prior = self
                .api
                .readback(self.texture, self.desc, level + 1)?
                .read(slice, level)?;
            for (n, row) in pixels.chunks_exact(width).enumerate() {
                let offset = (y + n) * layout.row + x;
                prior.data[offset..offset + width].copy_from_slice(row);
            }
            (0, 0, layout.row, prior.data.as_slice(), map_type::WRITE)
        };
        let sub = slice * self.desc.mip_levels + level;
        let raw = self.api.map(self.texture, sub, mode)?;
        let span = raw.validate(&layout, true)?;
        let src = pixels.as_ptr() as usize;
        let dst = raw.data as usize;
        if src < dst + span && dst < src + pixels.len() {
            return Err(E_FAIL);
        }
        for (n, row) in pixels.chunks_exact(width).enumerate() {
            raw.data
                .add((y + n) * raw.pitch + x)
                .copy_from_nonoverlapping(row.as_ptr(), width);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::com::register_vtable;
    use crate::misc::d3d10core::{
        D3D10_MAPPED_TEXTURE2D, D3D10_TEXTURE2D_DESC as Desc, DXGI_SAMPLE_DESC,
    };
    use crate::types::S_OK;
    use std::cell::{Cell, UnsafeCell};

    #[repr(C)]
    pub(in crate::misc::d3dx10_43) struct Texture {
        pub(in crate::misc::d3dx10_43) table: *const usize,
        pub(in crate::misc::d3dx10_43) slots: Box<[usize; 38]>,
        pub(in crate::misc::d3dx10_43) eleven: bool,
        pub(in crate::misc::d3dx10_43) desc: Desc,
        pub(in crate::misc::d3dx10_43) planes: UnsafeCell<Vec<Vec<u8>>>,
        pub(in crate::misc::d3dx10_43) dimension: u32,
        pub(in crate::misc::d3dx10_43) device_queries: Cell<u32>,
        pub(in crate::misc::d3dx10_43) releases: Cell<u32>,
        pub(in crate::misc::d3dx10_43) feature: u32,
        pub(in crate::misc::d3dx10_43) fail_sub: Option<u32>,
        pub(in crate::misc::d3dx10_43) pitch: Vec<u32>,
        pub(in crate::misc::d3dx10_43) active: Cell<Option<u32>>,
        pub(in crate::misc::d3dx10_43) reads: Cell<u32>,
        pub(in crate::misc::d3dx10_43) writes: Cell<u32>,
        pub(in crate::misc::d3dx10_43) unlocks: Cell<u32>,
        pub(in crate::misc::d3dx10_43) bad_pitch: Cell<bool>,
        pub(in crate::misc::d3dx10_43) fail: Cell<bool>,
    }

    unsafe extern "win64" fn get_type(this: *const Texture, out: *mut u32) {
        out.write_unaligned((*this).dimension)
    }
    unsafe extern "win64" fn device(this: *mut Texture, out: *mut *mut Texture) {
        let t = &*this;
        t.device_queries.set(t.device_queries.get() + 1);
        out.write_unaligned(this)
    }
    unsafe extern "win64" fn feature(this: *const Texture) -> u32 {
        (*this).feature
    }
    unsafe extern "win64" fn release(this: *const Texture) -> u32 {
        let t = &*this;
        t.releases.set(t.releases.get() + 1);
        1
    }
    unsafe extern "win64" fn describe(this: *const Texture, out: *mut Desc) {
        out.write_unaligned((*this).desc);
    }

    unsafe fn map(
        this: *const Texture,
        sub: u32,
        mode: u32,
        flags: u32,
    ) -> Result<(Object, u32), HRESULT> {
        let t = &*this;
        if t.active.get().is_some()
            || sub as usize >= t.pitch.len()
            || flags != 0
            || !matches!(
                mode,
                map_type::READ | map_type::WRITE | map_type::READ_WRITE
            )
            || (mode & map_type::READ != 0 && t.desc.cpu_access_flags & cpu_access::READ == 0)
            || (mode & map_type::WRITE != 0 && t.desc.cpu_access_flags & cpu_access::WRITE == 0)
        {
            return Err(E_INVALIDARG);
        }
        if t.fail.get() || t.fail_sub == Some(sub) {
            return Err(E_OUTOFMEMORY);
        }
        if mode & map_type::READ != 0 {
            t.reads.set(t.reads.get() | 1 << sub);
        }
        if mode & map_type::WRITE != 0 {
            t.writes.set(t.writes.get() | 1 << sub);
        }
        t.active.set(Some(sub));
        let pitch = if t.bad_pitch.get() {
            1
        } else {
            t.pitch[sub as usize]
        };
        let data = (&mut *t.planes.get())[sub as usize]
            .as_mut_ptr()
            .add(1)
            .cast();
        Ok((data, pitch))
    }

    unsafe extern "win64" fn map10(
        this: *const Texture,
        sub: u32,
        mode: u32,
        flags: u32,
        rect: *mut D3D10_MAPPED_TEXTURE2D,
    ) -> HRESULT {
        match map(this, sub, mode, flags) {
            Ok((data, row_pitch)) => {
                rect.write_unaligned(D3D10_MAPPED_TEXTURE2D { data, row_pitch });
                S_OK
            }
            Err(hr) => hr,
        }
    }
    unsafe extern "win64" fn map11(
        ctx: Object,
        this: *const Texture,
        sub: u32,
        mode: u32,
        flags: u32,
        rect: *mut D3D11_MAPPED_SUBRESOURCE,
    ) -> HRESULT {
        if ctx.is_null() {
            return E_INVALIDARG;
        }
        match map(this, sub, mode, flags) {
            Ok((p, pitch)) => {
                rect.write_unaligned(D3D11_MAPPED_SUBRESOURCE {
                    pData: p,
                    RowPitch: pitch,
                    DepthPitch: 0,
                });
                S_OK
            }
            Err(hr) => hr,
        }
    }
    unsafe extern "win64" fn unmap(this: *const Texture, sub: u32) {
        let t = &*this;
        if t.active.get() == Some(sub) {
            t.active.set(None);
            t.unlocks.set(t.unlocks.get() + 1);
        }
    }
    unsafe extern "win64" fn unmap11(_: Object, this: *const Texture, sub: u32) {
        unmap(this, sub);
    }

    impl Texture {
        pub(in crate::misc::d3dx10_43) fn new(eleven: bool, format: u32, access: u32) -> Self {
            Self::fixture(eleven, format, access, 3, 2)
        }
        pub(in crate::misc::d3dx10_43) fn fixture(
            eleven: bool,
            format: u32,
            access: u32,
            edge: u32,
            levels: u32,
        ) -> Self {
            let mut table = [0; 38];
            table[2] = release as *const () as usize;
            table[3] = device as *const () as usize;
            table[7] = get_type as *const () as usize;
            table[37] = feature as *const () as usize;
            if eleven {
                table[10] = describe as *const () as usize;
                table[14] = map11 as *const () as usize;
                table[15] = unmap11 as *const () as usize;
            } else {
                table[10] = map10 as *const () as usize;
                table[11] = unmap as *const () as usize;
                table[12] = describe as *const () as usize;
            }
            let slots = Box::new(register_vtable(table));
            let size = |i: u32| (edge >> (i % levels)).max(1);
            let pitch: Vec<_> = (0..2 * levels)
                .map(|i| surface_pitch(format, size(i), 1).unwrap().0 + 3)
                .collect();
            let planes = pitch
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    let h = size(i as u32);
                    let rows = if is_bc_dxgi_format(format) {
                        h.div_ceil(4)
                    } else {
                        h
                    };
                    vec![0xcc; 1 + (p * rows) as usize]
                })
                .collect();
            Self {
                dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
                device_queries: Cell::default(),
                releases: Cell::default(),
                feature: 0xb000,
                fail_sub: None,
                table: slots.as_ptr(),
                slots,
                eleven,
                desc: Desc {
                    width: edge,
                    height: edge,
                    mip_levels: levels,
                    array_size: 2,
                    format,
                    sample_desc: DXGI_SAMPLE_DESC {
                        count: 1,
                        quality: 0,
                    },
                    usage: 3,
                    cpu_access_flags: access,
                    ..Default::default()
                },
                planes: UnsafeCell::new(planes),
                pitch,
                active: Cell::default(),
                reads: Cell::default(),
                writes: Cell::default(),
                unlocks: Cell::default(),
                bad_pitch: Cell::default(),
                fail: Cell::default(),
            }
        }

        pub(in crate::misc::d3dx10_43) fn fill(
            &mut self,
            sample: impl Fn(usize, usize, usize) -> [u8; 4],
        ) {
            for (sub, bytes) in self.planes.get_mut().iter_mut().enumerate() {
                for (y, row) in bytes[1..]
                    .chunks_exact_mut(self.pitch[sub] as usize)
                    .enumerate()
                {
                    for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                        pixel.copy_from_slice(&sample(sub, x, y));
                    }
                }
            }
        }

        pub(in crate::misc::d3dx10_43) fn plane(&self, sub: usize) -> Vec<u8> {
            assert!(self.active.get().is_none());
            unsafe { (&*self.planes.get())[sub].clone() }
        }
    }

    #[test]
    fn typed_and_typeless_bc_planes_measure_physical_block_rows() {
        let tex = Texture::new(false, 28, cpu_access::READ);
        for (format, block) in [
            (70, 8),
            (71, 8),
            (73, 16),
            (76, 16),
            (79, 8),
            (82, 16),
            (94, 16),
            (97, 16),
            (99, 16),
        ] {
            let d = Desc {
                width: 7,
                height: 5,
                format,
                ..tex.desc
            };
            let top = Layout::new(d, 0).unwrap();
            let last = Layout::new(d, 1).unwrap();
            assert_eq!((top.row, top.rows), (block * 2, 2));
            assert_eq!((last.row, last.rows), (block, 1));
        }
        let d = Desc {
            array_size: 513,
            ..tex.desc
        };
        assert!(!Api::Ten.valid_shape(d));
        assert!(Api::Eleven(null_mut()).valid_shape(d));
    }

    #[test]
    fn region_writes_preserve_neighbors_and_validate_bounds_before_mapping() {
        for eleven in [false, true] {
            let tex = Texture::new(eleven, 28, cpu_access::READ | cpu_access::WRITE);
            let mut context = tex.table;
            let api = if eleven {
                Api::Eleven(addr_of_mut!(context).cast())
            } else {
                Api::Ten
            };
            let ptr = std::ptr::from_ref(&tex).cast_mut().cast();
            let mut writer = api.writer(ptr, tex.desc).unwrap();
            unsafe {
                for (x, y, w, n) in [
                    (0, 0, 0, 4),
                    (0, 0, 4, 0),
                    (0, 0, 3, 4),
                    (usize::MAX, 0, 4, 4),
                    (0, usize::MAX, 4, 4),
                    (11, 1, 2, 4),
                    (0, 2, 4, 8),
                ] {
                    assert_eq!(
                        writer.write_region(1, 0, x, y, w, &[1; 8][..n]),
                        Err(E_INVALIDARG)
                    );
                }
                assert_eq!(tex.unlocks.get(), 0);
                writer
                    .write_region(1, 0, 4, 1, 4, &[1, 2, 3, 4, 5, 6, 7, 8])
                    .unwrap();
            }
            let mut expected = vec![0xcc; 46];
            expected[20..24].copy_from_slice(&[1, 2, 3, 4]);
            expected[35..39].copy_from_slice(&[5, 6, 7, 8]);
            assert_eq!(tex.plane(2), expected);
            assert_eq!(
                (tex.reads.get(), tex.writes.get(), tex.unlocks.get()),
                (4, 4, 1)
            );
            unsafe {
                writer.write_region(0, 1, 0, 0, 4, &[8, 7, 6, 5]).unwrap();
            }
            assert_eq!(tex.reads.get(), 4);
            assert_eq!(tex.writes.get(), 6);
            assert_eq!(tex.device_queries.get(), 0);
        }
    }
}
