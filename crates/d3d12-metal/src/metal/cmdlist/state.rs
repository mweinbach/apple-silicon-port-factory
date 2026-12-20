//! Command list state types, barrier tracking primitives, and extracted sub-structs.

use crate::metal::binding::UploadRing;
use crate::metal::encstats as stats;
use crate::metal::pipeline::{GraphicsPipeline, HandleKindProfile, NativeDepth, MAX_VERTEX_SLOTS};
use crate::metal::resource::{
    push_subrange, BufVaCache, MtlTexture, Resource, SubRange, TexIdCache,
};
use crate::types::Rect;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::sync::{Arc, Mutex};

/// What an RTV/DSV descriptor (host memory, 32 bytes) holds.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TargetView {
    /// `*const Resource` (not owning; D3D12 descriptors hold no reference).
    pub resource: usize,
    pub format: u32,
    pub mip: u16,
    pub plane: u16,
    pub first_slice: u32,
    pub slices: u32,
    /// `MTLTextureType` raw value of the view.
    pub ty: u32,
    pub flags: u32,
}
const _: () = assert!(std::mem::size_of::<TargetView>() == 32);

/// `D3D12_RENDER_TARGET_VIEW_DESC` / `D3D12_DEPTH_STENCIL_VIEW_DESC` as raw
/// words: RTV = Format, ViewDimension, union @8 (16 bytes); DSV = Format,
/// ViewDimension, Flags, union @12 (12 bytes).
pub mod view_flags {
    pub const DSV_READ_ONLY_DEPTH: u32 = 1;
    pub const DSV_READ_ONLY_STENCIL: u32 = 2;
    pub const IS_DSV: u32 = 0x100;
    // The legacy Metal view may normalize the DXGI family, clamp a slice
    // range or narrow a mip. Such a view cannot prove native DSV access.
    pub(super) const INEXACT_DSV: u32 = 0x200;
    // D3D11.3 §17.13 checks simultaneous SRV bindings against the DSV
    // flags independently of the current depth/stencil state.
    pub(in crate::metal::cmdlist) const D3D11_DSV: u32 = 0x400;
    // Positive provenance from the original RTV, before narrowing mip
    // and plane or clamping slices. Recheck the backing at the clear.
    pub(in crate::metal::cmdlist) const EXACT_RTV_2D: u32 = 0x800;
    // Keep the draw proof independent of placed clear and handoff proofs.
    pub(in crate::metal::cmdlist) const EXACT_R32_RTV: u32 = 0x1000;
    pub(in crate::metal::cmdlist) const EXACT_R16_RTV: u32 = 0x2000;
}

fn clamp_slices(total: u32, first: u32, size: u32) -> (u32, u32) {
    let f = first.min(total);
    let rem = total.saturating_sub(f);
    (f, if size == u32::MAX { rem } else { size.min(rem) })
}

impl TargetView {
    // Each supported resource family has exactly one legal typed DSV.
    // D24S8 and D32S8 have the same Metal representation.
    fn depth_format(format: u32) -> Option<u32> {
        match format {
            19 | 20 => Some(20),
            39 | 40 => Some(40),
            44 | 45 => Some(45),
            53 | 55 => Some(55),
            _ => None,
        }
    }

    pub(super) fn matches_depth(&self, r: &Resource, format: u32, samples: u32) -> bool {
        self.check_depth(r, format, samples).is_ok()
    }

    pub(super) fn check_depth(
        &self, r: &Resource, format: u32, samples: u32,
    ) -> Result<(), &'static str> {
        if self.flags & view_flags::IS_DSV == 0 {
            return Err("descriptor is not a DSV");
        }
        if self.flags & view_flags::INEXACT_DSV != 0 {
            return Err("inexact DSV descriptor");
        }
        if r.desc.Flags & crate::types::resource_flags::ALLOW_DEPTH_STENCIL == 0 {
            return Err("resource lacks ALLOW_DEPTH_STENCIL");
        }
        if Self::depth_format(r.desc.Format) != Some(format) {
            return Err("pipeline DSV format differs from resource family");
        }
        if r.desc.SampleCount.max(1) != samples {
            return Err("pipeline sample count differs from resource");
        }
        if self.format != r.mtl_format.0 as u32 || crate::format::info(format).mtl != r.mtl_format {
            return Err("Metal depth format mismatch");
        }
        Ok(())
    }

    fn exact_dsv(&self, r: &Resource, d: &[u32; 6]) -> bool {
        use crate::types::dim;
        let format = if d[0] == 0 { r.desc.Format } else { d[0] };
        if Self::depth_format(r.desc.Format) != Some(format) || d[2] & !3 != 0 {
            return false;
        }
        let ms = r.desc.SampleCount > 1;
        let array = |first, count| {
            self.first_slice == first
                && self.slices != 0
                && (count == u32::MAX || self.slices == count)
        };
        match (r.desc.Dimension, ms, d[1]) {
            (dim::TEXTURE1D, false, 1) | (dim::TEXTURE2D, false, 3) => {
                r.desc.array_size() == 1 && u32::from(self.mip) == d[3]
            }
            (dim::TEXTURE1D, false, 2) | (dim::TEXTURE2D, false, 4) => {
                u32::from(self.mip) == d[3] && array(d[4], d[5])
            }
            (dim::TEXTURE2D, true, 5) => r.desc.array_size() == 1,
            (dim::TEXTURE2D, true, 6) => array(d[3], d[4]),
            _ => false,
        }
    }

    pub const NULL: TargetView = TargetView {
        resource: 0,
        format: 0,
        mip: 0,
        plane: 0,
        first_slice: 0,
        slices: 0,
        ty: 0,
        flags: 0,
    };

    fn whole(r: &Resource, fmt: MTLPixelFormat) -> TargetView {
        r.register_ptr();
        let arr = if r.desc.Dimension == crate::types::dim::TEXTURE3D {
            r.desc.depth()
        } else {
            r.desc.array_size()
        };
        let ty = match r.texture() {
            Some(t) => t.textureType().0 as u32,
            None => 0,
        };
        TargetView {
            resource: r as *const Resource as usize,
            format: fmt.0 as u32,
            mip: 0,
            plane: 0,
            first_slice: 0,
            slices: arr,
            ty,
            flags: 0,
        }
    }

    /// `CreateRenderTargetView(resource, desc)`; `desc` = 6 u32 words
    /// (Format, ViewDimension, union) or `None`.
    pub fn rtv(r: &Resource, desc: Option<&[u32; 6]>) -> Result<TargetView, String> {
        if r.texture().is_none() {
            return Err("RTV of a buffer is not supported".into());
        }
        let fmt = desc.map_or(r.mtl_format, |d| {
            crate::format::view_format(d[0], r.mtl_format)
        });
        let mut v = Self::whole(r, fmt);
        if r.native.is_some()
            && r.placed_in.is_some()
            && crate::metal::native::native_sampler_layout()
            && (r.desc.Format == 26 || crate::metal::native::ClearWrite::eligible(r))
            && desc.is_none_or(|d| {
                (d[0] == 0 || d[0] == r.desc.Format) && matches!(d, [_, 4, 0, 0, _, _])
            })
        {
            v.flags = view_flags::EXACT_RTV_2D;
        }
        if r.native.is_some()
            && crate::metal::native::draw_copy::eligible(&r.desc)
            && crate::metal::native::native_sampler_layout()
            && desc.is_none_or(|d| matches!(d, [0 | 41, 4, 0, 0, _, _]))
        {
            v.flags |= view_flags::EXACT_R32_RTV;
        }
        if crate::metal::native::render_load::eligible(r)
            && desc.is_none_or(|d| matches!(d, [0 | 54, 4, 0, 0, _, _]))
        {
            v.flags |= view_flags::EXACT_R16_RTV;
        }
        let Some(d) = desc else { return Ok(v) };
        let u = &d[2..];
        let arr = r.desc.array_size();
        match d[1] {
            2 => {
                v.mip = u[0] as u16; // TEXTURE1D
                v.slices = 1;
            }
            3 | 5 => {
                // TEXTURE1DARRAY / TEXTURE2DARRAY {Mip, First, Size[, Plane]}
                v.mip = u[0] as u16;
                (v.first_slice, v.slices) = clamp_slices(arr, u[1], u[2]);
                if d[1] == 5 {
                    v.plane = u[3] as u16;
                }
            }
            4 => {
                v.mip = u[0] as u16; // TEXTURE2D {Mip, Plane}
                v.plane = u[1] as u16;
                v.slices = 1;
            }
            6 => v.slices = 1, // TEXTURE2DMS
            7 => (v.first_slice, v.slices) = clamp_slices(arr, u[0], u[1]),
            8 => {
                // TEXTURE3D {Mip, FirstW, WSize}
                v.mip = u[0] as u16;
                let depth = (r.desc.depth() >> (u[0].min(15))).max(1);
                (v.first_slice, v.slices) = clamp_slices(depth, u[1], u[2]);
            }
            dim => return Err(format!("RTV view dimension {dim}")),
        }
        Ok(v)
    }

    /// A bridge that defaulted missing clear arguments has no proof of
    /// an explicit, complete initialization. Keep ordinary RTV handling.
    pub fn invalidate_clear_proof(&mut self) {
        self.flags &= !view_flags::EXACT_RTV_2D;
    }

    /// `CreateDepthStencilView(resource, desc)`; `desc` = 6 u32 words
    /// (Format, ViewDimension, Flags, union) or `None`.
    pub fn dsv(r: &Resource, desc: Option<&[u32; 6]>) -> Result<TargetView, String> {
        if r.texture().is_none() {
            return Err("DSV of a buffer".into());
        }
        let Some(d) = desc else {
            let mut v = Self::whole(r, r.mtl_format);
            v.flags = view_flags::IS_DSV;
            if r.native.is_some()
                && Self::depth_format(r.desc.Format) != Some(r.desc.Format)
            {
                v.flags |= view_flags::INEXACT_DSV;
            }
            return Ok(v);
        };
        let fmt = crate::format::view_format(d[0], r.mtl_format);
        // A DSV always targets the full depth-stencil texture (Metal binds
        // depth and stencil attachments separately from the same texture).
        let fmt = if r.mtl_format == MTLPixelFormat::Depth32Float_Stencil8 {
            r.mtl_format
        } else {
            fmt
        };
        let mut v = Self::whole(r, fmt);
        v.flags = view_flags::IS_DSV | (d[2] & 3);
        let u = &d[3..];
        let arr = r.desc.array_size();
        match d[1] {
            1 | 3 => {
                v.mip = u[0] as u16; // TEXTURE1D / TEXTURE2D
                v.slices = 1;
            }
            2 | 4 => {
                v.mip = u[0] as u16;
                (v.first_slice, v.slices) = clamp_slices(arr, u[1], u[2]);
            }
            5 => v.slices = 1,
            6 => (v.first_slice, v.slices) = clamp_slices(arr, u[0], u[1]),
            dim => return Err(format!("DSV view dimension {dim}")),
        }
        if r.native.is_some() && !v.exact_dsv(r, d) {
            v.flags |= view_flags::INEXACT_DSV;
        }
        Ok(v)
    }

    /// Mark a call-local DSV when the bridge could not prove the original
    /// clear arguments. Keep its ordinary view and clear behavior.
    pub fn invalidate_depth_clear_proof(&mut self) {
        self.flags |= view_flags::INEXACT_DSV;
    }

    /// Preserve D3D11 binding rules even when both APIs use the same PSO.
    pub fn dsv_for_d3d11(r: &Resource, desc: &[u32; 6]) -> Result<TargetView, String> {
        let mut v = Self::dsv(r, Some(desc))?;
        v.flags |= view_flags::D3D11_DSV;
        Ok(v)
    }

    /// Half-open `[first_slice, first_slice + slices.max(1))` slice or 3D depth-plane range.
    #[inline]
    pub(super) fn slice_range(&self) -> (u32, u32) {
        let start = self.first_slice;
        let count = self.slices.max(1);
        (start, start.saturating_add(count))
    }

    /// True when `self` and `other` touch at least one common slice/depth-plane.
    #[inline]
    pub(super) fn slices_overlap(&self, other: &TargetView) -> bool {
        let (a0, a1) = self.slice_range();
        let (b0, b1) = other.slice_range();
        a0 < b1 && b0 < a1
    }
}

pub(super) enum Encoder {
    None,
    Render(Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>),
    Compute(Retained<ProtocolObject<dyn MTL4ComputeCommandEncoder>>),
}

/// Active GPU predication (`ID3D12GraphicsCommandList::SetPredication`).
#[derive(Clone, Copy, Debug)]
pub struct Predication {
    pub gpu_va: u64,
    /// `0` = `D3D12_PREDICATION_OP_EQUAL_ZERO` (skip when `== 0`),
    /// `1` = `D3D12_PREDICATION_OP_NOT_EQUAL_ZERO` (skip when `!= 0`).
    pub op: u32,
}

/// A deferred whole-subresource `ClearRenderTargetView`/`ClearDepthStencilView`.
#[derive(Clone, Copy, Debug)]
pub(super) enum ClearKind {
    Color([f32; 4]),
    DepthStencil { depth: Option<f32>, stencil: Option<u8> },
}

