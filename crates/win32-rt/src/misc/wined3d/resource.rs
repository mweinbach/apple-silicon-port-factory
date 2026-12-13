//! CPU storage, mapping and ownership for the Wine 12 resource ABI. See
//! dlls/wined3d/{buffer,texture,resource,device}.c (LGPL-2.1-or-later).
//! Like the C ABI, buffer and texture handles alias their embedded resource.
use super::*;
use std::alloc::{alloc_zeroed, dealloc, Layout as AllocationLayout};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

pub(super) const MANAGED: u32 = 0x2000_0000;
pub(super) const DYNAMIC: u32 = 0x200;
pub(super) const MAP_READ: u32 = 0x8000_0000;
pub(super) const MAP_WRITE: u32 = 0x4000_0000;
pub(super) const NOT_LOCKED: i32 = 0x88760248u32 as i32;
pub(super) const INVALID_RECT: i32 = 0x88760096u32 as i32;
pub(super) const SURFACE_BUSY: i32 = 0x887601aeu32 as i32;
pub(super) type Region = [u32; 6]; // left, top, right, bottom, front, back
pub(super) type Rect = [i32; 4];

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Desc {
    pub kind: u32,
    pub format: u32,
    pub samples: u32,
    pub quality: u32,
    pub usage: u32,
    pub bind: u32,
    pub access: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub size: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Initial {
    pub data: usize,
    pub row: u32,
    pub slice: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Mapped {
    pub row: u32,
    pub slice: u32,
    pub data: usize,
}
const _: () = assert!(
    std::mem::size_of::<Desc>() == 44
        && std::mem::size_of::<Initial>() == 16
        && std::mem::size_of::<Mapped>() == 16
);

/// Raw, aligned storage whose address remains stable across maps and GDI
/// selections. No Rust slice or reference is kept while the guest owns a map.
pub(super) struct Storage {
    pub base: usize,
    allocation: Option<AllocationLayout>,
}

impl Storage {
    pub fn owned(&self) -> bool {
        self.allocation.is_some()
    }
    pub fn new(size: u32) -> Result<Arc<Self>, i32> {
        let layout =
            AllocationLayout::from_size_align(size as usize, 16).map_err(|_| E_OUTOFMEMORY)?;
        if size == 0 {
            return Err(INVALID);
        }
        let addr = unsafe { alloc_zeroed(layout) } as usize;
        if addr == 0 {
            return Err(E_OUTOFMEMORY);
        }
        Ok(Arc::new(Self {
            base: addr,
            allocation: Some(layout),
        }))
    }
}
impl Drop for Storage {
    fn drop(&mut self) {
        if let Some(layout) = self.allocation {
            unsafe {
                dealloc(self.base as *mut u8, layout);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Overlay {
    pub source: Rect,
    pub dest: Rect,
    pub target: usize,
    pub target_idx: u32,
}

pub(super) struct Sub {
    pub dims: [u32; 3],
    pub row: u32,
    pub slice: u32,
    pub size: u32,
    pub storage: Arc<Storage>,
    pub offset: usize,
    pub maps: u32,
    pub dc: Option<SurfaceDc>,
    pub parent: Parent,
    pub overlay: Overlay,
}

pub(super) struct SurfaceDc {
    pub dc: usize,
    pub bitmap: usize,
    pub refs: u32,
    pub shadow: Option<Arc<Storage>>,
}

impl Drop for SurfaceDc {
    fn drop(&mut self) {
        crate::misc::gdi32::destroy_external_surface_dc(self.dc, self.bitmap);
    }
}

impl Sub {
    pub fn full(&self) -> Region {
        [0, 0, self.dims[0], self.dims[1], 0, self.dims[2]]
    }
    pub fn rect(&self) -> Rect {
        [0, 0, self.dims[0] as i32, self.dims[1] as i32]
    }
    pub fn addr(&self) -> usize {
        self.storage.base + self.offset
    }
    pub fn available(&self, write: bool) -> bool {
        self.storage.allocation.is_some() || valid(self.addr(), self.size as usize, write)
    }
    pub fn busy(&self) -> bool {
        self.maps != 0 || self.dc.as_ref().is_some_and(|dc| dc.refs != 0)
    }
    pub fn contains(&self, region: Region, layout: Layout) -> bool {
        let [x, y, r, b, z, k] = region;
        let [w, h, d] = self.dims;
        let (bw, bh) = if layout.planar {
            (2, 2)
        } else {
            (layout.bw, layout.bh)
        };
        x < r
            && r <= w
            && y < b
            && b <= h
            && z < k
            && k <= d
            && x % bw == 0
            && y % bh == 0
            && (r == w || r % bw == 0)
            && (b == h || b % bh == 0)
    }
    pub fn pixel(&self, region: Region, layout: Layout) -> usize {
        let [x, y, _, _, z, _] = region;
        self.addr()
            + (z * self.slice + (y / layout.bh) * self.row + (x / layout.bw) * layout.bytes)
                as usize
    }

    /// Validate all rows before writing the first one. Never read source
    /// padding past the last row of a subresource.
    pub unsafe fn upload(&self, layout: Layout, region: Region, src: Initial) -> i32 {
        if !self.contains(region, layout) || !self.available(true) || self.busy() {
            return INVALID;
        }
        let [x, y, r, b, z, k] = region;
        if layout.planar {
            let (w, h) = (r - x, b - y);
            let stride = src.row;
            if stride < w || (layout.yv12 && (stride % 2 != 0 || self.row % 2 != 0)) {
                return E_INVALIDARG;
            }
            let total = if layout.yv12 {
                let c_stride = stride / 2;
                let c_rows = h / 2;
                let Some(y_bytes) = stride.checked_mul(h) else {
                    return E_INVALIDARG;
                };
                let Some(v_bytes) = c_stride.checked_mul(c_rows) else {
                    return E_INVALIDARG;
                };
                let Some(u_bytes) = c_stride
                    .checked_mul(c_rows - 1)
                    .and_then(|v| v.checked_add(w / 2))
                else {
                    return E_INVALIDARG;
                };
                let Some(total) = y_bytes
                    .checked_add(v_bytes)
                    .and_then(|v| v.checked_add(u_bytes))
                else {
                    return E_INVALIDARG;
                };
                total
            } else {
                let rows = h + h / 2;
                let Some(total) = stride
                    .checked_mul(rows - 1)
                    .and_then(|v| v.checked_add(w))
                else {
                    return E_INVALIDARG;
                };
                total
            };
            if !valid(src.data, total as usize, false) {
                return E_INVALIDARG;
            }
            let dst_h = self.dims[1];
            let base = self.addr();
            for row in 0..h {
                let from = src.data + (row * stride) as usize;
                let to = base + ((y + row) * self.row + x) as usize;
                std::ptr::copy(from as *const u8, to as *mut u8, w as usize);
            }
            if layout.yv12 {
                let src_c_stride = (stride / 2) as usize;
                let dst_c_stride = (self.row / 2) as usize;
                let src_v = src.data + (h * stride) as usize;
                let src_u = src_v + (h / 2) as usize * src_c_stride;
                let dst_v = base + (dst_h * self.row) as usize;
                let dst_u = dst_v + (dst_h / 2) as usize * dst_c_stride;
                let cx = (x / 2) as usize;
                let cw = (w / 2) as usize;
                for row in 0..(h / 2) as usize {
                    let cy = (y / 2) as usize + row;
                    std::ptr::copy(
                        (src_v + row * src_c_stride) as *const u8,
                        (dst_v + cy * dst_c_stride + cx) as *mut u8,
                        cw,
                    );
                    std::ptr::copy(
                        (src_u + row * src_c_stride) as *const u8,
                        (dst_u + cy * dst_c_stride + cx) as *mut u8,
                        cw,
                    );
                }
            } else {
                let src_uv = src.data + (h * stride) as usize;
                let dst_uv = base + (dst_h * self.row) as usize;
                for row in 0..h / 2 {
                    let from = src_uv + (row * stride) as usize;
                    let to = dst_uv + ((y / 2 + row) * self.row + x) as usize;
                    std::ptr::copy(from as *const u8, to as *mut u8, w as usize);
                }
            }
            return S_OK;
        }
        let row_bytes = (r - x).div_ceil(layout.bw) * layout.bytes;
        let rows = (b - y).div_ceil(layout.bh);
        let stride = if rows == 1 { row_bytes } else { src.row };
        if stride < row_bytes {
            return E_INVALIDARG;
        }
        let Some(plane) = stride
            .checked_mul(rows - 1)
            .and_then(|v| v.checked_add(row_bytes))
        else {
            return E_INVALIDARG;
        };
        if k - z > 1 && src.slice < plane {
            return E_INVALIDARG;
        }
        let Some(total) = src
            .slice
            .checked_mul(k - z - 1)
            .and_then(|v| v.checked_add(plane))
        else {
            return E_INVALIDARG;
        };
        if !valid(src.data, total as usize, false) {
            return E_INVALIDARG;
        }
        let dst = self.pixel(region, layout);
        for slice in 0..k - z {
            for row in 0..rows {
                let from = src.data + (slice * src.slice + row * stride) as usize;
                let to = dst + (slice * self.slice + row * self.row) as usize;
                std::ptr::copy(from as *const u8, to as *mut u8, row_bytes as usize);
            }
        }
        S_OK
    }
}

pub(super) struct Resource {
    pub device: usize,
    pub desc: Desc,
    pub layout: Layout,
    pub levels: u32,
    pub layers: u32,
    pub flags: u32,
    pub stride: u32,
    pub subs: Vec<Sub>,
    pub parent: Parent,
    pub priority: u32,
    pub lod: u32,
    pub dirty: Vec<Vec<Region>>,
    pub keys: [Option<[u32; 2]>; 4],
    pub swapchain: usize,
    pub identity: Option<Owned>,
    account: Option<Arc<AtomicU64>>,
}

impl Drop for Resource {
    fn drop(&mut self) {
        if let Some(counter) = &self.account {
            counter.fetch_sub(u64::from(self.desc.size), Ordering::Relaxed);
        }
    }
}

impl Resource {
    pub fn texture(&self) -> bool {
        self.desc.kind != 1
    }
    pub fn set_size(&mut self, size: u32) {
        if let Some(counter) = &self.account {
            counter.fetch_add(u64::from(size), Ordering::Relaxed);
            counter.fetch_sub(u64::from(self.desc.size), Ordering::Relaxed);
        }
        self.desc.size = size;
    }
    pub fn mark(&mut self, idx: u32, b: Region) {
        if idx % self.levels != 0 {
            return;
        }
        if let Some(list) = self.dirty.get_mut((idx / self.levels) as usize) {
            let full = self.subs[idx as usize].full();
            if list.len() >= 32 || b == full {
                list.clear();
                list.push(full);
            } else if !list.contains(&full) {
                list.push(b);
            }
        }
    }
    pub fn replace_binding(&mut self, idx: u32, mem: usize, pitch: u32) -> i32 {
        if self.desc.kind != 3 || self.subs.iter().any(Sub::busy) {
            return INVALID;
        }
        // An external binding must not outlive an allocation that this
        // replacement itself would release.
        if mem != 0
            && self.subs.iter().any(|s| {
                s.storage
                    .allocation
                    .as_ref()
                    .is_some_and(|a| mem >= s.storage.base && mem - s.storage.base < a.size())
            })
        {
            return INVALID;
        }
        let single = self.subs.len() == 1;
        let Some(sub) = self.subs.get_mut(idx as usize) else {
            return INVALID;
        };
        let Some((tight, plane)) = self.layout.pitches(sub.dims[0], sub.dims[1], 1) else {
            return INVALID;
        };
        let (row, slice) = if pitch == 0 {
            (tight, plane)
        } else {
            if pitch < tight || pitch % self.layout.bytes != 0 {
                return INVALID;
            }
            let Some(slice) = pitch.checked_mul(plane / tight) else {
                return INVALID;
            };
            (pitch, slice)
        };
        let resized = sub.row != row || sub.slice != slice;
        if resized && !single {
            return INVALID;
        }
        if self.layout.planar && (row != tight || mem != 0) {
            return NOT_AVAILABLE;
        }
        let storage = if mem == 0 {
            match Storage::new(slice) {
                Ok(v) => v,
                Err(e) => return e,
            }
        } else {
            if !valid(mem, slice as usize, true) {
                return INVALID;
            }
            Arc::new(Storage {
                base: mem,
                allocation: None,
            })
        };
        sub.dc = None;
        sub.storage = storage;
        sub.offset = 0;
        sub.row = row;
        sub.slice = slice;
        sub.size = slice;
        if resized {
            self.set_size(slice);
        }
        S_OK
    }
}

pub(super) fn resource_for(device: usize, res: usize, texture: Option<bool>) -> bool {
    access::<Resource, _>(res, |r| {
        r.device == device && texture.is_none_or(|v| v == r.texture())
    })
    .unwrap_or(false)
}

pub(super) fn resource_kind(res: usize, texture: bool) -> bool {
    access::<Resource, _>(res, |r| r.texture() == texture).unwrap_or(false)
}

unsafe fn allocate(
    device: usize,
    mut desc: Desc,
    layers: u32,
    levels: u32,
    flags: u32,
    stride: u32,
    data: usize,
    parent: usize,
    ops: usize,
    chain_image: bool,
) -> Result<usize, i32> {
    let Some((align, owner, counter)) =
        access::<Device, _>(device, |d| (d.alignment, d.parent, d.allocated.clone()))
    else {
        return Err(INVALID);
    };
    let texture = desc.kind != 1;
    if layers == 0 || (desc.kind == 4 && layers != 1) {
        return Err(E_INVALIDARG);
    }
    if levels == 0
        || desc.width == 0
        || desc.height == 0
        || desc.depth == 0
        || !(1..=4).contains(&desc.kind)
        || (desc.kind < 4 && desc.depth != 1)
        || (desc.kind < 3 && desc.height != 1)
        || levels > 32 - desc.width.max(desc.height).max(desc.depth).leading_zeros()
    {
        return Err(INVALID);
    }
    if desc.usage & 0x0040_0000 != 0 && desc.access & 1 != 0 {
        return Err(INVALID);
    }
    if desc.usage & DYNAMIC != 0 && desc.usage & (MANAGED | 0x0040_0000) != 0 {
        return Err(INVALID);
    }
    if !chain_image
        && desc.bind & 0x60 != 0
        && (desc.access & 3 != 1 || desc.usage & (MANAGED | DYNAMIC) != 0)
    {
        return Err(INVALID);
    }
    if desc.usage & 7 != 0 {
        log::warn!(
            "wined3d: rejecting shared resource creation (usage={:#x}); NO3D has no cross-process resource handles",
            desc.usage
        );
        return Err(E_NOTIMPL);
    }
    if desc.samples != 0 {
        return Err(NOT_AVAILABLE);
    }
    if texture && (desc.width > 16384 || desc.height > 16384 || desc.depth > 2048 || layers > 2048)
    {
        return Err(NOT_AVAILABLE);
    }
    let Some(layout) = layout(desc.format) else {
        return Err(INVALID);
    };
    if layout.planar && (levels != 1 || desc.kind != 3 || (desc.width | desc.height) & 1 != 0) {
        return Err(INVALID);
    }
    if layout.bh > 1
        && (desc.width % layout.bw != 0 || desc.height % layout.bh != 0)
        && !matches!(&desc.format.to_le_bytes(), b"ATI1" | b"ATI2")
    {
        return Err(INVALID);
    }
    if desc.format == 21 || matches!(&desc.format.to_le_bytes(), b"ATI1" | b"ATI2" | b"INTZ") {
        desc.access |= 12;
    }
    let n = layers.checked_mul(levels).ok_or(E_OUTOFMEMORY)?;
    let initial = if data == 0 {
        None
    } else {
        Some(array::<Initial>(data, n, 65536).ok_or(E_INVALIDARG)?)
    };
    if initial
        .as_ref()
        .is_some_and(|init| init.iter().any(|src| src.data == 0))
    {
        return Err(E_INVALIDARG);
    }
    let mut footprints = Vec::with_capacity(levels as usize);
    let mut layer_size = 0u32;
    for level in 0..levels {
        let dims = [desc.width, desc.height, desc.depth].map(|d| (d >> level).max(1));
        let (row, slice) = layout
            .pitches(dims[0], dims[1], if texture { align } else { 1 })
            .ok_or(E_OUTOFMEMORY)?;
        let size = slice.checked_mul(dims[2]).ok_or(E_OUTOFMEMORY)?;
        footprints.push((dims, row, slice, size, layer_size));
        layer_size = layer_size.checked_add(size).ok_or(E_OUTOFMEMORY)?;
    }
    if texture {
        layer_size = layer_size.checked_add(15).ok_or(E_OUTOFMEMORY)? & !15;
    }
    desc.size = layer_size.checked_mul(layers).ok_or(E_OUTOFMEMORY)?;
    let accounted = desc.access & 2 == 0 && desc.usage & 0x4000_0000 != 0;
    if accounted && desc.size > wined3d_device_get_available_texture_mem(device) {
        return Err(0x8876017cu32 as i32);
    }
    let storage = Storage::new(desc.size)?;
    let mut subs = Vec::with_capacity(n as usize);
    for layer in 0..layers {
        for &(dims, row, slice, size, offset) in &footprints {
            let sub = Sub {
                dims,
                row,
                slice,
                size,
                storage: storage.clone(),
                offset: (layer_size * layer + offset) as usize,
                maps: 0,
                dc: None,
                parent: Parent::default(),
                overlay: Overlay::default(),
            };
            if let Some(init) = &initial {
                let hr = sub.upload(layout, sub.full(), init[subs.len()]);
                if hr < 0 {
                    return Err(hr);
                }
            }
            subs.push(sub);
        }
    }
    let dirty = if flags & 0x20 != 0 {
        vec![vec![subs[0].full()]; layers as usize]
    } else {
        vec![]
    };
    if ops != 0 && !valid(ops, 8, false) {
        return Err(INVALID);
    }
    let account = accounted.then(|| {
        counter.fetch_add(u64::from(desc.size), Ordering::Relaxed);
        counter
    });
    let res = create(Resource {
        device,
        desc,
        layout,
        levels,
        layers,
        flags,
        stride,
        subs,
        parent: Parent::default(),
        priority: 0,
        lod: 0,
        dirty,
        keys: [None; 4],
        swapchain: 0,
        identity: None,
        account,
    });
    if texture && owner.ops[3] != 0 {
        for idx in 0..n {
            let (mut child, mut child_ops) = (0usize, 0usize);
            let hr = crate::call_guest8(
                owner.ops[3],
                owner.addr as u64,
                desc.kind as u64,
                res as u64,
                idx as u64,
                &mut child as *mut usize as u64,
                &mut child_ops as *mut usize as u64,
                0,
                0,
            ) as i32;
            if hr < 0 || (child_ops != 0 && !valid(child_ops, 8, false)) {
                release::<Resource>(res);
                return Err(if hr < 0 { hr } else { INVALID });
            }
            wined3d_texture_set_sub_resource_parent(res, idx, child, child_ops);
        }
    }
    if !is::<Resource>(res) {
        return Err(INVALID);
    }
    wined3d_resource_set_parent(res, parent, ops);
    Ok(res)
}

pub unsafe extern "win64" fn wined3d_buffer_create(
    dev: usize,
    desc: usize,
    data: usize,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    let Some([size, usage, bind, access_flags, _misc, stride]) = read::<[u32; 6]>(desc) else {
        return E_INVALIDARG;
    };
    if !output::<usize>(dst) || size == 0 || (bind & 4 != 0 && size % 16 != 0) {
        return E_INVALIDARG;
    }
    let desc = Desc {
        kind: 1,
        format: 91,
        usage,
        bind,
        access: access_flags,
        width: size,
        height: 1,
        depth: 1,
        ..Default::default()
    };
    match allocate(dev, desc, 1, 1, 0, stride, data, parent, ops, false) {
        Ok(id) => {
            write(dst, id);
            S_OK
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn wined3d_texture_create(
    dev: usize,
    desc: usize,
    layers: u32,
    levels: u32,
    flags: u32,
    data: usize,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    let Some(desc) = read::<Desc>(desc) else {
        return E_INVALIDARG;
    };
    if !output::<usize>(dst) || !(2..=4).contains(&desc.kind) {
        return INVALID;
    }
    if layers == 0 {
        return E_INVALIDARG;
    }
    let layers = if desc.usage & 0x0100_0000 != 0 {
        if data != 0 && layers != 6 {
            return INVALID;
        }
        6
    } else {
        layers
    };
    match allocate(
        dev, desc, layers, levels, flags, 0, data, parent, ops, false,
    ) {
        Ok(id) => {
            write(dst, id);
            S_OK
        }
        Err(e) => e,
    }
}

macro_rules! resource_functions {
    ($texture:expr,$inc:ident,$dec:ident,$parent:ident,$get:ident) => {
        pub unsafe extern "win64" fn $inc(res: usize) -> u32 {
            if resource_kind(res, $texture) {
                retain::<Resource>(res)
            } else {
                0
            }
        }
        pub unsafe extern "win64" fn $dec(res: usize) -> u32 {
            if resource_kind(res, $texture) {
                release::<Resource>(res)
            } else {
                0
            }
        }
        pub unsafe extern "win64" fn $parent(res: usize) -> usize {
            if resource_kind(res, $texture) {
                wined3d_resource_get_parent(res)
            } else {
                0
            }
        }
        pub unsafe extern "win64" fn $get(res: usize) -> usize {
            if resource_kind(res, $texture) {
                res
            } else {
                0
            }
        }
    };
}
// names: wined3d_buffer_incref wined3d_buffer_decref wined3d_buffer_get_parent wined3d_buffer_get_resource
resource_functions!(
    false,
    wined3d_buffer_incref,
    wined3d_buffer_decref,
    wined3d_buffer_get_parent,
    wined3d_buffer_get_resource
);
// names: wined3d_texture_incref wined3d_texture_decref wined3d_texture_get_parent wined3d_texture_get_resource
resource_functions!(
    true,
    wined3d_texture_incref,
    wined3d_texture_decref,
    wined3d_texture_get_parent,
    wined3d_texture_get_resource
);
pub unsafe extern "win64" fn wined3d_texture_from_resource(res: usize) -> usize {
    wined3d_texture_get_resource(res)
}
pub unsafe extern "win64" fn wined3d_resource_get_parent(res: usize) -> usize {
    access::<Resource, _>(res, |r| r.parent.addr).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_resource_set_parent(res: usize, parent: usize, ops: usize) {
    access::<Resource, _>(res, |r| {
        if let Some(p) = Parent::new(parent, ops) {
            r.parent.replace(p)
        }
    });
}
pub unsafe extern "win64" fn wined3d_resource_get_desc(res: usize, desc: usize) {
    access::<Resource, _>(res, |r| write(desc, r.desc));
}
pub unsafe extern "win64" fn wined3d_resource_set_priority(res: usize, priority: u32) -> u32 {
    access::<Resource, _>(res, |r| {
        if r.desc.usage & MANAGED != 0 {
            std::mem::replace(&mut r.priority, priority)
        } else {
            0
        }
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_resource_get_priority(res: usize) -> u32 {
    access::<Resource, _>(res, |r| r.priority).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_resource_get_sub_resource_count(res: usize) -> u32 {
    access::<Resource, _>(res, |r| r.subs.len() as u32).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_resource_get_sub_resource_desc(
    res: usize,
    idx: u32,
    dst: usize,
) -> i32 {
    if !output::<[u32; 10]>(dst) {
        return INVALID;
    }
    access::<Resource, _>(res, |r| {
        let Some(s) = r.subs.get(idx as usize) else {
            return if r.texture() { INVALID } else { E_INVALIDARG };
        };
        let d = r.desc;
        write(
            dst,
            [
                d.format, d.samples, d.quality, d.usage, d.bind, d.access, s.dims[0], s.dims[1],
                s.dims[2], s.size,
            ],
        );
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_texture_get_sub_resource_desc(
    res: usize,
    idx: u32,
    dst: usize,
) -> i32 {
    if !resource_kind(res, true) {
        return INVALID;
    }
    wined3d_resource_get_sub_resource_desc(res, idx, dst)
}
pub unsafe extern "win64" fn wined3d_texture_get_sub_resource_parent(
    res: usize,
    idx: u32,
) -> usize {
    access::<Resource, _>(res, |r| {
        r.subs.get(idx as usize).map_or(0, |s| s.parent.addr)
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_texture_set_sub_resource_parent(
    res: usize,
    idx: u32,
    parent: usize,
    ops: usize,
) {
    access::<Resource, _>(res, |r| {
        if !r.texture() {
            return;
        }
        if let Some(sub) = r.subs.get_mut(idx as usize) {
            if let Some(p) = Parent::new(parent, ops) {
                sub.parent.replace(p)
            }
        }
    });
}
pub unsafe extern "win64" fn wined3d_texture_get_level_count(res: usize) -> u32 {
    access::<Resource, _>(res, |r| if r.texture() { r.levels } else { 0 }).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_texture_get_lod(res: usize) -> u32 {
    access::<Resource, _>(res, |r| r.lod).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_texture_set_lod(res: usize, lod: u32) -> u32 {
    access::<Resource, _>(res, |r| {
        if r.texture() && r.desc.usage & MANAGED != 0 {
            std::mem::replace(&mut r.lod, lod.min(r.levels - 1))
        } else {
            0
        }
    })
    .unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_texture_get_swapchain(res: usize) -> usize {
    access::<Resource, _>(res, |r| r.swapchain).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_texture_get_pitch(
    res: usize,
    level: u32,
    row: usize,
    slice: usize,
) {
    access::<Resource, _>(res, |r| {
        if r.texture() && level < r.levels {
            let s = &r.subs[level as usize];
            write(row, s.row);
            write(slice, s.slice);
        }
    });
}
pub unsafe extern "win64" fn wined3d_texture_update_desc(
    res: usize,
    idx: u32,
    mem: usize,
    pitch: u32,
) -> i32 {
    access::<Resource, _>(res, |r| r.replace_binding(idx, mem, pitch)).unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_texture_add_dirty_region(
    res: usize,
    layer: u32,
    region: usize,
) -> i32 {
    access::<Resource, _>(res, |r| {
        if !r.texture() || layer >= r.layers {
            return INVALID;
        }
        let idx = layer * r.levels;
        let sub = &r.subs[idx as usize];
        let area = if region == 0 {
            sub.full()
        } else {
            let Some(b) = read::<Region>(region) else {
                return INVALID;
            };
            if !sub.contains(b, r.layout) {
                return INVALID;
            }
            b
        };
        r.mark(idx, area);
        S_OK
    })
    .unwrap_or(INVALID)
}
pub unsafe extern "win64" fn wined3d_texture_set_color_key(
    res: usize,
    flags: u32,
    key: usize,
) -> i32 {
    if flags & !0x1e != 0 {
        return INVALID;
    }
    let key = if key == 0 {
        None
    } else {
        let Some(value) = read::<[u32; 2]>(key) else {
            return INVALID;
        };
        Some(value)
    };
    access::<Resource, _>(res, |r| {
        if !r.texture() {
            return INVALID;
        }
        for (i, slot) in r.keys.iter_mut().enumerate() {
            if flags & (2 << i) != 0 {
                *slot = key;
            }
        }
        S_OK
    })
    .unwrap_or(INVALID)
}

pub(super) unsafe fn chain_texture(device: usize, desc: Desc, flags: u32) -> Result<Owned, i32> {
    let key = allocate(device, desc, 1, 1, flags, 0, 0, 0, 0, true)?;
    Owned::adopt::<Resource>(key).ok_or(INVALID)
}