impl ClearKind {
    /// Bit-exact equality of clear kind and value(s).
    pub(super) fn same_value(&self, other: &ClearKind) -> bool {
        match (*self, *other) {
            (ClearKind::Color(x), ClearKind::Color(y)) => {
                x.iter().zip(&y).all(|(u, v)| u.to_bits() == v.to_bits())
            }
            (
                ClearKind::DepthStencil { depth: d0, stencil: s0 },
                ClearKind::DepthStencil { depth: d1, stencil: s1 },
            ) => d0.map(f32::to_bits) == d1.map(f32::to_bits) && s0 == s1,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PendingClear {
    pub(super) view: TargetView,
    pub(super) kind: ClearKind,
    // Predication belongs to the request, which may be replaced before
    // emission. This bit alone never proves a write.
    pub(super) unpredicated: bool,
    pub(super) defer_frag_after: MTLStages,
    pub(super) defer_frag_req: [u32; 7],
}

impl PendingClear {
    pub(super) fn is_dsv(&self) -> bool {
        matches!(self.kind, ClearKind::DepthStencil { .. })
    }
    /// Same subresource at `slice` (and for colour, same view format, which
    /// defines how the clear value is encoded).
    #[inline]
    pub(super) fn matches_slice(&self, v: &TargetView, dsv: bool, slice: u32) -> bool {
        self.is_dsv() == dsv
            && self.view.resource == v.resource
            && self.view.mip == v.mip
            && self.view.first_slice == slice
            && (dsv || self.view.format == v.format)
    }
    /// Same subresource (and for colour, same view format, which defines how
    /// the clear value is encoded).
    pub(super) fn same_key(&self, v: &TargetView, dsv: bool) -> bool {
        self.matches_slice(v, dsv, v.first_slice)
    }
}

/// One parsed `D3D12_RESOURCE_BARRIER`.
#[derive(Clone, Copy, Debug)]
pub enum Barrier {
    /// (`*const Resource`, 0 = unknown; StateBefore; StateAfter).
    Transition(usize, u32, u32),
    /// Split transition begin (`D3D12_RESOURCE_BARRIER_FLAG_BEGIN_ONLY`):
    /// `(resource_ptr_id, subresource, state_before, state_after)`.
    SplitBegin(usize, u32, u32, u32),
    /// Split transition end (`D3D12_RESOURCE_BARRIER_FLAG_END_ONLY`):
    /// `(resource_ptr_id, subresource, state_before, state_after)`.
    SplitEnd(usize, u32, u32, u32),
    /// UAV barrier on a resource (0 = all UAV accesses).
    Uav(usize),
    /// Aliasing. Both endpoints are null unless supplied by barrier_list_scoped.
    Full,
}

/// GPU stages that access a resource in D3D12 state `s` (bit set).
pub fn state_stages(s: u32) -> MTLStages {
    use MTLStages as S;
    let pre_raster = S::Vertex | S::Object | S::Mesh | S::Dispatch;
    let shader = pre_raster | S::Fragment;
    if s == 0 {
        return S::All; // COMMON / PRESENT
    }
    let mut m = S::empty();
    let mut rest = s;
    let mut take = |bit: u32, st: S| {
        if s & bit != 0 {
            m |= st;
            rest &= !bit;
        }
    };
    take(0x1, shader); // VERTEX_AND_CONSTANT_BUFFER
    take(0x2, S::Vertex); // INDEX_BUFFER
    take(0x4, S::Fragment); // RENDER_TARGET
    take(0x8, shader | S::AccelerationStructure); // UNORDERED_ACCESS
    take(0x10, S::Fragment); // DEPTH_WRITE
    take(0x20, S::Fragment); // DEPTH_READ
    take(0x40, pre_raster | S::AccelerationStructure); // NON_PIXEL_SHADER_RESOURCE
    take(0x80, S::Fragment); // PIXEL_SHADER_RESOURCE
    take(0x100, S::Vertex); // STREAM_OUT
    take(0x200, pre_raster); // INDIRECT_ARGUMENT / PREDICATION (incl. our expansion kernel)
    take(0x400, S::Blit); // COPY_DEST
    take(0x800, S::Blit); // COPY_SOURCE
    take(0x1000, S::Fragment | S::Blit); // RESOLVE_DEST
    take(0x2000, S::Fragment | S::Blit); // RESOLVE_SOURCE
    take(0x40_0000, S::Dispatch | S::AccelerationStructure); // RAYTRACING_ACCELERATION_STRUCTURE
    if rest != 0 {
        return S::All;
    }
    m
}

/// Strip D3D12 state bits impossible for `r`'s resource dimension (`BUFFER` vs
/// `TEXTURE*`) when `r != 0 && s != 0`, preserving `s` if stripping would empty it.
#[inline]
pub fn filter_res_state_bits(r: usize, s: u32) -> u32 {
    if r == 0 || s == 0 {
        return s;
    }
    const BUF_ONLY: u32 = 0x1 | 0x2 | 0x100 | 0x200 | 0x40_0000;
    const TEX_ONLY: u32 = 0x4 | 0x10 | 0x20 | 0x1000 | 0x2000;
    let is_buf = unsafe { (*(r as *const Resource)).desc.Dimension } == crate::types::dim::BUFFER;
    let filtered = if is_buf { s & !TEX_ONLY } else { s & !BUF_ONLY };
    if filtered != 0 { filtered } else { s }
}

/// Textures (`Dimension != BUFFER`) are never RTAS geometry, instance, scratch,
/// or destination buffers (`MTLStages::AccelerationStructure` operates strictly on `MTLBuffer`s).
#[inline]
pub(super) fn strip_nonbuf_accel(r: usize, st: MTLStages) -> MTLStages {
    if r != 0
        && st != MTLStages::All
        && unsafe { (*(r as *const Resource)).desc.Dimension } != crate::types::dim::BUFFER
    {
        st - MTLStages::AccelerationStructure
    } else {
        st
    }
}

/// GPU stages accessing `r` in D3D12 state `s`, filtering impossible state bits
/// for `r`'s dimension (`AW2_BARRIER_TIGHT_V2=1`).
#[inline]
pub fn state_stages_for_res(r: usize, s: u32) -> MTLStages {
    strip_nonbuf_accel(r, state_stages(filter_res_state_bits(r, s)))
}

/// Texture types a layered render pass can render to or clear in one go.
pub(super) fn layered(t: &MtlTexture) -> bool {
    use MTLTextureType as T;
    matches!(
        t.textureType(),
        T::Type2DArray | T::TypeCube | T::TypeCubeArray | T::Type2DMultisampleArray | T::Type3D
    )
}

/// Number of renderable slices or 3D depth planes available in `t` at `level`
/// starting at `first_slice`.
pub(super) fn available_slices(t: &MtlTexture, level: usize, first_slice: usize) -> usize {
    use MTLTextureType as T;
    let total = match t.textureType() {
        T::Type3D => t.depth().checked_shr(level as u32).unwrap_or(0).max(1),
        T::TypeCube | T::TypeCubeArray => t.arrayLength().max(1) * 6,
        T::Type1DArray | T::Type2DArray | T::Type2DMultisampleArray => t.arrayLength().max(1),
        _ => 1,
    };
    total.saturating_sub(first_slice)
}

/// Misaligned non-zero sentinel resource keys representing prior-list `Fragment` texture / buffer
/// writes deferred by `list_start_render_split` (`AW2_GFX_TO_PS_OVERLAP_V2=1`).
pub(super) const SOFT_RES_PRE_LIST_FRAG_TEX: usize = 1;
pub(super) const SOFT_RES_PRE_LIST_FRAG_BUF: usize = 2;
pub(super) const MAX_CS_SOFT_DISP: usize = 64;

static ANY_FRAG_RESOLVE_DST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static FRAG_RESOLVE_DST_SET: std::sync::OnceLock<Mutex<std::collections::HashSet<usize>>> =
    std::sync::OnceLock::new();

#[inline]
pub(super) fn note_frag_resolve_dst(r: usize) {
    if r != 0 {
        FRAG_RESOLVE_DST_SET
            .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(r);
        ANY_FRAG_RESOLVE_DST.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[inline]
pub(super) fn is_frag_resolve_dst(r: usize) -> bool {
    ANY_FRAG_RESOLVE_DST.load(std::sync::atomic::Ordering::Relaxed)
        && FRAG_RESOLVE_DST_SET
            .get()
            .is_some_and(|m| m.lock().unwrap_or_else(|e| e.into_inner()).contains(&r))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum NarrowTrailKey {
    Res(usize),
    Heap(usize),
}

struct NarrowTrailSyncState {
    /// Producer stages whose close-time trailing barrier was elided for a resource or heap.
    elided_trail: std::collections::HashMap<
        NarrowTrailKey,
        MTLStages,
        std::hash::BuildHasherDefault<super::super::resource::U64MixHasher>,
    >,
    /// Producer stages omitted by a narrowed `ListStart` Blit barrier for a resource or heap.
    narrowed_blit_omitted: std::collections::HashMap<
        NarrowTrailKey,
        MTLStages,
        std::hash::BuildHasherDefault<super::super::resource::U64MixHasher>,
    >,
}

static NARROW_TRAIL_SYNC: std::sync::OnceLock<Mutex<NarrowTrailSyncState>> =
    std::sync::OnceLock::new();

#[inline]
fn narrow_trail_sync() -> &'static Mutex<NarrowTrailSyncState> {
    NARROW_TRAIL_SYNC.get_or_init(|| {
        Mutex::new(NarrowTrailSyncState {
            elided_trail: std::collections::HashMap::default(),
            narrowed_blit_omitted: std::collections::HashMap::default(),
        })
    })
}

#[inline]
fn push_narrow_trail_keys(r: usize, stages: MTLStages, out: &mut Vec<(NarrowTrailKey, MTLStages)>) {
    if r == 0 || stages.is_empty() {
        return;
    }
    out.push((NarrowTrailKey::Res(r), stages));
    let res = unsafe { &*(r as *const Resource) };
    if let Some(heap) = &res.placed_in {
        out.push((NarrowTrailKey::Heap(std::sync::Arc::as_ptr(heap) as usize), stages));
    }
}

/// Atomically check whether all `(resource, producer_stages)` pairs in `res_stages` (and any
/// backing `MTLHeap`s for placed resources) can safely elide a close-time trailing producer
/// barrier without racing against an already-recorded narrowed `ListStart` Blit that omitted any
/// of those producer stages.
///
/// Maintains the process-wide invariant `(elided_trail[k] & narrowed_blit_omitted[k]).is_empty()`
/// for every resource/heap key `k`, making out-of-order command-list recording and placed-resource
/// heap aliasing race-free.
pub(super) fn try_elide_narrow_trail_barriers(res_stages: &[(usize, MTLStages)]) -> bool {
    let mut entries = Vec::with_capacity(res_stages.len() * 2);
    for &(r, stages) in res_stages {
        push_narrow_trail_keys(r, stages, &mut entries);
    }
    if entries.is_empty() {
        return true;
    }
    let mut st = narrow_trail_sync()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for &(k, stages) in &entries {
        if let Some(&omitted) = st.narrowed_blit_omitted.get(&k) {
            if !(omitted & stages).is_empty() {
                return false;
            }
        }
    }
    for (k, stages) in entries {
        *st.elided_trail.entry(k).or_insert(MTLStages::empty()) |= stages;
    }
    true
}

/// Atomically verify that no prior `CommandList::close()` elided a trailing producer barrier for
/// any stage in `omitted_stages` on any resource in `res_ids` (or its backing `MTLHeap` if
/// placed), and record `omitted_stages` in `narrowed_blit_omitted` so any future
/// `CommandList::close()` recorded out of submission order emits its trailing barrier instead of
/// eliding any stage in `omitted_stages`.
pub(super) fn try_claim_narrowed_blit_list_start(
    res_ids: &[usize],
    omitted_stages: MTLStages,
) -> bool {
    if omitted_stages.is_empty() {
        return true;
    }
    let mut entries = Vec::with_capacity(res_ids.len() * 2);
    for &r in res_ids {
        push_narrow_trail_keys(r, omitted_stages, &mut entries);
    }
    if entries.is_empty() {
        return true;
    }
    let mut st = narrow_trail_sync()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for &(k, omitted) in &entries {
        if let Some(&elided) = st.elided_trail.get(&k) {
            if !(elided & omitted).is_empty() {
                return false;
            }
        }
    }
    for (k, omitted) in entries {
        *st.narrowed_blit_omitted
            .entry(k)
            .or_insert(MTLStages::empty()) |= omitted;
    }
    true
}

#[inline]
pub(super) fn sub_stages_preserving_all(src: MTLStages, sub: MTLStages) -> MTLStages {
    if sub == MTLStages::All {
        MTLStages::empty()
    } else if src == MTLStages::All {
        MTLStages::All
    } else {
        src - sub
    }
}

#[inline]
fn same_raster(a: &crate::state::RasterState, b: &crate::state::RasterState) -> bool {
    a.fill == b.fill
        && a.cull == b.cull
        && a.winding == b.winding
        && a.depth_bias.to_bits() == b.depth_bias.to_bits()
        && a.slope_scale.to_bits() == b.slope_scale.to_bits()
        && a.bias_clamp.to_bits() == b.bias_clamp.to_bits()
        && a.depth_clip == b.depth_clip
}

#[inline]
fn same_viewport(a: &MTLViewport, b: &MTLViewport) -> bool {
    a.originX.to_bits() == b.originX.to_bits()
        && a.originY.to_bits() == b.originY.to_bits()
        && a.width.to_bits() == b.width.to_bits()
        && a.height.to_bits() == b.height.to_bits()
        && a.znear.to_bits() == b.znear.to_bits()
        && a.zfar.to_bits() == b.zfar.to_bits()
}

/// Dirty bitmask bits for `GfxState.dirty` so updating one dynamic field (e.g. a
/// viewport or scissor) skips re-evaluating PSO, raster, depth-stencil, blend, and stencil.
pub(super) const GFX_DIRTY_PSO: u8 = 1 << 0;
pub(super) const GFX_DIRTY_VIEWPORTS: u8 = 1 << 1;
pub(super) const GFX_DIRTY_SCISSORS: u8 = 1 << 2;
pub(super) const GFX_DIRTY_BLEND: u8 = 1 << 3;
pub(super) const GFX_DIRTY_STENCIL: u8 = 1 << 4;
pub(super) const GFX_DIRTY_DEPTH_BOUNDS: u8 = 1 << 5;
pub(super) const GFX_DIRTY_SHARED: u8 =
    GFX_DIRTY_VIEWPORTS | GFX_DIRTY_SCISSORS | GFX_DIRTY_BLEND | GFX_DIRTY_STENCIL;
pub(super) const GFX_DIRTY_ALL: u8 = GFX_DIRTY_PSO | GFX_DIRTY_SHARED | GFX_DIRTY_DEPTH_BOUNDS;

/// Per-open-render-encoder state cache (`AW2_FAST_ENC_STATE=1`).
#[derive(Default)]
pub(super) struct EncRenderCache {
    pub(super) mtl_pso_ptr: usize,
    /// `air_tbuf` specialization generation of the primary Metal render/mesh PSO currently bound
    /// on the open encoder (`None` when unbound or after an ICB/utility PSO was bound).
    pub(super) pso_tbuf_gen: Option<u64>,
    pub(super) ds_ptr: usize,
    pub(super) raster: Option<crate::state::RasterState>,
    pub(super) stencil_refs: Option<(u32, u32)>,
    pub(super) blend_bits: Option<[u32; 4]>,
    pub(super) viewports: Vec<MTLViewport>,
    pub(super) scissors: Vec<MTLScissorRect>,
    pub(super) mesh_stages_bound: bool,
    pub(super) frag_rov_bound: bool,
}

impl EncRenderCache {
    #[inline]
    pub(super) fn reset(&mut self) {
        self.mtl_pso_ptr = 0;
        self.pso_tbuf_gen = None;
        self.ds_ptr = 0;
        self.raster = None;
        self.stencil_refs = None;
        self.blend_bits = None;
        self.viewports.clear();
        self.scissors.clear();
        self.mesh_stages_bound = false;
        self.frag_rov_bound = false;
    }

    #[inline]
    pub(super) fn apply_pso(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        pso: &crate::metal::pipeline::MtlRenderPipeline,
        fast: bool,
    ) {
        let ptr = pso as *const _ as usize;
        if fast && self.mtl_pso_ptr == ptr {
            stats::inc(&stats::c::enc_state_skip);
            return;
        }
        e.setRenderPipelineState(pso);
        self.mtl_pso_ptr = ptr;
        self.pso_tbuf_gen = None;
    }

    #[inline]
    pub(super) fn apply_raster(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        raster: &crate::state::RasterState,
        fast: bool,
    ) {
        if fast && self.raster.as_ref().is_some_and(|r| same_raster(r, raster)) {
            stats::inc(&stats::c::enc_state_skip);
            return;
        }
        raster.apply(e);
        self.raster = Some(*raster);
    }

    #[inline]
    pub(super) fn apply_ds(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        ds: &crate::metal::pipeline::MtlDepthStencil,
        fast: bool,
    ) {
        let ptr = ds as *const _ as usize;
        if fast && self.ds_ptr == ptr {
            stats::inc(&stats::c::enc_state_skip);
            return;
        }
        e.setDepthStencilState(Some(ds));
        self.ds_ptr = ptr;
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(super) fn apply_shared(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        size: (usize, usize),
        viewports: &[MTLViewport],
        scissors: &[Rect],
        blend_factor: [f32; 4],
        stencil_ref: u32,
        stencil_back_ref: u32,
        fast: bool,
    ) {
        self.apply_shared_dirty(
            e,
            size,
            GFX_DIRTY_SHARED,
            viewports,
            scissors,
            blend_factor,
            stencil_ref,
            stencil_back_ref,
            fast,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_shared_dirty(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        size: (usize, usize),
        dirty: u8,
        viewports: &[MTLViewport],
        scissors: &[Rect],
        blend_factor: [f32; 4],
        stencil_ref: u32,
        stencil_back_ref: u32,
        fast: bool,
    ) {
        if (dirty & GFX_DIRTY_STENCIL) != 0 {
            let sr = (stencil_ref, stencil_back_ref);
            if fast && self.stencil_refs == Some(sr) {
                stats::inc(&stats::c::enc_state_skip);
            } else {
                if stencil_ref == stencil_back_ref {
                    e.setStencilReferenceValue(stencil_ref);
                } else {
                    e.setStencilFrontReferenceValue_backReferenceValue(stencil_ref, stencil_back_ref);
                }
                self.stencil_refs = Some(sr);
            }
        }

        if (dirty & GFX_DIRTY_BLEND) != 0 {
            let bb = blend_factor.map(f32::to_bits);
            if fast && self.blend_bits == Some(bb) {
                stats::inc(&stats::c::enc_state_skip);
            } else {
                e.setBlendColorRed_green_blue_alpha(
                    blend_factor[0],
                    blend_factor[1],
                    blend_factor[2],
                    blend_factor[3],
                );
                self.blend_bits = Some(bb);
            }
        }

        if (dirty & GFX_DIRTY_VIEWPORTS) != 0 {
            let full = [MTLViewport {
                originX: 0.0,
                originY: 0.0,
                width: size.0 as f64,
                height: size.1 as f64,
                znear: 0.0,
                zfar: 1.0,
            }];
            let eff_vps: &[MTLViewport] = if viewports.is_empty() { &full } else { viewports };
            let vp_same = fast
                && self.viewports.len() == eff_vps.len()
                && self.viewports.iter().zip(eff_vps).all(|(a, b)| same_viewport(a, b));
            if vp_same {
                stats::inc(&stats::c::enc_state_skip);
            } else {
                unsafe {
                    e.setViewports_count(
                        std::ptr::NonNull::new(eff_vps.as_ptr() as *mut MTLViewport).unwrap(),
                        eff_vps.len(),
                    );
                }
                self.viewports.clear();
                self.viewports.extend_from_slice(eff_vps);
            }
        }

        if (dirty & GFX_DIRTY_SCISSORS) != 0 {
            let mut sc_buf = [MTLScissorRect { x: 0, y: 0, width: size.0, height: size.1 }; 16];
            let sc_len = if scissors.is_empty() {
                1
            } else {
                let n = scissors.len().min(sc_buf.len());
                for (dst, r) in sc_buf[..n].iter_mut().zip(&scissors[..n]) {
                    let x = (r.left.max(0) as usize).min(size.0);
                    let y = (r.top.max(0) as usize).min(size.1);
                    let r_ = (r.right.max(0) as usize).min(size.0);
                    let b = (r.bottom.max(0) as usize).min(size.1);
                    *dst = MTLScissorRect {
                        x,
                        y,
                        width: r_.saturating_sub(x),
                        height: b.saturating_sub(y),
                    };
                }
                n
            };
            let eff_scs = &sc_buf[..sc_len];
            let sc_same = fast
                && self.scissors.len() == eff_scs.len()
                && self.scissors.iter().zip(eff_scs).all(|(a, b)| {
                    a.x == b.x && a.y == b.y && a.width == b.width && a.height == b.height
                });
            if sc_same {
                stats::inc(&stats::c::enc_state_skip);
            } else {
                unsafe {
                    e.setScissorRects_count(
                        std::ptr::NonNull::new(eff_scs.as_ptr() as *mut MTLScissorRect).unwrap(),
                        sc_len,
                    );
                }
                self.scissors.clear();
                self.scissors.extend_from_slice(eff_scs);
            }
        }
    }
}

/// Access-kind refinement on an intra-compute obligation (`AW2_IB_EXACT_OBL=1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OblKind {
    Any,
    ClassSrv(u8),
    UavOrCbv,
    UavOnly,
    UavWriteOnly,
    ClassUavOnly(u8),
}

impl OblKind {
    #[inline]
    pub(super) fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Any, _) | (_, Self::Any) => Self::Any,
            (Self::ClassUavOnly(a), Self::ClassUavOnly(b)) => Self::ClassUavOnly(a | b),
            (Self::ClassUavOnly(_), _) | (_, Self::ClassUavOnly(_)) => Self::Any,
            (Self::ClassSrv(a), Self::ClassSrv(b)) => Self::ClassSrv(a | b),
            (Self::ClassSrv(c), Self::UavOrCbv | Self::UavOnly | Self::UavWriteOnly)
            | (Self::UavOrCbv | Self::UavOnly | Self::UavWriteOnly, Self::ClassSrv(c)) => {
                Self::ClassSrv(c)
            }
            (Self::UavOrCbv, Self::UavOrCbv | Self::UavOnly | Self::UavWriteOnly)
            | (Self::UavOnly | Self::UavWriteOnly, Self::UavOrCbv) => Self::UavOrCbv,
            (Self::UavOnly, Self::UavOnly | Self::UavWriteOnly)
            | (Self::UavWriteOnly, Self::UavOnly) => Self::UavOnly,
            (Self::UavWriteOnly, Self::UavWriteOnly) => Self::UavWriteOnly,
        }
    }
}

pub(super) const STAGE_FRAGMENT: usize = 3;
pub(super) const STAGE_DISPATCH: usize = 4;
pub(super) const STAGE_BLIT: usize = 5;
pub(super) const STAGE_ACCEL: usize = 6;
pub(super) const STAGE_BITS: [MTLStages; 7] = [
    MTLStages::Vertex,
    MTLStages::Object,
    MTLStages::Mesh,
    MTLStages::Fragment,
    MTLStages::Dispatch,
    MTLStages::Blit,
    MTLStages::AccelerationStructure,
];

/// Transitive queue-barrier synchronization watermark per Metal stage (`g34` / `g35` / `g47`).
#[derive(Clone, Copy, Debug)]
pub(super) struct StageSync {
    pub(super) pre_list_all: bool,
    pub(super) pre_list_stages: MTLStages,
    pub(super) gen: [u32; 7],
    pub(super) disp_gen: u32,
    pub(super) as_gen: u32,
    pub(super) gfx_uav_gen: u32,
}

impl Default for StageSync {
    #[inline]
    fn default() -> Self {
        Self {
            pre_list_all: false,
            pre_list_stages: MTLStages::empty(),
            gen: [0; 7],
            disp_gen: 0,
            as_gen: 0,
            gfx_uav_gen: 0,
        }
    }
}

impl StageSync {
    #[inline]
    pub(super) fn merge(&mut self, other: Self) {
        self.pre_list_all |= other.pre_list_all;
        self.pre_list_stages |= other.pre_list_stages;
        for i in 0..7 {
            self.gen[i] = self.gen[i].max(other.gen[i]);
        }
        self.disp_gen = self.disp_gen.max(other.disp_gen);
        self.as_gen = self.as_gen.max(other.as_gen);
        self.gfx_uav_gen = self.gfx_uav_gen.max(other.gfx_uav_gen);
    }
}

/// Compact inline-backed buffer sub-range list avoiding heap allocation for the
/// common 1-sub-range case while keeping `IbObl` compact (32 bytes for `Option<SmallSpans>`).
#[derive(Clone, Debug)]
pub(super) enum SmallSpans {
    Empty,
    Inline(SubRange),
    Heap(Vec<SubRange>),
}

impl SmallSpans {
    #[inline]
    pub(super) const fn new() -> Self {
        Self::Empty
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Inline(_) => false,
            Self::Heap(v) => v.is_empty(),
        }
    }

    #[inline]
    pub(super) fn as_slice(&self) -> &[SubRange] {
        match self {
            Self::Empty => &[],
            Self::Inline(s) => std::slice::from_ref(s),
            Self::Heap(v) => v.as_slice(),
        }
    }

    #[inline]
    pub(super) fn push_coalesced(&mut self, s: SubRange) {
        if s.lo >= s.hi {
            return;
        }
        match self {
            Self::Empty => *self = Self::Inline(s),
            Self::Inline(e) => {
                if e.r == s.r && e.lo <= s.hi && s.lo <= e.hi {
                    e.lo = e.lo.min(s.lo);
                    e.hi = e.hi.max(s.hi);
                } else {
                    let prev = *e;
                    let mut v = Vec::with_capacity(4);
                    v.push(prev);
                    v.push(s);
                    *self = Self::Heap(v);
                }
            }
            Self::Heap(v) => push_subrange(v, s),
        }
    }

    #[inline]
    pub(super) fn extend_coalesced(&mut self, src: &Self) {
        for &s in src.as_slice() {
            self.push_coalesced(s);
        }
    }
}

impl std::ops::Deref for SmallSpans {
    type Target = [SubRange];

    #[inline]
    fn deref(&self) -> &[SubRange] {
        self.as_slice()
    }
}

/// One pending intra-compute obligation (`AW2_IB_TIGHT=1`).
#[derive(Clone, Debug)]
pub(super) struct IbObl {
    pub(super) r: usize,
    pub(super) after: MTLStages,
    pub(super) before: MTLStages,
    pub(super) kind: OblKind,
    pub(super) spans: Option<SmallSpans>,
}

#[derive(Clone, Copy)]
pub(super) struct DispatchExact<'a> {
    pub(super) uav_exact: bool,
    pub(super) full_read_exact: bool,
    pub(super) bounded_read_exact: bool,
    pub(super) touches_textures: bool,
    pub(super) unbounded_srv_classes: u8,
    pub(super) uav_classes: u8,
    pub(super) read_classes: u8,
    pub(super) exact_read_only_classes: u8,
    pub(super) uav_srv_classes: u8,
    pub(super) hk: HandleKindProfile,
    pub(super) uavs: &'a [usize],
    pub(super) bounded_reads: &'a [usize],
    pub(super) uav_spans: Option<&'a [SubRange]>,
    pub(super) bounded_read_spans: Option<&'a [SubRange]>,
}

pub(super) struct DynSnapshot {
    pub(super) viewports: Vec<MTLViewport>,
    pub(super) scissors: Vec<Rect>,
    pub(super) blend_factor: [f32; 4],
    pub(super) stencil_ref: u32,
    pub(super) stencil_back_ref: u32,
}

pub(super) struct DirectBind {
    pub(super) heaps: [u64; 2],
    pub(super) root: u64,
    pub(super) pa: u64,
    pub(super) ia: u64,
    pub(super) vbs: Vec<(u32, u64, usize)>,
}

#[derive(Default)]
pub(super) struct CsBindCache {
    pub(super) valid: bool,
    pub(super) pso_uid: u64,
    pub(super) want_spans: bool,
    pub(super) want_bounded: bool,
    pub(super) buf_gen: u64,
    pub(super) tex_gen: u64,
    pub(super) used_buf: bool,
    pub(super) used_tex: bool,
    pub(super) desc_gen: u64,
    pub(super) root_gen: u64,
    pub(super) heap0_base: u64,
    pub(super) uav_tok_end: usize,
    pub(super) tokens: Vec<u64>,
    pub(super) uav_exact: bool,
    pub(super) full_read_exact: bool,
    pub(super) bounded_read_exact: bool,
    pub(super) uavs: Vec<usize>,
    pub(super) reads: Vec<usize>,
    pub(super) uav_spans: Vec<SubRange>,
    pub(super) read_spans: Vec<SubRange>,
}

impl CsBindCache {
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(super) fn matches_gen(
        &self,
        pso_uid: u64,
        want_spans: bool,
        buf_gen: u64,
        tex_gen: u64,
        desc_gen: u64,
        root_gen: u64,
        heap0_base: u64,
    ) -> bool {
        self.valid
            && self.pso_uid == pso_uid
            && self.want_spans == want_spans
            && self.want_bounded
            && (!self.used_buf || self.buf_gen == buf_gen)
            && (!self.used_tex || self.tex_gen == tex_gen)
            && self.desc_gen == desc_gen
            && self.root_gen == root_gen
            && self.heap0_base == heap0_base
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(super) fn matches_header(
        &self,
        pso_uid: u64,
        want_spans: bool,
        want_bounded: bool,
        buf_gen: u64,
        tex_gen: u64,
        heap0_base: u64,
    ) -> bool {
        self.valid
            && self.pso_uid == pso_uid
            && self.want_spans == want_spans
            && self.want_bounded == want_bounded
            && (!self.used_buf || self.buf_gen == buf_gen)
            && (!self.used_tex || self.tex_gen == tex_gen)
            && self.heap0_base == heap0_base
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(super) fn store(
        &mut self,
        pso_uid: u64,
        want_spans: bool,
        want_bounded: bool,
        buf_gen: u64,
        tex_gen: u64,
        used_buf: bool,
        used_tex: bool,
        desc_gen: u64,
        root_gen: u64,
        heap0_base: u64,
        uav_tok_end: usize,
        tokens: &mut Vec<u64>,
        uav_exact: bool,
        full_read_exact: bool,
        bounded_read_exact: bool,
        uavs: &[usize],
        reads: &[usize],
        uav_spans: &[SubRange],
        read_spans: &[SubRange],
    ) {
        self.valid = true;
        self.pso_uid = pso_uid;
        self.want_spans = want_spans;
        self.want_bounded = want_bounded;
        self.buf_gen = buf_gen;
        self.tex_gen = tex_gen;
        self.used_buf = used_buf;
        self.used_tex = used_tex;
        self.desc_gen = desc_gen;
        self.root_gen = root_gen;
        self.heap0_base = heap0_base;
        self.uav_tok_end = uav_tok_end;
        std::mem::swap(&mut self.tokens, tokens);
        self.uav_exact = uav_exact;
        self.full_read_exact = full_read_exact;
        self.bounded_read_exact = bounded_read_exact;
        self.uavs.clear();
        self.uavs.extend_from_slice(uavs);
        self.reads.clear();
        self.reads.extend_from_slice(reads);
        self.uav_spans.clear();
        if want_spans {
            self.uav_spans.extend_from_slice(uav_spans);
        }
        self.read_spans.clear();
        if want_spans {
            self.read_spans.extend_from_slice(read_spans);
        }
    }
}

/// Per-stage token-validated bind cache (VS or PS) inside [`GfxBindCache`].
#[derive(Default)]
pub(super) struct StageBindCache {
    pub(super) valid: bool,
    pub(super) pso_uid: u64,
    pub(super) mode_flags: u8,
    pub(super) buf_gen: u64,
    pub(super) tex_gen: u64,
    pub(super) used_buf: bool,
    pub(super) used_tex: bool,
    pub(super) heap0_base: u64,
    pub(super) uav_tok_end: usize,
    pub(super) tokens: Vec<u64>,
    /// Per-token resolved resource keys mirroring `tokens` 1-to-1 when `slot_keys_valid`.
    /// Unchanged tokens reuse their resolved key with zero `BufVaCache`/`TexIdCache` lookups.
    pub(super) slot_keys: Vec<usize>,
    pub(super) slot_keys_valid: bool,
    /// True when `root_bind_gen` / `param_vals` / `run_snaps` snapshot is valid for O(1)
    /// short-circuiting `resolve_gfx_stage_cached` without re-reading `heap0`.
    pub(super) fast_gen_valid: bool,
    pub(super) root_bind_gen: u64,
    pub(super) params_tracked: bool,
    pub(super) param_vals: [u64; crate::metal::pipeline::MAX_STAGE_TRACKED_PARAMS],
    pub(super) desc_layout_gen: u64,
    /// Per-`TableRun` GPU base + 64 KiB stripe snapshot (`uav` runs followed by
    /// `bounded_read` runs) enabling both stage-level and per-run O(1) skips.
    pub(super) run_snaps: Vec<crate::metal::pipeline::TableRunSnap>,
    pub(super) run_snaps_valid: bool,
    pub(super) uav_run_end: usize,
    pub(super) unb: u8,
    pub(super) slot_failed: bool,
    pub(super) uav_unb: bool,
    pub(super) exact: Vec<usize>,
    pub(super) uav_exact: Vec<usize>,
    /// Monotonic generation bumped only when `exact` changes.
    pub(super) exact_gen: u64,
    /// Monotonic generation bumped only when `uav_exact` changes.
    pub(super) uav_gen: u64,
}

impl StageBindCache {
    #[inline]
    pub(super) fn matches_header(
        &self,
        pso_uid: u64,
        mode_flags: u8,
        buf_gen: u64,
        tex_gen: u64,
        heap0_base: u64,
    ) -> bool {
        self.valid
            && self.pso_uid == pso_uid
            && self.mode_flags == mode_flags
            && self.heap0_base == heap0_base
            && (!self.used_buf || self.buf_gen == buf_gen)
            && (!self.used_tex || self.tex_gen == tex_gen)
    }

    #[inline]
    pub(super) fn bump_exact_gen_if_changed(&mut self, prev: &[usize]) {
        if self.exact != prev {
            self.exact_gen = self.exact_gen.wrapping_add(1).max(1);
        }
    }

    #[inline]
    pub(super) fn bump_uav_gen_if_changed(&mut self, prev: &[usize]) {
        if self.uav_exact != prev {
            self.uav_gen = self.uav_gen.wrapping_add(1).max(1);
        }
    }
}

/// Independent VB/IB/indirect/predication buffer-VA cache inside [`GfxBindCache`].
#[derive(Default)]
pub(super) struct IaBindCache {
    pub(super) valid: bool,
    pub(super) buf_gen: u64,
    pub(super) flags: u8,
    pub(super) vertex_slots: u32,
    pub(super) used_buf: bool,
    pub(super) vas: Vec<u64>,
    pub(super) unb: u8,
    pub(super) va_failed: bool,
    pub(super) exact: Vec<usize>,
    /// Monotonic generation bumped only when `exact` changes.
    pub(super) exact_gen: u64,
}

impl IaBindCache {
    #[inline]
    pub(super) fn bump_exact_gen_if_changed(&mut self, prev: &[usize]) {
        if self.exact != prev {
            self.exact_gen = self.exact_gen.wrapping_add(1).max(1);
        }
    }
}

/// Per-command-list split graphics bind cache: independent VS slots, PS slots,
/// and IA (VB/IB/indirect/pred) VAs so changing a VB or per-object VS CBV does
/// not re-extract or re-resolve unchanged PS descriptor tables.
#[derive(Default)]
pub(super) struct GfxBindCache {
    pub(super) vs: StageBindCache,
    pub(super) ps: StageBindCache,
    pub(super) ia: IaBindCache,
    pub(super) uav_unb: bool,
    pub(super) prev_exact: Vec<usize>,
    pub(super) prev_uav: Vec<usize>,
}

impl GfxBindCache {
    #[inline]
    pub(super) fn invalidate(&mut self) {
        self.vs.valid = false;
        self.vs.slot_keys_valid = false;
        self.vs.fast_gen_valid = false;
        self.vs.run_snaps_valid = false;
        self.ps.valid = false;
        self.ps.slot_keys_valid = false;
        self.ps.fast_gen_valid = false;
        self.ps.run_snaps_valid = false;
        self.ia.valid = false;
    }

    #[inline]
    pub(super) fn pre_unb(&self) -> u8 {
        self.vs.unb | self.ia.unb
    }
}

pub(super) struct DrawSegExact {
    pub(super) eff_reads: u8,
    pub(super) srv_uav_pre_reads: u8,
    pub(super) ps_reads: u8,
    pub(super) ps_srv_uav_reads: u8,
    pub(super) pre_hk: u32,
    pub(super) ps_hk: u32,
    pub(super) pre_unb_hk: u32,
    pub(super) ps_unb_hk: u32,
    pub(super) writes_uav: bool,
    pub(super) vs_writes_uav: bool,
    pub(super) ps_writes_uav: bool,
    pub(super) uses_uav: bool,
    pub(super) pre_unb: u8,
    pub(super) pre_exact: Vec<usize>,
    pub(super) ps_unb: u8,
    pub(super) ps_exact: Vec<usize>,
    pub(super) uav_unb: bool,
    pub(super) uav_exact: Vec<usize>,
}

pub(super) enum DrawOp {
    Icb {
        ex: Option<Retained<crate::metal::indirect_icb::MtlRenderPso>>,
        params_va: u64,
        max_count: u32,
        location: u32,
        icb: Retained<crate::metal::indirect_icb::MtlIcb>,
        range_out: u64,
        args_va: u64,
        args_bytes: u64,
        count_va: u64,
        pred_va: u64,
        pred_op: u32,
    },
    Draw {
        bind: DirectBind,
        prim: MTLPrimitiveType,
        first_vertex: usize,
        vertices: usize,
        instances: usize,
        first_instance: usize,
    },
    DrawIndexed {
        bind: DirectBind,
        prim: MTLPrimitiveType,
        indices: usize,
        index_type: MTLIndexType,
        ib_va: u64,
        ib_len: usize,
        instances: usize,
        base_vertex: isize,
        first_instance: usize,
    },
}

pub(super) struct DrawSeg {
    pub(super) pso: Arc<GraphicsPipeline>,
    pub(super) dyn_idx: u32,
    pub(super) deferred_meta: Option<Box<DrawSegExact>>,
    pub(super) op: DrawOp,
}

/// D3D12 resource state bits that permit GPU writes.
pub(super) const D3D12_WRITE_STATES: u32 =
    0x4 | 0x8 | 0x10 | 0x100 | 0x400 | 0x1000 | 0x20000 | 0x80000 | 0x800000;
/// Known D3D12 non-zero read-only state bits.
pub(super) const D3D12_READ_ONLY_MASK: u32 =
    0x1 | 0x2 | 0x20 | 0x40 | 0x80 | 0x200 | 0x800 | 0x2000 | 0x40_0000 | 0x100_0000 | 0x100_00
        | 0x40000 | 0x200000;

/// Returns `true` when transitioning `s0 -> s1` is a pure read-to-read state
/// change between known non-COMMON D3D12 read states.
#[inline]
pub fn is_read_to_read_transition(s0: u32, s1: u32) -> bool {
    s0 != 0
        && s1 != 0
        && ((s0 | s1) & D3D12_WRITE_STATES) == 0
        && ((s0 | s1) & !D3D12_READ_ONLY_MASK) == 0
}

/// Vertex/object/mesh stages.
pub(super) const PRE_RASTER: MTLStages =
    MTLStages::Vertex.union(MTLStages::Object).union(MTLStages::Mesh);
/// Stages work in a compute/blit encoder runs in.
pub(super) const COMPUTE_STAGES: MTLStages = MTLStages::Dispatch
    .union(MTLStages::Blit)
    .union(MTLStages::AccelerationStructure);

/// No deferred pre-raster obligations. Per-class arrays are indexed 0 =
/// textures, 1 = buffers.
pub(super) const NO_VTX: [Option<(MTLStages, MTLStages)>; 2] = [None, None];

/// Union of two (after, before) barrier obligations.
pub(super) fn merge_vtx(
    a: Option<(MTLStages, MTLStages)>,
    b: Option<(MTLStages, MTLStages)>,
) -> Option<(MTLStages, MTLStages)> {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => Some((a0 | b0, a1 | b1)),
        (x, None) | (None, x) => x,
    }
}

/// Class bits of barrier resource `r` (`*const Resource`; 0 = any resource).
pub(super) fn res_class(r: usize) -> u8 {
    use crate::metal::pipeline::{READS_BUF, READS_TEX};
    if r == 0 {
        return READS_TEX | READS_BUF;
    }
    if unsafe { (*(r as *const Resource)).desc.Dimension } == crate::types::dim::BUFFER {
        READS_BUF
    } else {
        READS_TEX
    }
}

/// Lightweight stage-mask-only accumulator matching [`SplitPend`] (72 bytes vs 272 bytes)
/// for stack-local barrier batch accumulation in `barrier_list_with`, avoiding per-call
/// zeroing and copying of seven `[u32; 7]` requirement arrays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SplitMasks {
    pub(super) vtx_after: MTLStages,
    pub(super) frag_after: MTLStages,
    pub(super) disp_after: MTLStages,
    pub(super) blit_after: MTLStages,
    pub(super) as_after: MTLStages,
    pub(super) soft_after: [MTLStages; 2],
    pub(super) soft_before: [MTLStages; 2],
}

impl Default for SplitMasks {
    #[inline]
    fn default() -> Self {
        Self {
            vtx_after: MTLStages::empty(),
            frag_after: MTLStages::empty(),
            disp_after: MTLStages::empty(),
            blit_after: MTLStages::empty(),
            as_after: MTLStages::empty(),
            soft_after: [MTLStages::empty(); 2],
            soft_before: [MTLStages::empty(); 2],
        }
    }
}

impl SplitMasks {
    #[inline]
    pub(super) fn add(&mut self, after: MTLStages, before: MTLStages, soft: [MTLStages; 2]) {
        if after.is_empty() || (before | soft[0] | soft[1]).is_empty() {
            return;
        }
        if before == MTLStages::All {
            self.vtx_after |= after;
            self.frag_after |= after;
            self.disp_after |= after;
            self.blit_after |= after;
            self.as_after |= after;
            return;
        }
        if before.intersects(PRE_RASTER) {
            self.vtx_after |= after;
        }
        if before.contains(MTLStages::Fragment) {
            self.frag_after |= after;
        }
        if before.contains(MTLStages::Dispatch) {
            self.disp_after |= after;
        }
        if before.contains(MTLStages::Blit) {
            self.blit_after |= after;
        }
        if before.contains(MTLStages::AccelerationStructure) {
            self.as_after |= after;
        }
        if !soft[0].is_empty() {
            self.soft_after[0] |= after;
            self.soft_before[0] |= soft[0];
        }
        if !soft[1].is_empty() {
            self.soft_after[1] |= after;
            self.soft_before[1] |= soft[1];
        }
    }
}

/// Per-consumer-stage producer stage masks (`AW2_RENDER_SPLIT_STAGE_SYNC=1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SplitPend {
    pub(super) vtx_after: MTLStages,
    pub(super) frag_after: MTLStages,
    pub(super) disp_after: MTLStages,
    pub(super) blit_after: MTLStages,
    pub(super) as_after: MTLStages,
    pub(super) soft_after: [MTLStages; 2],
    pub(super) soft_before: [MTLStages; 2],
    pub(super) vtx_req: [u32; 7],
    pub(super) frag_req: [u32; 7],
    pub(super) disp_req: [u32; 7],
    pub(super) blit_req: [u32; 7],
    pub(super) as_req: [u32; 7],
    pub(super) soft_req: [[u32; 7]; 2],
    /// True iff `blit_after` currently holds only `MTLStages::Blit` obligations
    /// added by consecutive `resolve_counters` calls (so disjoint consecutive
    /// `ResolveQueryData(TIMESTAMP)` calls do not force a dummy compute encoder
    /// between them).
    pub(super) blit_from_ts_resolve_only: bool,
}

impl Default for SplitPend {
    #[inline]
    fn default() -> Self {
        Self {
            vtx_after: MTLStages::empty(),
            frag_after: MTLStages::empty(),
            disp_after: MTLStages::empty(),
            blit_after: MTLStages::empty(),
            as_after: MTLStages::empty(),
            soft_after: [MTLStages::empty(); 2],
            soft_before: [MTLStages::empty(); 2],
            vtx_req: [0; 7],
            frag_req: [0; 7],
            disp_req: [0; 7],
            blit_req: [0; 7],
            as_req: [0; 7],
            soft_req: [[0; 7]; 2],
            blit_from_ts_resolve_only: false,
        }
    }
}

#[inline]
pub(super) fn merge_req_all(dst: &mut [u32; 7], src: &[u32; 7]) {
    for i in 0..7 {
        dst[i] = dst[i].max(src[i]);
    }
}

#[inline(always)]
pub(super) fn merge_req_for_after(dst: &mut [u32; 7], after: MTLStages, src: &[u32; 7]) {
    if after.is_empty() {
        return;
    }
    if after == MTLStages::All {
        dst[0] = dst[0].max(src[0]);
        dst[1] = dst[1].max(src[1]);
        dst[2] = dst[2].max(src[2]);
        dst[3] = dst[3].max(src[3]);
        dst[4] = dst[4].max(src[4]);
        dst[5] = dst[5].max(src[5]);
        dst[6] = dst[6].max(src[6]);
        return;
    }
    if after.contains(STAGE_BITS[0]) {
        dst[0] = dst[0].max(src[0]);
    }
    if after.contains(STAGE_BITS[1]) {
        dst[1] = dst[1].max(src[1]);
    }
    if after.contains(STAGE_BITS[2]) {
        dst[2] = dst[2].max(src[2]);
    }
    if after.contains(STAGE_BITS[3]) {
        dst[3] = dst[3].max(src[3]);
    }
    if after.contains(STAGE_BITS[4]) {
        dst[4] = dst[4].max(src[4]);
    }
    if after.contains(STAGE_BITS[5]) {
        dst[5] = dst[5].max(src[5]);
    }
    if after.contains(STAGE_BITS[6]) {
        dst[6] = dst[6].max(src[6]);
    }
}

impl SplitPend {
    #[inline]
    pub(super) fn add_with_req(
        &mut self,
        after: MTLStages,
        before: MTLStages,
        soft: [MTLStages; 2],
        req: [u32; 7],
    ) {
        if after.is_empty() || (before | soft[0] | soft[1]).is_empty() {
            return;
        }
        if before == MTLStages::All {
            self.vtx_after |= after;
            self.frag_after |= after;
            self.disp_after |= after;
            self.blit_after |= after;
            self.blit_from_ts_resolve_only = false;
            self.as_after |= after;
            merge_req_for_after(&mut self.vtx_req, after, &req);
            merge_req_for_after(&mut self.frag_req, after, &req);
            merge_req_for_after(&mut self.disp_req, after, &req);
            merge_req_for_after(&mut self.blit_req, after, &req);
            merge_req_for_after(&mut self.as_req, after, &req);
            return;
        }
        if before.intersects(PRE_RASTER) {
            self.vtx_after |= after;
            merge_req_for_after(&mut self.vtx_req, after, &req);
        }
        if before.contains(MTLStages::Fragment) {
            self.frag_after |= after;
            merge_req_for_after(&mut self.frag_req, after, &req);
        }
        if before.contains(MTLStages::Dispatch) {
            self.disp_after |= after;
            merge_req_for_after(&mut self.disp_req, after, &req);
        }
        if before.contains(MTLStages::Blit) {
            self.blit_after |= after;
            self.blit_from_ts_resolve_only = false;
            merge_req_for_after(&mut self.blit_req, after, &req);
        }
        if before.contains(MTLStages::AccelerationStructure) {
            self.as_after |= after;
            merge_req_for_after(&mut self.as_req, after, &req);
        }
        for i in 0..2 {
            if !soft[i].is_empty() {
                self.soft_after[i] |= after;
                self.soft_before[i] |= soft[i];
                merge_req_for_after(&mut self.soft_req[i], after, &req);
            }
        }
    }

    #[inline]
    pub(super) fn bump_for_ran(&mut self, ran: MTLStages, cur_gen: &[u32; 7]) {
        if ran.is_empty() {
            return;
        }
        for (pi, &bit) in STAGE_BITS.iter().enumerate() {
            if !ran.contains(bit) {
                continue;
            }
            let g = cur_gen[pi];
            for (a, r) in [
                (self.vtx_after, &mut self.vtx_req),
                (self.frag_after, &mut self.frag_req),
                (self.disp_after, &mut self.disp_req),
                (self.blit_after, &mut self.blit_req),
                (self.as_after, &mut self.as_req),
            ] {
                if a == MTLStages::All || a.contains(bit) {
                    r[pi] = r[pi].max(g);
                }
            }
            for i in 0..2 {
                let a = self.soft_after[i];
                if !self.soft_before[i].is_empty() && (a == MTLStages::All || a.contains(bit)) {
                    self.soft_req[i][pi] = self.soft_req[i][pi].max(g);
                }
            }
        }
    }

    #[inline]
    pub(super) fn merge_masks(&mut self, other: &SplitMasks, req: &[u32; 7]) {
        if !other.vtx_after.is_empty() {
            self.vtx_after |= other.vtx_after;
            merge_req_for_after(&mut self.vtx_req, other.vtx_after, req);
        }
        if !other.frag_after.is_empty() {
            self.frag_after |= other.frag_after;
            merge_req_for_after(&mut self.frag_req, other.frag_after, req);
        }
        if !other.disp_after.is_empty() {
            self.disp_after |= other.disp_after;
            merge_req_for_after(&mut self.disp_req, other.disp_after, req);
        }
        if !other.blit_after.is_empty() {
            self.blit_after |= other.blit_after;
            self.blit_from_ts_resolve_only = false;
            merge_req_for_after(&mut self.blit_req, other.blit_after, req);
        }
        if !other.as_after.is_empty() {
            self.as_after |= other.as_after;
            merge_req_for_after(&mut self.as_req, other.as_after, req);
        }
        if !other.soft_after[0].is_empty() && !other.soft_before[0].is_empty() {
            self.soft_after[0] |= other.soft_after[0];
            self.soft_before[0] |= other.soft_before[0];
            merge_req_for_after(&mut self.soft_req[0], other.soft_after[0], req);
        }
        if !other.soft_after[1].is_empty() && !other.soft_before[1].is_empty() {
            self.soft_after[1] |= other.soft_after[1];
            self.soft_before[1] |= other.soft_before[1];
            merge_req_for_after(&mut self.soft_req[1], other.soft_after[1], req);
        }
    }

    #[inline]
    pub(super) fn merge(&mut self, other: Self) {
        self.vtx_after |= other.vtx_after;
        self.frag_after |= other.frag_after;
        self.disp_after |= other.disp_after;
        if !other.blit_after.is_empty() {
            self.blit_from_ts_resolve_only = false;
        }
        self.blit_after |= other.blit_after;
        self.as_after |= other.as_after;
        merge_req_for_after(&mut self.vtx_req, other.vtx_after, &other.vtx_req);
        merge_req_for_after(&mut self.frag_req, other.frag_after, &other.frag_req);
        merge_req_for_after(&mut self.disp_req, other.disp_after, &other.disp_req);
        merge_req_for_after(&mut self.blit_req, other.blit_after, &other.blit_req);
        merge_req_for_after(&mut self.as_req, other.as_after, &other.as_req);
        for i in 0..2 {
            if !other.soft_after[i].is_empty() && !other.soft_before[i].is_empty() {
                self.soft_after[i] |= other.soft_after[i];
                self.soft_before[i] |= other.soft_before[i];
                merge_req_for_after(
                    &mut self.soft_req[i],
                    other.soft_after[i],
                    &other.soft_req[i],
                );
            }
        }
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        (self.vtx_after
            | self.frag_after
            | self.disp_after
            | self.blit_after
            | self.as_after
            | self.soft_after[0]
            | self.soft_after[1])
            .is_empty()
    }

    #[inline]
    pub(super) fn has_compute(&self) -> bool {
        !(self.disp_after | self.blit_after | self.as_after).is_empty()
    }

    #[inline]
    pub(super) fn has_compute_for(&self, op_stage: MTLStages) -> bool {
        !self.after_for_compute_stage(op_stage).is_empty()
    }

    #[inline]
    pub(super) fn take_compute(&mut self) -> (MTLStages, MTLStages) {
        let (a, b, _) = self.take_compute_for(COMPUTE_STAGES);
        (a, b)
    }

    #[inline]
    pub(super) fn take_compute_for(
        &mut self,
        op_stage: MTLStages,
    ) -> (MTLStages, MTLStages, [u32; 7]) {
        let mut a = MTLStages::empty();
        let mut b = MTLStages::empty();
        let mut req = [0u32; 7];
        if op_stage.contains(MTLStages::Dispatch) && !self.disp_after.is_empty() {
            let da = std::mem::replace(&mut self.disp_after, MTLStages::empty());
            let dr = std::mem::take(&mut self.disp_req);
            a |= da;
            b |= MTLStages::Dispatch;
            merge_req_for_after(&mut req, da, &dr);
        }
        if op_stage.contains(MTLStages::Blit) && !self.blit_after.is_empty() {
            let ba = std::mem::replace(&mut self.blit_after, MTLStages::empty());
            let br = std::mem::take(&mut self.blit_req);
            self.blit_from_ts_resolve_only = false;
            a |= ba;
            b |= MTLStages::Blit;
            merge_req_for_after(&mut req, ba, &br);
        }
        if op_stage.contains(MTLStages::AccelerationStructure) && !self.as_after.is_empty() {
            let aa = std::mem::replace(&mut self.as_after, MTLStages::empty());
            let ar = std::mem::take(&mut self.as_req);
            a |= aa;
            b |= MTLStages::AccelerationStructure;
            merge_req_for_after(&mut req, aa, &ar);
        }
        (a, b, req)
    }

    #[inline]
    pub(super) fn after_for_compute_stage(&self, op_stage: MTLStages) -> MTLStages {
        let mut a = MTLStages::empty();
        if op_stage.contains(MTLStages::Dispatch) {
            a |= self.disp_after;
        }
        if op_stage.contains(MTLStages::Blit) {
            a |= self.blit_after;
        }
        if op_stage.contains(MTLStages::AccelerationStructure) {
            a |= self.as_after;
        }
        a
    }

    #[inline]
    pub(super) fn to_legacy(&self) -> (MTLStages, MTLStages, [MTLStages; 2]) {
        let mut a = MTLStages::empty();
        let mut b = MTLStages::empty();
        let mut s = [MTLStages::empty(); 2];
        if !self.vtx_after.is_empty() {
            a |= self.vtx_after;
            b |= PRE_RASTER;
        }
        if !self.frag_after.is_empty() {
            a |= self.frag_after;
            b |= MTLStages::Fragment;
        }
        if !self.disp_after.is_empty() {
            a |= self.disp_after;
            b |= MTLStages::Dispatch;
        }
        if !self.blit_after.is_empty() {
            a |= self.blit_after;
            b |= MTLStages::Blit;
        }
        if !self.as_after.is_empty() {
            a |= self.as_after;
            b |= MTLStages::AccelerationStructure;
        }
        for i in 0..2 {
            if !self.soft_after[i].is_empty() && !self.soft_before[i].is_empty() {
                a |= self.soft_after[i];
                s[i] = self.soft_before[i];
            }
        }
        (a, b, s)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CsMidResObl {
    pub(super) r: usize,
    pub(super) disp_after: MTLStages,
    pub(super) blit_after: MTLStages,
    pub(super) as_after: MTLStages,
    pub(super) req: [u32; 7],
}

/// Zero-reallocation replacement for `Option<Vec<T>>`, with a 64-bit bloom filter
/// for fast O(1) negative membership checks and a lazily-allocated open-addressed
/// hash table (`hash_slots`) so large `TrackedSet<usize>` sets maintain O(1) inserts
/// and lookups during repeated dispatch merges (`ib_merge_set`).
#[derive(Clone, Debug)]
pub(super) struct TrackedSet<T> {
    pub(super) exact: bool,
    pub(super) bloom: u64,
    pub(super) items: Vec<T>,
    pub(super) hash_slots: Vec<usize>,
}

const TRACKED_SET_HASH_THRESHOLD: usize = 12;

impl<T> TrackedSet<T> {
    #[inline]
    pub(super) fn new_exact() -> Self {
        Self { exact: true, bloom: 0, items: Vec::new(), hash_slots: Vec::new() }
    }

    #[inline]
    pub(super) fn clear_exact(&mut self) {
        self.exact = true;
        self.bloom = 0;
        self.items.clear();
        self.hash_slots.clear();
    }

    #[inline]
    pub(super) fn invalidate(&mut self) {
        self.exact = false;
        self.bloom = 0;
        self.items.clear();
        self.hash_slots.clear();
    }

    #[inline]
    pub(super) fn is_exact(&self) -> bool {
        self.exact
    }

    #[inline]
    pub(super) fn as_slice(&self) -> Option<&[T]> {
        self.exact.then_some(self.items.as_slice())
    }

    #[inline]
    pub(super) fn copy_from(&mut self, other: &Self)
    where
        T: Copy,
    {
        self.exact = other.exact;
        self.bloom = other.bloom;
        self.items.clear();
        self.hash_slots.clear();
        if other.exact {
            self.items.extend_from_slice(&other.items);
            if !other.hash_slots.is_empty() {
                self.hash_slots.extend_from_slice(&other.hash_slots);
            }
        }
    }
}

#[inline(always)]
pub(super) fn res_bloom_bit(r: usize) -> u64 {
    1u64 << (((r as u64 >> 6).wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 58)
}

#[inline(always)]
fn res_hash_idx(r: usize, mask: usize) -> usize {
    (((r as u64 >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 32) as usize & mask
}

impl TrackedSet<usize> {
    #[cold]
    fn rebuild_hash_table(&mut self, cap: usize) {
        self.hash_slots.clear();
        self.hash_slots.resize(cap, 0);
        let mask = cap - 1;
        for &k in &self.items {
            if k == 0 {
                continue;
            }
            let mut idx = res_hash_idx(k, mask);
            while self.hash_slots[idx] != 0 {
                idx = (idx + 1) & mask;
            }
            self.hash_slots[idx] = k;
        }
    }

    #[inline(always)]
    fn insert_into_hash_slots(&mut self, r: usize) -> bool {
        let cap = self.hash_slots.len();
        let mask = cap - 1;
        let mut idx = res_hash_idx(r, mask);
        loop {
            let slot = self.hash_slots[idx];
            if slot == r {
                return false;
            }
            if slot == 0 {
                self.hash_slots[idx] = r;
                return true;
            }
            idx = (idx + 1) & mask;
        }
    }

    #[inline(always)]
    fn hash_contains(&self, r: usize) -> bool {
        let mask = self.hash_slots.len() - 1;
        let mut idx = res_hash_idx(r, mask);
        loop {
            let slot = self.hash_slots[idx];
            if slot == r {
                return true;
            }
            if slot == 0 {
                return false;
            }
            idx = (idx + 1) & mask;
        }
    }

    /// Insert `r` into an exact resource set in O(1) amortized time (bloom filter for
    /// new keys, inline linear scan up to 12 items, lazy open-addressed hash table beyond).
    #[inline(always)]
    pub(super) fn insert_res(&mut self, r: usize) {
        let bit = res_bloom_bit(r);
        if (self.bloom & bit) == 0 {
            self.bloom |= bit;
            self.items.push(r);
            if r != 0 {
                if !self.hash_slots.is_empty() {
                    if self.items.len() * 2 >= self.hash_slots.len() {
                        self.rebuild_hash_table(self.hash_slots.len() * 2);
                    } else {
                        self.insert_into_hash_slots(r);
                    }
                } else if self.items.len() > TRACKED_SET_HASH_THRESHOLD {
                    self.rebuild_hash_table(64);
                }
            }
        } else if r != 0 && !self.hash_slots.is_empty() {
            if self.insert_into_hash_slots(r) {
                self.items.push(r);
                if self.items.len() * 2 >= self.hash_slots.len() {
                    self.rebuild_hash_table(self.hash_slots.len() * 2);
                }
            }
        } else if !self.items.contains(&r) {
            self.items.push(r);
            if r != 0 && self.items.len() > TRACKED_SET_HASH_THRESHOLD {
                self.rebuild_hash_table(64);
            }
        }
    }

    /// Exact resource hit test (`true` when non-exact / poisoned, `!items.is_empty()` for `r == 0`,
    /// or O(1) bloom + hash/small-vec membership for `r != 0`).
    #[inline(always)]
    pub(super) fn hits_res(&self, r: usize) -> bool {
        if !self.exact {
            return true;
        }
        if r == 0 {
            !self.items.is_empty()
        } else if (self.bloom & res_bloom_bit(r)) == 0 {
            false
        } else if !self.hash_slots.is_empty() {
            self.hash_contains(r)
        } else {
            self.items.contains(&r)
        }
    }
}

impl TrackedSet<SubRange> {
    /// Insert a buffer sub-range into an exact span set, skipping the linear coalescing
    /// scan when no entry with `s.r` can exist yet (`(bloom & bit) == 0`).
    #[inline(always)]
    pub(super) fn insert_span(&mut self, s: SubRange) {
        if !self.exact || s.lo >= s.hi {
            return;
        }
        let bit = res_bloom_bit(s.r);
        if (self.bloom & bit) == 0 {
            self.bloom |= bit;
            self.items.push(s);
        } else {
            push_subrange(&mut self.items, s);
        }
    }

    /// Fast O(1) bloom-filter check for whether `r` may appear in an exact span set.
    #[inline(always)]
    pub(super) fn maybe_contains_res(&self, r: usize) -> bool {
        !self.items.is_empty() && (self.bloom & res_bloom_bit(r)) != 0
    }
}

/// Per-consumer-substage (`0 = Dispatch`, `1 = Blit`, `2 = AccelerationStructure`)
/// producer touch sets in the open compute encoder (`AW2_IB_SUBSTAGE_NARROW=1`).
#[derive(Clone, Debug)]
pub(super) struct IbSubState {
    pub(super) stages: MTLStages,
    pub(super) disp_uav: TrackedSet<usize>,
    pub(super) disp_read: TrackedSet<usize>,
    pub(super) disp_uav_cls: [TrackedSet<usize>; 2],
    pub(super) disp_read_cls: [TrackedSet<usize>; 2],
    pub(super) disp_uav_spans: TrackedSet<SubRange>,
    pub(super) disp_read_spans: TrackedSet<SubRange>,
    pub(super) unbounded_read_classes: u8,
    pub(super) disp_uav_classes: u8,
    pub(super) disp_read_classes: u8,
    pub(super) disp_uav_srv_classes: u8,
    pub(super) disp_uav_hk: u32,
    pub(super) disp_read_hk: u32,
    pub(super) disp_ro_hk: u32,
    pub(super) disp_uav_srv_hk: u32,
    pub(super) blit_touch: TrackedSet<usize>,
    pub(super) as_touch: TrackedSet<usize>,
    pub(super) cs_cleared: Vec<usize>,
}

impl Default for IbSubState {
    fn default() -> Self {
        Self {
            stages: MTLStages::empty(),
            disp_uav: TrackedSet::new_exact(),
            disp_read: TrackedSet::new_exact(),
            disp_uav_cls: [TrackedSet::new_exact(), TrackedSet::new_exact()],
            disp_read_cls: [TrackedSet::new_exact(), TrackedSet::new_exact()],
            disp_uav_spans: TrackedSet::new_exact(),
            disp_read_spans: TrackedSet::new_exact(),
            unbounded_read_classes: 0,
            disp_uav_classes: 0,
            disp_read_classes: 0,
            disp_uav_srv_classes: 0,
            disp_uav_hk: 0,
            disp_read_hk: 0,
            disp_ro_hk: 0,
            disp_uav_srv_hk: 0,
            blit_touch: TrackedSet::new_exact(),
            as_touch: TrackedSet::new_exact(),
            cs_cleared: Vec::new(),
        }
    }
}

impl IbSubState {
    pub(super) fn reset(&mut self) {
        self.stages = MTLStages::empty();
        self.disp_uav.clear_exact();
        self.disp_read.clear_exact();
        self.disp_uav_cls[0].clear_exact();
        self.disp_uav_cls[1].clear_exact();
        self.disp_read_cls[0].clear_exact();
        self.disp_read_cls[1].clear_exact();
        self.disp_uav_spans.clear_exact();
        self.disp_read_spans.clear_exact();
        self.unbounded_read_classes = 0;
        self.disp_uav_classes = 0;
        self.disp_read_classes = 0;
        self.disp_uav_srv_classes = 0;
        self.disp_uav_hk = 0;
        self.disp_read_hk = 0;
        self.disp_ro_hk = 0;
        self.disp_uav_srv_hk = 0;
        self.blit_touch.clear_exact();
        self.as_touch.clear_exact();
        self.cs_cleared.clear();
    }

    pub(super) fn clear_after(&mut self, need_after: MTLStages) {
        self.stages -= need_after;
        if need_after.contains(MTLStages::Dispatch) {
            self.disp_uav.clear_exact();
            self.disp_read.clear_exact();
            self.disp_uav_cls[0].clear_exact();
            self.disp_uav_cls[1].clear_exact();
            self.disp_read_cls[0].clear_exact();
            self.disp_read_cls[1].clear_exact();
            self.disp_uav_spans.clear_exact();
            self.disp_read_spans.clear_exact();
            self.unbounded_read_classes = 0;
            self.disp_uav_classes = 0;
            self.disp_read_classes = 0;
            self.disp_uav_srv_classes = 0;
            self.disp_uav_hk = 0;
            self.disp_read_hk = 0;
            self.disp_ro_hk = 0;
            self.disp_uav_srv_hk = 0;
            self.cs_cleared.clear();
        }
        if need_after.contains(MTLStages::Blit) {
            self.blit_touch.clear_exact();
        }
        if need_after.contains(MTLStages::AccelerationStructure) {
            self.as_touch.clear_exact();
        }
    }
}

pub(super) const CS_SUB_BITS: [(usize, MTLStages); 3] = [
    (0, MTLStages::Dispatch),
    (1, MTLStages::Blit),
    (2, MTLStages::AccelerationStructure),
];

#[inline]
pub(super) fn cs_sub_idx(op_stage: MTLStages) -> Option<usize> {
    if op_stage == MTLStages::Dispatch {
        Some(0)
    } else if op_stage == MTLStages::Blit {
        Some(1)
    } else if op_stage == MTLStages::AccelerationStructure {
        Some(2)
    } else {
        None
    }
}

/// Why the next encoder needs a full (all → all) barrier.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FullWhy {
    ListStart,
    App,
    ClearUav,
    Internal,
}

/// Per-item deferred obligation from a kept write transition or `Barrier::Uav` inside an open
/// draw pass (`AW2_RP_KEEP_WRITE_EXACT=1`).
#[derive(Clone, Copy)]
pub(super) struct KeptWriteItem {
    pub(super) r: usize,
    pub(super) s0: u32,
    pub(super) eff_s0: u32,
    pub(super) eff_s1: u32,
    pub(super) is_uav_barrier: bool,
    pub(super) split: SplitPend,
}

/// Per-resource soft pre-raster obligation (`AW2_CS_TO_PS_OVERLAP=1`).
#[derive(Clone, Copy, Debug)]
pub(super) struct SoftPreResObl {
    pub(super) r: usize,
    pub(super) after: MTLStages,
    pub(super) before: MTLStages,
    pub(super) req: [u32; 7],
}

/// Bloom-filtered vector of [`SoftPreResObl`]s so `push_soft_obl_into` skips O(N)
/// deduplication scans on distinct resources while preserving exact `Vec` iteration/retain semantics.
#[derive(Default, Clone, Debug)]
pub(super) struct SoftOblVec {
    pub(super) bloom: u64,
    pub(super) items: Vec<SoftPreResObl>,
}

impl SoftOblVec {
    #[inline]
    pub(super) fn new() -> Self {
        Self { bloom: 0, items: Vec::new() }
    }

    #[inline]
    pub(super) fn clear(&mut self) {
        self.bloom = 0;
        self.items.clear();
    }

    #[inline]
    pub(super) fn push(&mut self, item: SoftPreResObl) {
        self.bloom |= res_bloom_bit(item.r);
        self.items.push(item);
    }

    #[inline]
    pub(super) fn retain_mut<F>(&mut self, f: F)
    where
        F: FnMut(&mut SoftPreResObl) -> bool,
    {
        self.items.retain_mut(f);
        if self.items.is_empty() {
            self.bloom = 0;
        }
    }
}

impl std::ops::Deref for SoftOblVec {
    type Target = [SoftPreResObl];

    #[inline]
    fn deref(&self) -> &[SoftPreResObl] {
        &self.items
    }
}

impl std::ops::DerefMut for SoftOblVec {
    #[inline]
    fn deref_mut(&mut self) -> &mut [SoftPreResObl] {
        &mut self.items
    }
}

impl IntoIterator for SoftOblVec {
    type Item = SoftPreResObl;
    type IntoIter = std::vec::IntoIter<SoftPreResObl>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl<'a> IntoIterator for &'a SoftOblVec {
    type Item = &'a SoftPreResObl;
    type IntoIter = std::slice::Iter<'a, SoftPreResObl>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl<'a> IntoIterator for &'a mut SoftOblVec {
    type Item = &'a mut SoftPreResObl;
    type IntoIter = std::slice::IterMut<'a, SoftPreResObl>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.items.iter_mut()
    }
}

/// Per-resource soft graphics (`Fragment | PRE_RASTER`) -> `Dispatch` obligation.
#[derive(Clone, Copy, Debug)]
pub(super) struct CsSoftDispObl {
    pub(super) r: usize,
    pub(super) after: MTLStages,
    pub(super) req: [u32; 7],
}

/// Input-assembler / output-merger / rasterizer state consumed by draws.
#[derive(Clone)]
pub struct GfxState {
    pub pso: Option<Arc<GraphicsPipeline>>,
    /// Mesh-shader pipeline (exclusive with `pso`).
    pub mesh: Option<Arc<crate::mesh::MeshPipeline>>,
    pub rtvs: Vec<TargetView>,
    pub dsv: Option<TargetView>,
    pub open_rtvs: Vec<TargetView>,
    pub open_dsv: Option<TargetView>,
    pub(super) open_native_depth: NativeDepth,
    pub had_target_rebind: bool,
    pub viewports: Vec<MTLViewport>,
    pub scissors: Vec<Rect>,
    /// Per IA slot: (GPU address, size, stride).
    pub vbs: [(u64, u32, u32); MAX_VERTEX_SLOTS as usize],
    /// (GPU address, size, DXGI format).
    pub ib: Option<(u64, u32, u32)>,
    pub topology: u32,
    pub blend_factor: [f32; 4],
    pub stencil_ref: u32,
    pub stencil_back_ref: u32,
    pub depth_bounds: (f32, f32),
    /// Programmable MSAA sample positions (`SetSamplePositions`) applied to the
    /// `MTL4RenderPassDescriptor` when non-empty and matching the active render
    /// pass sample count.
    pub sample_positions: Vec<MTLSamplePosition>,
    /// The open render encoder was opened by a draw for the current targets.
    pub(super) draw_pass: bool,
    /// Fast-path flag: `self.enc` is an open `draw_pass` whose `open_rtvs`/`open_dsv`
    /// already match the bound `rtvs`/`dsv`/PSO `rtv_formats` with no new pending clears
    /// or discards, allowing `draw_encoder_for_pipeline` to return in O(1).
    pub(super) targets_clean: bool,
    /// A draw in the open draw pass may have written through UAVs.
    pub(super) pass_uav: bool,
    /// A kept `Barrier::Uav` or `Transition(_, _, UAV)` occurred in the open draw pass;
    /// any subsequent UAV-accessing draw must split the pass first.
    pub(super) pass_uav_hazard: bool,
    /// Dynamic state dirty bitmask (`GFX_DIRTY_*`) that must be re-applied to the render encoder.
    pub(super) dirty: u8,
    /// Render target size of the draw pass.
    pub(super) pass_size: (usize, usize),
}

impl Default for GfxState {
    fn default() -> Self {
        GfxState {
            pso: None,
            mesh: None,
            rtvs: Vec::new(),
            dsv: None,
            open_rtvs: Vec::new(),
            open_dsv: None,
            open_native_depth: NativeDepth::Other,
            had_target_rebind: false,
            viewports: Vec::new(),
            scissors: Vec::new(),
            vbs: [(0, 0, 0); MAX_VERTEX_SLOTS as usize],
            ib: None,
            topology: 0,
            blend_factor: [1.0; 4],
            stencil_ref: 0,
            stencil_back_ref: 0,
            depth_bounds: (0.0, 1.0),
            sample_positions: Vec::new(),
            draw_pass: false,
            targets_clean: false,
            pass_uav: false,
            pass_uav_hazard: false,
            dirty: GFX_DIRTY_ALL,
            pass_size: (0, 0),
        }
    }
}

// ---------------------------------------------------------------------------
// Extracted CommandList Sub-Structs
// ---------------------------------------------------------------------------

/// Cross-encoder / list-level barrier tracking, stage generations, soft pre-raster
/// deferrals, compute mid-queue sync, and reusable barrier scratch vectors.
pub(super) struct BarrierState {
    pub(super) needs_barrier: bool,
    pub(super) full_why: FullWhy,
    pub(super) pend_after: MTLStages,
    pub(super) pend_before: MTLStages,
    pub(super) pend_before_soft: [MTLStages; 2],
    pub(super) split_pend: SplitPend,
    pub(super) soft_pend_items: [SoftOblVec; 2],
    pub(super) soft_pend_poisoned: [bool; 2],
    pub(super) cs_soft_disp_items: Vec<CsSoftDispObl>,
    pub(super) cs_soft_disp_hard_after: MTLStages,
    pub(super) cs_soft_disp_hard_req: [u32; 7],
    pub(super) cs_soft_disp_poisoned: bool,
    pub(super) enc_cs_soft_disp: Vec<CsSoftDispObl>,
    pub(super) cs_soft_disp_scratch: Vec<CsSoftDispObl>,
    pub(super) cs_disp_passthrough: Vec<(usize, MTLStages, [u32; 7])>,
    pub(super) vtx_defer: [Option<(MTLStages, MTLStages)>; 2],
    pub(super) vtx_defer_req: [[u32; 7]; 2],
    pub(super) vtx_defer_items: [SoftOblVec; 2],
    pub(super) vtx_defer_poisoned: [bool; 2],
    pub(super) vtx_carry: [Option<(MTLStages, MTLStages)>; 2],
    pub(super) vtx_carry_req: [[u32; 7]; 2],
    pub(super) vtx_carry_items: [SoftOblVec; 2],
    pub(super) vtx_carry_poisoned: [bool; 2],
    pub(super) enc_sync_after: MTLStages,
    pub(super) enc_sync_before: MTLStages,
    pub(super) pass_targets: Vec<usize>,
    pub(super) written: Vec<usize>,
    pub(super) list_sync_compute: MTLStages,
    pub(super) list_sync_vtx: MTLStages,
    pub(super) list_sync_frag: MTLStages,
    pub(super) has_gpu_work: bool,
    pub(super) opening_compute_stage: MTLStages,
    pub(super) opening_blit_nonfrag_safe: bool,
    pub(super) opening_blit_explicit_after: Option<MTLStages>,
    pub(super) list_blit_unwaited_stages: MTLStages,
    pub(super) list_start_blit_explicit: Vec<(usize, MTLStages)>,
    pub(super) list_start_blit_tainted: Vec<usize>,
    pub(super) transitions: super::transitions::TransitionHistory,
    pub(super) trail_narrow_items: Vec<(usize, MTLStages, MTLStages, [u32; 7])>,
    pub(super) opening_pre_raster_stages: MTLStages,
    pub(super) enc_pre_unwaited_stages: MTLStages,
    pub(super) enc_pre_unwaited_after: MTLStages,
    pub(super) enc_pre_unwaited_req: [u32; 7],
    pub(super) vis_buf_written: Vec<(usize, u32)>,
    pub(super) vis_buf_blit_read: Vec<usize>,
    pub(super) vis_buf_cs_read: Vec<usize>,
    pub(super) ts_buf_blit_read: bool,
    pub(super) enc_wrote_readback: bool,
    pub(super) ts_buf_resolved: bool,
    pub(super) ts_blit_list_synced: bool,
    pub(super) ts_cb_written: bool,
    pub(super) ts_resolve_ranges: Vec<(u64, u64)>,
    pub(super) ts_resolved_slots: Vec<(usize, usize, usize)>,
    pub(super) split_barriers: Vec<(usize, u32, u32, u32, [u32; 7])>,
    pub(super) opening_render_split_ok: bool,
    pub(super) opening_clear_frag_cap: Option<(MTLStages, [u32; 7])>,
    pub(super) clear_rp_unwaited_blit: Vec<usize>,
    pub(super) blit_dst_unwaited_cross: Vec<usize>,
    pub(super) enc_blit_only_sync: bool,
    pub(super) list_cs_unwaited_frag: bool,
    pub(super) list_unwaited_cs: bool,
    pub(super) list_unwaited_gfx: bool,
    pub(super) list_unwaited_vtx_frag: bool,
    pub(super) vtx_defer_list_frag: bool,
    pub(super) vtx_carry_list_frag: bool,
    pub(super) arm_post_draw0_list_frag: [bool; 2],
    pub(super) blit_safe_resources: Vec<usize>,
    pub(super) blit_safe_bloom: u64,
    pub(super) blit_frag_tainted: Vec<usize>,
    pub(super) blit_frag_tainted_bloom: u64,
    pub(super) uav_gfx_dirty: bool,
    pub(super) stage_sync: [StageSync; 7],
    pub(super) enc_cur_sync: [StageSync; 7],
    pub(super) enc_completed_sync: [StageSync; 7],
    pub(super) stage_gen: [u32; 7],
    pub(super) enc_ran_stages: MTLStages,
    pub(super) enc_had_uav_gfx: bool,
    pub(super) cs_disp_gen: u32,
    pub(super) cs_as_gen: u32,
    pub(super) gfx_uav_gen: u32,
    pub(super) gfx_uav_stage_gen: [u32; 4],
    pub(super) gfx_uav_used_stage_gen: [u32; 4],
    pub(super) in_list_gfx_non_clear: bool,
    pub(super) in_list_rt_res_ids: Vec<usize>,
    pub(super) clear_rp_res_ids: Vec<usize>,
    pub(super) clear_tex_cs: Vec<usize>,
    pub(super) clear_tex_gfx_before: MTLStages,
    pub(super) clear_tex_gfx_soft: [MTLStages; 2],
    pub(super) clear_tex_gfx_soft_res: Vec<usize>,
    pub(super) clear_tex_gfx_soft_poisoned: bool,
    pub(super) cs_uav_after: MTLStages,
    pub(super) cs_uav_before: MTLStages,
    pub(super) cs_uav_soft: [MTLStages; 2],
    pub(super) cs_uav_soft_items: [Vec<usize>; 2],
    pub(super) cs_uav_soft_poisoned: [bool; 2],
    pub(super) frag_rt_pend: Vec<(usize, MTLStages, [u32; 7], bool)>,
    pub(super) frag_non_rt_after: MTLStages,
    pub(super) frag_non_rt_req: [u32; 7],
    pub(super) frag_rt_poisoned: bool,
    pub(super) uav_passthrough: Vec<(usize, MTLStages)>,
    pub(super) cs_mid_res_pend: Vec<CsMidResObl>,
    pub(super) cs_mid_v3_items: Vec<CsMidResObl>,
    pub(super) cs_mid_v3_poisoned: [bool; 3],
    pub(super) pend_cs_items: Vec<CsMidResObl>,
    pub(super) pend_cs_poisoned: [bool; 3],
    pub(super) cs_end_full_after: MTLStages,
    pub(super) cs_end_after: [MTLStages; 3],
    pub(super) cs_end_res: Vec<(usize, MTLStages, MTLStages, MTLStages)>,
    pub(super) bar_scratch_res: Vec<usize>,
    pub(super) bar_scratch_rt_frag: Vec<(usize, MTLStages, bool)>,
    pub(super) bar_scratch_soft: [Vec<(usize, MTLStages, MTLStages)>; 2],
    pub(super) bar_scratch_read_soft: [Vec<(usize, MTLStages, MTLStages)>; 2],
    pub(super) bar_scratch_cs_mid: Vec<(usize, MTLStages, MTLStages, MTLStages)>,
    pub(super) bar_scratch_read_cs_mid: Vec<(usize, MTLStages, MTLStages, MTLStages)>,
    pub(super) bar_scratch_active: Vec<Barrier>,
    pub(super) bar_scratch_pt: Vec<(usize, MTLStages)>,
    pub(super) bar_scratch_n_soft: [Vec<(usize, MTLStages, MTLStages)>; 2],
    pub(super) bar_scratch_n_cs_mid: Vec<(usize, MTLStages, MTLStages, MTLStages)>,
    pub(super) bar_scratch_exact_pt: Vec<(usize, MTLStages)>,
    pub(super) bar_scratch_rp_pt: Vec<(usize, MTLStages)>,
    pub(super) bar_scratch_ib_adds: Vec<(MTLStages, MTLStages, OblKind, Option<SmallSpans>)>,
    pub(super) bar_scratch_ib_uav_adds:
        Vec<(usize, MTLStages, MTLStages, OblKind, Option<SmallSpans>)>,
    pub(super) bar_scratch_split_begin_res: Vec<usize>,
    pub(super) bar_scratch_split_begin_keys: Vec<(usize, u32, u32, u32)>,
    pub(super) bar_scratch_narrow_trail: Vec<(usize, MTLStages, MTLStages)>,
}

impl BarrierState {
    pub(super) fn new() -> Self {
        Self {
            needs_barrier: true,
            full_why: FullWhy::ListStart,
            pend_after: MTLStages::empty(),
            pend_before: MTLStages::empty(),
            pend_before_soft: [MTLStages::empty(); 2],
            split_pend: SplitPend::default(),
            soft_pend_items: [SoftOblVec::new(), SoftOblVec::new()],
            soft_pend_poisoned: [false; 2],
            cs_soft_disp_items: Vec::new(),
            cs_soft_disp_hard_after: MTLStages::empty(),
            cs_soft_disp_hard_req: [0; 7],
            cs_soft_disp_poisoned: false,
            enc_cs_soft_disp: Vec::new(),
            cs_soft_disp_scratch: Vec::new(),
            cs_disp_passthrough: Vec::new(),
            vtx_defer: NO_VTX,
            vtx_defer_req: [[0; 7]; 2],
            vtx_defer_items: [SoftOblVec::new(), SoftOblVec::new()],
            vtx_defer_poisoned: [false; 2],
            vtx_carry: NO_VTX,
            vtx_carry_req: [[0; 7]; 2],
            vtx_carry_items: [SoftOblVec::new(), SoftOblVec::new()],
            vtx_carry_poisoned: [false; 2],
            enc_sync_after: MTLStages::empty(),
            enc_sync_before: MTLStages::empty(),
            pass_targets: Vec::new(),
            written: Vec::new(),
            list_sync_compute: MTLStages::empty(),
            list_sync_vtx: MTLStages::empty(),
            list_sync_frag: MTLStages::empty(),
            has_gpu_work: false,
            opening_compute_stage: COMPUTE_STAGES,
            opening_blit_nonfrag_safe: false,
            opening_blit_explicit_after: None,
            list_blit_unwaited_stages: MTLStages::empty(),
            list_start_blit_explicit: Vec::new(),
            list_start_blit_tainted: Vec::new(),
            transitions: Default::default(),
            trail_narrow_items: Vec::new(),
            opening_pre_raster_stages: PRE_RASTER,
            enc_pre_unwaited_stages: MTLStages::empty(),
            enc_pre_unwaited_after: MTLStages::empty(),
            enc_pre_unwaited_req: [0; 7],
            vis_buf_written: Vec::new(),
            vis_buf_blit_read: Vec::new(),
            vis_buf_cs_read: Vec::new(),
            ts_buf_blit_read: false,
            enc_wrote_readback: false,
            ts_buf_resolved: false,
            ts_blit_list_synced: false,
            ts_cb_written: false,
            ts_resolve_ranges: Vec::new(),
            ts_resolved_slots: Vec::new(),
            split_barriers: Vec::new(),
            opening_render_split_ok: false,
            opening_clear_frag_cap: None,
            clear_rp_unwaited_blit: Vec::new(),
            blit_dst_unwaited_cross: Vec::new(),
            enc_blit_only_sync: false,
            list_cs_unwaited_frag: false,
            list_unwaited_cs: false,
            list_unwaited_gfx: false,
            list_unwaited_vtx_frag: false,
            vtx_defer_list_frag: false,
            vtx_carry_list_frag: false,
            arm_post_draw0_list_frag: [false; 2],
            blit_safe_resources: Vec::new(),
            blit_safe_bloom: 0,
            blit_frag_tainted: Vec::new(),
            blit_frag_tainted_bloom: 0,
            uav_gfx_dirty: false,
            stage_sync: [StageSync::default(); 7],
            enc_cur_sync: [StageSync::default(); 7],
            enc_completed_sync: [StageSync::default(); 7],
            stage_gen: [0; 7],
            enc_ran_stages: MTLStages::empty(),
            enc_had_uav_gfx: false,
            cs_disp_gen: 0,
            cs_as_gen: 0,
            gfx_uav_gen: 0,
            gfx_uav_stage_gen: [0; 4],
            gfx_uav_used_stage_gen: [0; 4],
            in_list_gfx_non_clear: false,
            in_list_rt_res_ids: Vec::new(),
            clear_rp_res_ids: Vec::new(),
            clear_tex_cs: Vec::new(),
            clear_tex_gfx_before: MTLStages::empty(),
            clear_tex_gfx_soft: [MTLStages::empty(); 2],
            clear_tex_gfx_soft_res: Vec::new(),
            clear_tex_gfx_soft_poisoned: false,
            cs_uav_after: MTLStages::empty(),
            cs_uav_before: MTLStages::empty(),
            cs_uav_soft: [MTLStages::empty(); 2],
            cs_uav_soft_items: [Vec::new(), Vec::new()],
            cs_uav_soft_poisoned: [false; 2],
            frag_rt_pend: Vec::new(),
            frag_non_rt_after: MTLStages::empty(),
            frag_non_rt_req: [0; 7],
            frag_rt_poisoned: false,
            uav_passthrough: Vec::new(),
            cs_mid_res_pend: Vec::new(),
            cs_mid_v3_items: Vec::new(),
            cs_mid_v3_poisoned: [false; 3],
            pend_cs_items: Vec::new(),
            pend_cs_poisoned: [false; 3],
            cs_end_full_after: MTLStages::empty(),
            cs_end_after: [MTLStages::empty(); 3],
            cs_end_res: Vec::new(),
            bar_scratch_res: Vec::new(),
            bar_scratch_rt_frag: Vec::new(),
            bar_scratch_soft: [Vec::new(), Vec::new()],
            bar_scratch_read_soft: [Vec::new(), Vec::new()],
            bar_scratch_cs_mid: Vec::new(),
            bar_scratch_read_cs_mid: Vec::new(),
            bar_scratch_active: Vec::new(),
            bar_scratch_pt: Vec::new(),
            bar_scratch_n_soft: [Vec::new(), Vec::new()],
            bar_scratch_n_cs_mid: Vec::new(),
            bar_scratch_exact_pt: Vec::new(),
            bar_scratch_rp_pt: Vec::new(),
            bar_scratch_ib_adds: Vec::new(),
            bar_scratch_ib_uav_adds: Vec::new(),
            bar_scratch_split_begin_res: Vec::new(),
            bar_scratch_split_begin_keys: Vec::new(),
            bar_scratch_narrow_trail: Vec::new(),
        }
    }

    pub(super) fn reset_for_begin(&mut self, list_barrier_tight: bool) {
        self.has_gpu_work = false;
        self.opening_compute_stage = COMPUTE_STAGES;
        self.opening_blit_nonfrag_safe = false;
        self.opening_blit_explicit_after = None;
        self.list_blit_unwaited_stages = MTLStages::empty();
        self.list_start_blit_explicit.clear();
        self.list_start_blit_tainted.clear();
        self.transitions.clear();
        self.trail_narrow_items.clear();
        self.opening_pre_raster_stages = PRE_RASTER;
        self.enc_pre_unwaited_stages = MTLStages::empty();
        self.enc_pre_unwaited_after = MTLStages::empty();
        self.enc_pre_unwaited_req = [0; 7];
        self.vis_buf_written.clear();
        self.vis_buf_blit_read.clear();
        self.vis_buf_cs_read.clear();
        self.ts_buf_blit_read = false;
        self.enc_wrote_readback = false;
        self.ts_buf_resolved = false;
        self.ts_blit_list_synced = false;
        self.ts_cb_written = false;
        self.ts_resolve_ranges.clear();
        self.ts_resolved_slots.clear();
        self.split_barriers.clear();
        self.opening_render_split_ok = false;
        self.enc_blit_only_sync = false;
        self.list_cs_unwaited_frag = false;
        self.list_unwaited_cs = false;
        self.list_unwaited_gfx = false;
        self.list_unwaited_vtx_frag = false;
        self.vtx_defer_list_frag = false;
        self.vtx_carry_list_frag = false;
        self.arm_post_draw0_list_frag = [false; 2];
        self.blit_safe_resources.clear();
        self.blit_safe_bloom = 0;
        self.blit_frag_tainted.clear();
        self.blit_frag_tainted_bloom = 0;
        self.uav_gfx_dirty = false;
        self.stage_sync = [StageSync::default(); 7];
        self.stage_gen = [0; 7];
        self.enc_cur_sync = [StageSync::default(); 7];
        self.enc_completed_sync = [StageSync::default(); 7];
        self.enc_ran_stages = MTLStages::empty();
        self.enc_had_uav_gfx = false;
        self.cs_disp_gen = 0;
        self.cs_as_gen = 0;
        self.gfx_uav_gen = 0;
        self.gfx_uav_stage_gen = [0; 4];
        self.gfx_uav_used_stage_gen = [0; 4];
        self.in_list_gfx_non_clear = false;
        self.in_list_rt_res_ids.clear();
        self.clear_rp_res_ids.clear();
        self.clear_tex_cs.clear();
        self.clear_tex_gfx_before = MTLStages::empty();
        self.clear_tex_gfx_soft = [MTLStages::empty(); 2];
        self.clear_tex_gfx_soft_res.clear();
        self.clear_tex_gfx_soft_poisoned = false;
        self.cs_uav_after = MTLStages::empty();
        self.cs_uav_before = MTLStages::empty();
        self.cs_uav_soft = [MTLStages::empty(); 2];
        self.cs_uav_soft_items[0].clear();
        self.cs_uav_soft_items[1].clear();
        self.cs_uav_soft_poisoned = [false; 2];
        self.cs_end_full_after = MTLStages::empty();
        self.cs_end_after = [MTLStages::empty(); 3];
        self.cs_end_res.clear();
        self.uav_passthrough.clear();
        self.cs_disp_passthrough.clear();
        self.enc_cs_soft_disp.clear();
        self.cs_soft_disp_items.clear();
        self.cs_soft_disp_hard_after = MTLStages::empty();
        self.cs_soft_disp_hard_req = [0; 7];
        self.cs_soft_disp_poisoned = false;
        self.needs_barrier = false;
        if list_barrier_tight {
            self.list_sync_compute = COMPUTE_STAGES | PRE_RASTER;
            self.list_sync_vtx = COMPUTE_STAGES | PRE_RASTER;
            self.list_sync_frag = MTLStages::All;
        } else {
            self.full_why = FullWhy::ListStart;
            self.needs_barrier = true;
            self.list_sync_compute = MTLStages::empty();
            self.list_sync_vtx = MTLStages::empty();
            self.list_sync_frag = MTLStages::empty();
        }
        self.pend_after = MTLStages::empty();
        self.pend_before = MTLStages::empty();
        self.pend_before_soft = [MTLStages::empty(); 2];
        self.split_pend = SplitPend::default();
        self.soft_pend_items[0].clear();
        self.soft_pend_items[1].clear();
        self.soft_pend_poisoned = [false; 2];
        self.cs_mid_res_pend.clear();
        self.cs_mid_v3_items.clear();
        self.cs_mid_v3_poisoned = [false; 3];
        self.pend_cs_items.clear();
        self.pend_cs_poisoned = [false; 3];
        self.frag_rt_pend.clear();
        self.frag_non_rt_after = MTLStages::empty();
        self.frag_non_rt_req = [0; 7];
        self.frag_rt_poisoned = false;
        self.vtx_defer = NO_VTX;
        self.vtx_defer_req = [[0; 7]; 2];
        self.vtx_carry = NO_VTX;
        self.vtx_carry_req = [[0; 7]; 2];
        self.vtx_defer_items[0].clear();
        self.vtx_defer_items[1].clear();
        self.vtx_defer_poisoned = [false; 2];
        self.vtx_carry_items[0].clear();
        self.vtx_carry_items[1].clear();
        self.vtx_carry_poisoned = [false; 2];
        self.opening_clear_frag_cap = None;
        self.clear_rp_unwaited_blit.clear();
        self.blit_dst_unwaited_cross.clear();
        self.enc_sync_after = MTLStages::empty();
        self.enc_sync_before = MTLStages::empty();
        self.pass_targets.clear();
        self.written.clear();
    }

    #[inline(always)]
    pub(super) fn is_blit_tainted(&self, r: usize) -> bool {
        (self.blit_frag_tainted_bloom & res_bloom_bit(r)) != 0
            && self.blit_frag_tainted.contains(&r)
    }

    #[inline(always)]
    pub(super) fn mark_blit_tainted(&mut self, r: usize) {
        let bit = res_bloom_bit(r);
        if (self.blit_frag_tainted_bloom & bit) == 0 {
            self.blit_frag_tainted_bloom |= bit;
            self.blit_frag_tainted.push(r);
        } else if !self.blit_frag_tainted.contains(&r) {
            self.blit_frag_tainted.push(r);
        }
    }

    #[inline(always)]
    pub(super) fn is_blit_safe(&self, r: usize) -> bool {
        (self.blit_safe_bloom & res_bloom_bit(r)) != 0 && self.blit_safe_resources.contains(&r)
    }

    #[inline(always)]
    pub(super) fn mark_blit_safe(&mut self, r: usize) {
        let bit = res_bloom_bit(r);
        if (self.blit_safe_bloom & bit) == 0 {
            self.blit_safe_bloom |= bit;
            self.blit_safe_resources.push(r);
        } else if !self.blit_safe_resources.contains(&r) {
            self.blit_safe_resources.push(r);
        }
    }

    #[inline(always)]
    pub(super) fn remove_blit_safe(&mut self, r: usize) {
        if (self.blit_safe_bloom & res_bloom_bit(r)) != 0 {
            self.blit_safe_resources.retain(|&x| x != r);
            if self.blit_safe_resources.is_empty() {
                self.blit_safe_bloom = 0;
            }
        }
    }
}

/// Intra-compute-encoder touch tracking, obligations, substage buckets, and
/// reusable dispatch scratch vectors.
pub(super) struct IntraComputeState {
    pub(super) ib_touch: TrackedSet<usize>,
    pub(super) ib_obl: Vec<usize>,
    pub(super) ib_obl_all: bool,
    pub(super) ib_cs_clear: bool,
    pub(super) ib_stages: MTLStages,
    pub(super) ib_disp_uav: TrackedSet<usize>,
    pub(super) ib_disp_read: TrackedSet<usize>,
    pub(super) ib_disp_uav_cls: [TrackedSet<usize>; 2],
    pub(super) ib_disp_read_cls: [TrackedSet<usize>; 2],
    pub(super) ib_disp_uav_spans: TrackedSet<SubRange>,
    pub(super) ib_disp_read_spans: TrackedSet<SubRange>,
    pub(super) ib_unbounded_read_classes: u8,
    pub(super) ib_disp_uav_classes: u8,
    pub(super) ib_disp_read_classes: u8,
    pub(super) ib_disp_uav_srv_classes: u8,
    pub(super) ib_disp_uav_hk: u32,
    pub(super) ib_disp_read_hk: u32,
    pub(super) ib_disp_ro_hk: u32,
    pub(super) ib_disp_uav_srv_hk: u32,
    pub(super) ib_blit_touch: TrackedSet<usize>,
    pub(super) ib_blit_dst: Vec<usize>,
    pub(super) ib_as_touch: TrackedSet<usize>,
    pub(super) ib_cs_cleared: Vec<usize>,
    pub(super) ib_sub: [IbSubState; 3],
    pub(super) ib_obl_tight: Vec<IbObl>,
    pub(super) ib_scratch_uav: Vec<usize>,
    pub(super) ib_scratch_read: Vec<usize>,
    pub(super) ib_scratch_op: Vec<usize>,
    pub(super) ib_scratch_uav_spans: Vec<SubRange>,
    pub(super) ib_scratch_read_spans: Vec<SubRange>,
}

impl IntraComputeState {
    pub(super) fn new() -> Self {
        Self {
            ib_touch: TrackedSet::new_exact(),
            ib_obl: Vec::new(),
            ib_obl_all: false,
            ib_cs_clear: false,
            ib_stages: MTLStages::empty(),
            ib_disp_uav: TrackedSet::new_exact(),
            ib_disp_read: TrackedSet::new_exact(),
            ib_disp_uav_cls: [TrackedSet::new_exact(), TrackedSet::new_exact()],
            ib_disp_read_cls: [TrackedSet::new_exact(), TrackedSet::new_exact()],
            ib_disp_uav_spans: TrackedSet::new_exact(),
            ib_disp_read_spans: TrackedSet::new_exact(),
            ib_unbounded_read_classes: 0,
            ib_disp_uav_classes: 0,
            ib_disp_read_classes: 0,
            ib_disp_uav_srv_classes: 0,
            ib_disp_uav_hk: 0,
            ib_disp_read_hk: 0,
            ib_disp_ro_hk: 0,
            ib_disp_uav_srv_hk: 0,
            ib_blit_touch: TrackedSet::new_exact(),
            ib_blit_dst: Vec::new(),
            ib_as_touch: TrackedSet::new_exact(),
            ib_cs_cleared: Vec::new(),
            ib_sub: std::array::from_fn(|_| IbSubState::default()),
            ib_obl_tight: Vec::new(),
            ib_scratch_uav: Vec::new(),
            ib_scratch_read: Vec::new(),
            ib_scratch_op: Vec::new(),
            ib_scratch_uav_spans: Vec::new(),
            ib_scratch_read_spans: Vec::new(),
        }
    }
}

/// Open render-pass kept-write tracking, per-stage exact bindings, UAV hazard sets,
/// render-encoder state cache, and `RuntimeDrawParams` upload dedup cache.
pub(super) struct RenderPassSyncState {
    /// Fixed attachments of the last eligible direct draw in the native plan.
    /// Any intervening barrier invalidates the range, even if the pass stays open.
    pub(super) native_attachments: std::ops::Range<usize>,
    /// Once draws share a wait, publish all their reads on encoder close.
    pub(super) native_shared: bool,
    pub(super) rp_write_after: MTLStages,
    pub(super) rp_write_before: MTLStages,
    pub(super) rp_write_soft: [MTLStages; 2],
    pub(super) rp_write_split: SplitPend,
    pub(super) rp_kept_writes: Vec<KeptWriteItem>,
    pub(super) rp_kept_later_draw: bool,
    pub(super) enc_sync_targets: Vec<usize>,
    pub(super) enc_pre_raster_reads: u8,
    pub(super) enc_pre_raster_srv_uav_reads: u8,
    pub(super) enc_pre_raster_unbounded_classes: u8,
    pub(super) enc_pre_raster_exact_res: Vec<usize>,
    pub(super) enc_pre_bloom: u64,
    pub(super) enc_pre_raster_hk: u32,
    pub(super) enc_pre_raster_unb_hk: u32,
    pub(super) enc_ps_reads: u8,
    pub(super) enc_ps_srv_uav_reads: u8,
    pub(super) enc_ps_unbounded_classes: u8,
    pub(super) enc_ps_exact_res: Vec<usize>,
    pub(super) enc_ps_bloom: u64,
    pub(super) enc_committed_vs_gen: u64,
    pub(super) enc_committed_ia_gen: u64,
    pub(super) enc_committed_ps_gen: u64,
    pub(super) enc_committed_vs_uav_gen: u64,
    pub(super) enc_committed_ps_uav_gen: u64,
    pub(super) enc_uav_bloom: u64,
    pub(super) enc_ps_hk: u32,
    pub(super) enc_ps_unb_hk: u32,
    pub(super) enc_deferred_frag_ps: bool,
    pub(super) gfx_ps_overlap_chain: u8,
    pub(super) cs_hk_profile: HandleKindProfile,
    pub(super) cur_draw_exact_valid: bool,
    pub(super) cur_draw_pre_unb: u8,
    pub(super) cur_draw_pre_unb_hk: u32,
    pub(super) cur_draw_pre_exact: Vec<usize>,
    pub(super) cur_draw_ps_unb: u8,
    pub(super) cur_draw_ps_unb_hk: u32,
    pub(super) cur_draw_ps_exact: Vec<usize>,
    pub(super) enc_uav_used: bool,
    pub(super) enc_uav_write_stages: MTLStages,
    pub(super) enc_uav_write_unbounded: bool,
    pub(super) enc_uav_write_exact_res: Vec<usize>,
    pub(super) pass_uav_hazard_all: bool,
    pub(super) pass_uav_hazard_res: Vec<usize>,
    pub(super) enc_render_cache: EncRenderCache,
    pub(super) last_draw_params: [u8; 20],
    pub(super) last_draw_params_len: u8,
    pub(super) last_draw_params_va: u64,
}

impl RenderPassSyncState {
    pub(super) fn new() -> Self {
        Self {
            native_attachments: 0..0,
            native_shared: false,
            rp_write_after: MTLStages::empty(),
            rp_write_before: MTLStages::empty(),
            rp_write_soft: [MTLStages::empty(); 2],
            rp_write_split: SplitPend::default(),
            rp_kept_writes: Vec::new(),
            rp_kept_later_draw: false,
            enc_sync_targets: Vec::new(),
            enc_pre_raster_reads: 0,
            enc_pre_raster_srv_uav_reads: 0,
            enc_pre_raster_unbounded_classes: 0,
            enc_pre_raster_exact_res: Vec::new(),
            enc_pre_bloom: 0,
            enc_pre_raster_hk: 0,
            enc_pre_raster_unb_hk: 0,
            enc_ps_reads: 0,
            enc_ps_srv_uav_reads: 0,
            enc_ps_unbounded_classes: 0,
            enc_ps_exact_res: Vec::new(),
            enc_ps_bloom: 0,
            enc_committed_vs_gen: 0,
            enc_committed_ia_gen: 0,
            enc_committed_ps_gen: 0,
            enc_committed_vs_uav_gen: 0,
            enc_committed_ps_uav_gen: 0,
            enc_uav_bloom: 0,
            enc_ps_hk: 0,
            enc_ps_unb_hk: 0,
            enc_deferred_frag_ps: false,
            gfx_ps_overlap_chain: 0,
            cs_hk_profile: HandleKindProfile::OPAQUE,
            cur_draw_exact_valid: false,
            cur_draw_pre_unb: 0,
            cur_draw_pre_unb_hk: 0,
            cur_draw_pre_exact: Vec::new(),
            cur_draw_ps_unb: 0,
            cur_draw_ps_unb_hk: 0,
            cur_draw_ps_exact: Vec::new(),
            enc_uav_used: false,
            enc_uav_write_stages: MTLStages::empty(),
            enc_uav_write_unbounded: false,
            enc_uav_write_exact_res: Vec::new(),
            pass_uav_hazard_all: false,
            pass_uav_hazard_res: Vec::new(),
            enc_render_cache: EncRenderCache::default(),
            last_draw_params: [0u8; 20],
            last_draw_params_len: 0,
            last_draw_params_va: 0,
        }
    }

    pub(super) fn reset_for_begin(&mut self) {
        self.enc_render_cache.reset();
        self.last_draw_params_len = 0;
        self.last_draw_params_va = 0;
        self.rp_write_after = MTLStages::empty();
        self.rp_write_before = MTLStages::empty();
        self.rp_write_soft = [MTLStages::empty(); 2];
        self.rp_write_split = SplitPend::default();
        self.rp_kept_writes.clear();
        self.rp_kept_later_draw = false;
        self.reset_for_render_pass(&[], 0);
        self.gfx_ps_overlap_chain = 0;
        self.cs_hk_profile = HandleKindProfile::OPAQUE;
        self.cur_draw_exact_valid = false;
        self.cur_draw_pre_unb = 0;
        self.cur_draw_pre_unb_hk = 0;
        self.cur_draw_pre_exact.clear();
        self.cur_draw_ps_unb = 0;
        self.cur_draw_ps_unb_hk = 0;
        self.cur_draw_ps_exact.clear();
    }

    /// Reset per-render-encoder tracking fields when opening a new draw or utility render pass.
    pub(super) fn reset_for_render_pass(
        &mut self,
        sync_targets: &[usize],
        opening_pre_raster_reads: u8,
    ) {
        self.native_attachments = 0..0;
        self.native_shared = false;
        self.enc_sync_targets.clear();
        self.enc_sync_targets.extend_from_slice(sync_targets);
        self.enc_pre_raster_reads = opening_pre_raster_reads;
        self.enc_pre_raster_srv_uav_reads = 0;
        self.enc_pre_raster_unbounded_classes = 0;
        self.enc_pre_raster_exact_res.clear();
        self.enc_pre_bloom = 0;
        self.enc_ps_reads = 0;
        self.enc_ps_srv_uav_reads = 0;
        self.enc_ps_unbounded_classes = 0;
        self.enc_ps_exact_res.clear();
        self.enc_ps_bloom = 0;
        self.enc_committed_vs_gen = 0;
        self.enc_committed_ia_gen = 0;
        self.enc_committed_ps_gen = 0;
        self.enc_committed_vs_uav_gen = 0;
        self.enc_committed_ps_uav_gen = 0;
        self.enc_uav_bloom = 0;
        self.enc_pre_raster_hk = 0;
        self.enc_pre_raster_unb_hk = 0;
        self.enc_ps_hk = 0;
        self.enc_ps_unb_hk = 0;
        self.enc_deferred_frag_ps = false;
        self.enc_uav_used = false;
        self.enc_uav_write_stages = MTLStages::empty();
        self.enc_uav_write_unbounded = false;
        self.enc_uav_write_exact_res.clear();
        self.pass_uav_hazard_all = false;
        self.pass_uav_hazard_res.clear();
    }

    /// Mark every newly-added non-zero resource as GPU-used and append unique IDs
    /// to `enc_pre_raster_exact_res` using `enc_pre_bloom` for O(1) negative filtering.
    #[inline]
    pub(super) fn extend_enc_pre_exact(&mut self, src: &[usize]) {
        for &r in src {
            let bit = res_bloom_bit(r);
            if (self.enc_pre_bloom & bit) == 0 {
                self.enc_pre_bloom |= bit;
                if r != 0 {
                    unsafe { (*(r as *const Resource)).mark_gpu_used() };
                }
                self.enc_pre_raster_exact_res.push(r);
            } else if !self.enc_pre_raster_exact_res.contains(&r) {
                if r != 0 {
                    unsafe { (*(r as *const Resource)).mark_gpu_used() };
                }
                self.enc_pre_raster_exact_res.push(r);
            }
        }
    }

    /// Mark every newly-added non-zero resource as GPU-used and append unique IDs
    /// to `enc_ps_exact_res` using `enc_ps_bloom` for O(1) negative filtering.
    #[inline]
    pub(super) fn extend_enc_ps_exact(&mut self, src: &[usize]) {
        for &r in src {
            let bit = res_bloom_bit(r);
            if (self.enc_ps_bloom & bit) == 0 {
                self.enc_ps_bloom |= bit;
                if r != 0 {
                    unsafe { (*(r as *const Resource)).mark_gpu_used() };
                }
                self.enc_ps_exact_res.push(r);
            } else if !self.enc_ps_exact_res.contains(&r) {
                if r != 0 {
                    unsafe { (*(r as *const Resource)).mark_gpu_used() };
                }
                self.enc_ps_exact_res.push(r);
            }
        }
    }

    /// Append unique non-zero UAV-written resource IDs to `enc_uav_write_exact_res`
    /// using `enc_uav_bloom` for O(1) negative filtering.
    #[inline]
    pub(super) fn extend_enc_uav_exact(&mut self, src: &[usize]) {
        for &r in src {
            if r == 0 {
                continue;
            }
            let bit = res_bloom_bit(r);
            if (self.enc_uav_bloom & bit) == 0 {
                self.enc_uav_bloom |= bit;
                self.enc_uav_write_exact_res.push(r);
            } else if !self.enc_uav_write_exact_res.contains(&r) {
                self.enc_uav_write_exact_res.push(r);
            }
        }
    }
}

/// Deferred whole-subresource clears and `DiscardResource` marks.
#[derive(Default)]
pub(super) struct ClearState {
    pub(super) pending_clears: Vec<PendingClear>,
    pub(super) discards: Vec<usize>,
}

/// `ExecuteIndirect` ICB batching, ring handles, and pass-split counters.
#[derive(Default)]
pub(super) struct IcbBatchState {
    pub(super) icb_scratch: Option<Arc<Mutex<UploadRing>>>,
    pub(super) icbs: Option<Arc<Mutex<crate::metal::indirect_icb::IcbRing>>>,
    pub(super) icb_segs: Vec<DrawSeg>,
    pub(super) enc_used_icb: bool,
    pub(super) enc_icb_war_done: bool,
    pub(super) enc_icb_cmds: u32,
    pub(super) icb_dyn: Vec<DynSnapshot>,
    pub(super) icb_qbarriers: Vec<(MTLStages, MTLStages)>,
    pub(super) icb_prepass_pending: bool,
    pub(super) icb_prepass_flushing: bool,
}

impl IcbBatchState {
    pub(super) fn reset_for_begin(
        &mut self,
        icb_scratch: Arc<Mutex<UploadRing>>,
        icbs: Arc<Mutex<crate::metal::indirect_icb::IcbRing>>,
    ) {
        self.icb_scratch = Some(icb_scratch);
        self.icbs = Some(icbs);
        self.icb_segs.clear();
        self.enc_used_icb = false;
        self.enc_icb_war_done = false;
        self.enc_icb_cmds = 0;
        self.icb_dyn.clear();
        self.icb_qbarriers.clear();
        self.icb_prepass_pending = false;
        self.icb_prepass_flushing = false;
    }
}

/// Dirty-tracked `MTL4ArgumentTable` addresses/VBs plus token-validated compute & graphics bind caches.
pub(super) struct BindTableCache {
    pub(super) bound_table_addrs: [u64; 7],
    pub(super) bound_vbs: [(u64, usize); MAX_VERTEX_SLOTS as usize],
    pub(super) cs_bind_cache: CsBindCache,
    pub(super) cs_bind_tokens: Vec<u64>,
    pub(super) gfx_bind_cache: GfxBindCache,
    /// Per-command-list buffer VA -> resource key cache.
    pub(super) buf_va_cache: Box<BufVaCache>,
    /// Per-command-list texture `gpuResourceID` -> resource key cache.
    pub(super) tex_id_cache: Box<TexIdCache>,
}

impl BindTableCache {
    pub(super) fn new() -> Self {
        Self {
            bound_table_addrs: [u64::MAX; 7],
            bound_vbs: [(u64::MAX, usize::MAX); MAX_VERTEX_SLOTS as usize],
            cs_bind_cache: CsBindCache::default(),
            cs_bind_tokens: Vec::new(),
            gfx_bind_cache: GfxBindCache::default(),
            buf_va_cache: BufVaCache::new_boxed(),
            tex_id_cache: TexIdCache::new_boxed(),
        }
    }
}
