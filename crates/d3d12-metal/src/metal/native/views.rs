//! Facts that cannot be recovered from the 24-byte ABI. Record only after
//! successful view creation, including views backed by a Metal view pool.
mod planes;
use super::registry;
use crate::{
    format::{self, Num},
    metal::{
        resource::{MtlTexture, Resource},
        views::{depth_srv_format, Entry, SamplerDesc, DEPTH_SRV_SWIZZLE},
    },
    types::resource_flags,
};
use dxil_metal::{runtime::DescriptorTableEntry as Slot, DescriptorRangeType as Class};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLPixelFormat, MTLResourceID, MTLSamplerState, MTLTexture, MTLTextureType as Texture,
    MTLTextureUsage as Usage,
};

// Retained immutable Metal view. Its reported usage can omit ShaderAtomic,
// so preserve the allocation descriptor as well. This is needed only for the
// small subset of writable views whose allocation requested atomics.
pub(super) struct AtomicView {
    pub view: Retained<MtlTexture>,
    pub usage: Usage,
}

unsafe impl Send for AtomicView {}
unsafe impl Sync for AtomicView {}

impl PartialEq for AtomicView {
    fn eq(&self, other: &Self) -> bool {
        self.usage == other.usage && std::ptr::eq(&*self.view, &*other.view)
    }
}

impl std::fmt::Debug for AtomicView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("AtomicView").field(&self.usage).finish()
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum View {
    Raw,
    Structured(u32),
    Typed {
        dxgi: u32,
        bytes: u64,
        // Implicit ID of the checked RG32Uint UAV or RG16Sint SRV.
        qualified_source: Option<u64>,
    },
    Texture {
        ty: Texture,
        dxgi: u32,
        depth: bool,
        // Implicit ID of the exact D32S8 view copied to the native pool.
        plane_source: Option<u64>,
        ordinary_depth: bool,
        // Exact source shape and mapping for a sibling, clamped SRV or shared array UAV.
        projection_swizzle: Option<u32>,
        // A clamped 2D publication of layer zero in a 2D array.
        // This witness never authorizes a texture-type change.
        first_slice_swizzle: Option<u32>,
        // Derived from the same physical view as the publication. A mixed
        // heap keeps this out of the slot visible to the reference library.
        half_metadata: u64,
        readable: bool,
        whole_2d: bool,
        whole_image: Option<registry::Image>,
        // Exact whole SRV on a tracked render-only placement. Keep this
        // separate from every compute and requested-clear qualifier.
        render_read: bool,
        // The single-mip source ID and the particular use proved for it.
        qualified_uav: Option<super::read_write::QualifiedUav>,
        mips: (u32, u32),
        slices: (u32, u32),
        atomic: Option<Box<AtomicView>>,
    },
}

pub(super) fn slot(bytes: Entry) -> Slot {
    Slot {
        gpu_va: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
        texture_view_id: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
        metadata: u64::from_le_bytes(bytes[16..].try_into().unwrap()),
    }
}

fn class(writable: bool) -> Class {
    if writable {
        Class::Uav
    } else {
        Class::Srv
    }
}

const IDENTITY_MAPPING: u32 = 0x1688;

pub(in crate::metal) fn valid_mapping(mapping: u32) -> bool {
    mapping >> 12 == 1 && (0..4).all(|i| (mapping >> (3 * i)) & 7 <= 5)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::metal) fn note_buffer(
    r: &Resource,
    writable: bool,
    slot: Slot,
    dxgi: u32,
    first: u64,
    count: u32,
    stride: u32,
    raw: bool,
    mapping: u32,
) -> Option<registry::Generation> {
    let reg = r.native.as_ref()?;
    let fact = (|| {
        if !writable && mapping != 0 && !valid_mapping(mapping) {
            return Err("unsupported buffer component mapping");
        }
        // Raw and structured views carry just an address and byte extent.
        // Neither the slot nor its pointer loads apply a component remap.
        // As in the buffer producer, zero is the legacy identity spelling.
        if !writable && (raw || stride != 0) && !matches!(mapping, 0 | IDENTITY_MAPPING) {
            return Err("unrepresented raw or structured component mapping");
        }
        let unit = if raw {
            4
        } else if stride != 0 {
            if stride % 4 != 0 || stride > 2048 {
                return Err("invalid structured buffer format or stride");
            }
            u64::from(stride)
        } else {
            u64::from(format::info(dxgi).bytes)
        };
        // Hardware typed accesses use the exact texture width. Its auxiliary
        // byte count may saturate at 4 GiB. Software, raw and structured
        // accesses rely on the encoded length itself, which must fit exactly.
        let start = first.checked_mul(unit);
        let len = u64::from(count) * unit;
        let encoded = if slot.texture_view_id != 0 {
            len.min(u32::MAX.into())
        } else {
            len
        };
        if unit == 0
            || encoded != u64::from(slot.metadata as u32)
            || start.and_then(|n| r.gpu_va.checked_add(n)) != Some(slot.gpu_va)
            || start
                .and_then(|n| n.checked_add(len))
                .is_none_or(|end| end > r.desc.Width)
        {
            return Err("buffer view was truncated or its address or byte count is inconsistent");
        }
        Ok(if raw {
            View::Raw
        } else if stride != 0 {
            View::Structured(stride)
        } else {
            View::Typed {
                dxgi,
                bytes: len,
                qualified_source: super::typed_buffer::source(r, slot, dxgi, first, count, writable),
            }
        })
    })();
    Some(reg.view(class(writable), slot, fact))
}

#[allow(clippy::too_many_arguments)]
pub(in crate::metal) fn note_texture(
    r: &Resource,
    desc: Option<&[u8; 40]>,
    writable: bool,
    bytes: Entry,
    ty: Texture,
    fmt: MTLPixelFormat,
    mips: (u32, u32),
    slices: (u32, u32),
    swizzle: u32,
) -> Option<registry::Generation> {
    let reg = r.native.as_ref()?;
    let marked = !writable && registry::native_sampler_layout();
    let memo_key = registry::TexViewKey {
        writable,
        marked,
        has_desc: desc.is_some(),
        desc: desc.copied().unwrap_or([0u8; 40]),
        bytes,
        ty: ty.0,
        fmt: fmt.0,
        mips,
        slices,
        swizzle,
    };
    if let Some(gen_id) = reg.cached_tex_view(&memo_key) {
        return Some(gen_id);
    }
    let fact = (|| {
        let t = r.texture().ok_or("missing texture backing")?;
        // A D3D 1D view and a one-row D3D 2D view have identical Metal
        // signatures. Retain the distinction for late heap validation and
        // decode the original descriptor with its own layout (no plane).
        let metal_type = ty;
        // The publication key includes the full slot. Authenticate the
        // mapped border colors here as well, including logical lines and
        // indexed reads that can later reuse this exact publication.
        let expected = crate::metal::views::packed_metadata(fmt, metal_type, swizzle, marked);
        if slot(bytes).metadata >> 32 != expected >> 32 {
            return Err("texture metadata disagrees with the live format or mapping");
        }
        let ty = if r.desc.Dimension == crate::types::dim::TEXTURE1D {
            if t.height() != 1 || !matches!(t.textureType(), Texture::Type2D | Texture::Type2DArray) {
                return Err("native 1D texture requires height-one Metal 2D storage");
            }
            match ty {
                Texture::Type2D => Texture::Type1D,
                Texture::Type2DArray => Texture::Type1DArray,
                _ => return Err("incompatible Metal view for a 1D texture"),
            }
        } else {
            ty
        };
        // Only this storage needs the additional plane proof. The helper
        // checks the actual parent and the retained Metal view as well.
        let combined = r.mtl_format == MTLPixelFormat::Depth32Float_Stencil8;
        let mut dxgi = r.desc.Format;
        if let Some(d) = desc {
            let word = |i: usize| u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap());
            if word(0) != 0 {
                dxgi = word(0);
            }
            if writable {
                if matches!(ty, Texture::Type2D | Texture::Type2DArray)
                    && word(if ty == Texture::Type2D { 3 } else { 5 }) != 0
                {
                    return Err("unsupported UAV plane");
                }
                if ty == Texture::Type3D {
                    let depth = r.desc.depth().checked_shr(mips.0).unwrap_or(0).max(1);
                    if word(3) != 0 || ![depth, u32::MAX].contains(&word(4)) {
                        return Err("partial 3D UAV W range is not represented by the Metal view");
                    }
                }
            } else {
                if !valid_mapping(word(2)) {
                    return Err("invalid texture component mapping");
                }
                if word(4) != mips.0 || ![u32::MAX, mips.1].contains(&word(5)) {
                    return Err("texture SRV mip range was clamped");
                }
                if !combined
                    && matches!(ty, Texture::Type2D | Texture::Type2DArray)
                    && word(if ty == Texture::Type2D { 6 } else { 8 }) != 0
                {
                    return Err("unsupported SRV plane");
                }
            }
        }
        let info = format::info(dxgi);
        let depth_format = depth_srv_format(fmt);
        let depth = depth_format.is_some();
        let plane_source = if combined {
            if writable {
                return Err("combined depth/stencil requires an explicit SRV");
            }
            Some(planes::check(r, desc, metal_type, fmt, mips, slices)?)
        } else {
            None
        };
        if let Some(expected) = depth_format {
            if writable
                || t.pixelFormat() != fmt
                || desc.is_none_or(|d| {
                    d[..4] != expected.to_le_bytes() || d[8..12] != IDENTITY_MAPPING.to_le_bytes()
                })
            {
                return Err("expected identity R16_UNORM on D16 or identity R32_FLOAT on D32");
            }
        } else if !combined
            && (fmt == MTLPixelFormat::Invalid
                || info.mtl != fmt
                || info.is_depth_stencil()
                || matches!(info.num, Num::Typeless | Num::Video))
        {
            return Err("unsupported or inexact Metal color view format");
        }
        if t.sampleCount() != 1
            || mips.1 == 0
            || slices.1 == 0
            || mips
                .0
                .checked_add(mips.1)
                .is_none_or(|n| n > r.desc.mip_levels())
            || slices
                .0
                .checked_add(slices.1)
                .is_none_or(|n| n > r.desc.array_size())
        {
            return Err("multisample or invalid texture subresource range");
        }
        if writable {
            // Both committed and placed textures request ShaderRead. Keep
            // that guarantee for read_write views, including coherent UAVs.
            if mips.1 != 1
                || !t.usage().contains(Usage::ShaderRead | Usage::ShaderWrite)
                || r.desc.Flags & resource_flags::ALLOW_UNORDERED_ACCESS == 0
            {
                return Err("texture is not a writable single-mip UAV");
            }
        } else if !t.usage().contains(Usage::ShaderRead)
            || r.desc.Flags & resource_flags::DENY_SHADER_RESOURCE != 0
        {
            return Err("texture cannot be read as an SRV");
        }
        let atomic = if writable && reg.atomic_texture() {
            Some(Box::new(AtomicView {
                view: r
                    .texture_view(fmt, metal_type, mips, slices)
                    .ok_or("missing Metal atomic view")?,
                usage: reg.creation_usage,
            }))
        } else {
            None
        };
        let clamp = slot(bytes).metadata as u32;
        let first_slice_swizzle = if clamp != 0 && !writable && !depth && !combined
            && ty == Texture::Type2D && slices == (0, 1)
            && t.textureType() == Texture::Type2DArray
            && t.arrayLength() == usize::from(r.desc.DepthOrArraySize)
        {
            desc.and_then(|raw| super::slice::clamped_first_slice(r.desc, raw, dxgi, mips, clamp))
                .filter(|s| *s == swizzle)
        } else {
            None
        };
        let projection_swizzle = if !writable && !depth && !combined
            && (f32::from_bits(clamp) != 0.
                || ty == Texture::Type2DArray && (slices.1 == 1 || super::line::color_format(dxgi)))
            && (ty == Texture::Type2DArray
                || ty == Texture::Type2D && t.textureType() == Texture::Type2D && slices == (0, 1))
        {
            let array = (ty == Texture::Type2DArray).then_some(slices);
            super::slice::color_mapping(r.desc, desc, dxgi, mips, array, clamp)
                .filter(|s| *s == swizzle)
        } else if !writable && matches!(ty, Texture::TypeCube | Texture::TypeCubeArray) {
            desc.and_then(|d| {
                let words = std::array::from_fn(|i| {
                    u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap())
                });
                let key = super::cube::single_view(r.desc, words)?;
                (key.ty == ty.0 && key.format == fmt.0 && key.mips == mips && key.slices == slices
                    && key.swizzle == swizzle).then_some(swizzle)
            })
        } else if !writable && ty == Texture::Type2D && !depth && !combined
            && t.textureType() == Texture::Type2D && slices == (0, 1)
        {
            super::slice::mapping(r.desc, desc, dxgi, mips).filter(|s| *s == swizzle)
        } else if writable && matches!(ty, Texture::Type2D | Texture::Type2DArray)
            && (ty != Texture::Type2D || t.textureType() == Texture::Type2D)
        {
            let words = desc.map(|d| std::array::from_fn(|i| {
                u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap())
            }));
            super::array_uav::view_key(r.desc, words).and_then(|(format, key)| {
                (format == dxgi && key.ty == ty.0 && key.format == fmt.0 && key.mips == mips
                    && key.slices == slices && key.swizzle == swizzle).then_some(swizzle)
            })
        } else {
            None
        };
        let whole = r.desc.Format == dxgi
            && r.desc.Layout == 0 && r.desc.SampleCount == 1 && r.desc.SampleQuality == 0
            && r.desc.array_size() == 1 && r.desc.mip_levels() == 1
            && matches!((r.desc.Dimension, ty),
                (crate::types::dim::TEXTURE2D, Texture::Type2D)
                | (crate::types::dim::TEXTURE3D, Texture::Type3D))
            // Require the original D3D shape as well as the Metal
            // shape. The ordinary checks above already validate plane,
            // mip range and the entire W extent of a volume UAV.
            && desc.is_none_or(|d| {
                let word = |i: usize| u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap());
                word(0) == dxgi && word(1) == if ty == Texture::Type3D { 8 } else { 4 }
                    && word(2) == if writable { 0 } else { IDENTITY_MAPPING }
            })
            && mips == (0, 1) && slices == (0, 1) && clamp == 0
            && swizzle == crate::metal::resource::SWIZZLE_IDENTITY
            && t.textureType() == ty && t.pixelFormat() == fmt
            && t.width() as u64 == r.desc.Width && t.height() == r.desc.Height as usize
            && t.depth() == r.desc.depth() as usize && t.mipmapLevelCount() == 1
            && t.arrayLength() == 1 && t.sampleCount() == 1
            && t.usage().contains(Usage::ShaderRead)
            && (r.desc.Flags & resource_flags::ALLOW_RENDER_TARGET == 0
                || t.usage().contains(Usage::RenderTarget));
        Ok(View::Texture {
            ty,
            dxgi,
            depth,
            projection_swizzle,
            first_slice_swizzle,
            half_metadata: if !writable && dxil_metal::native_dxil::packed_filter::half_channels(dxgi).is_some() {
                crate::metal::views::packed_metadata(fmt, metal_type, swizzle, true)
            } else {
                0
            },
            plane_source,
            // The exact retained source has this swizzle before the pool
            // copy. A bare depth view cannot supply the missing channels
            // to ordinary vector fetches.
            ordinary_depth: !combined && depth
                && ty == Texture::Type2D
                && t.textureType() == Texture::Type2D
                && swizzle == DEPTH_SRV_SWIZZLE,
            readable: t.usage().contains(Usage::ShaderRead),
            whole_image: (whole && t.usage().contains(Usage::ShaderWrite))
                .then(|| registry::Image::new(r.desc)),
            render_read: whole && !writable && super::render_load::eligible(r),
            // Ordered UAVs and paired R32 reads both require the whole image.
            whole_2d: (writable || super::r32::render_image(&r.desc))
                && r.desc.Format == dxgi
                && r.desc.Dimension == crate::types::dim::TEXTURE2D
                && r.desc.array_size() == 1
                && mips == (0, 1)
                && slices == (0, 1)
                && t.textureType() == Texture::Type2D
                && t.pixelFormat() == fmt
                && t.mipmapLevelCount() == 1
                && t.usage().contains(Usage::ShaderRead),
            qualified_uav: if writable {
                super::read_write::source(r, desc, dxgi, ty, mips.0, slices)
            } else {
                None
            },
            mips,
            slices,
            atomic,
        })
    })();
    let gen_id = reg.view(class(writable), slot(bytes), fact);
    reg.cache_tex_view(memo_key, gen_id);
    Some(gen_id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::metal) struct SamplerFact {
    pub native_words: Option<(u64, u64)>,
    pub spatial: crate::metal::views::Spatial,
    pub linear_mips: bool,
    pub comparison: bool,
    pub anisotropic: bool,
    pub border: bool,
    // Per address axis, the physical RGBA components of a negative-zero
    // border. Shared Metal sampler IDs alone cannot distinguish the signs.
    pub negative_border: [u8; 3],
    pub limits: Option<u32>,
    // Integral levels unchanged by the clamps, with identical spatial
    // filters before and after rebasing a one-level view to level zero.
    pub projectable: u32,
}

impl SamplerFact {
    pub(in crate::metal) fn check_lod(
        self,
        access: &dxil_metal::native_dxil::ResourceAccess,
        stage: dxil_metal::ShaderStage,
        producer: dxil_metal::ShaderProducer,
        metadata: u64,
    ) -> Result<(), &'static str> {
        use dxil_metal::native_dxil::SamplerLod;
        let bias = f32::from_bits(metadata as u32);
        let limits = (metadata >> 32) as u32;
        let exact = dxil_metal::native_dxil::sampler::exact(limits);
        if limits != 0 && !exact && self.limits != Some(limits) {
            return Err("sampler limits disagree with the live description");
        }
        // Only older ordinary fragment programs could have emitted an
        // unguarded instruction clamp. A missing bit is not evidence that
        // the old shader checks empty intervals.
        if access.instruction_clamp.is_none() {
            if producer == dxil_metal::ShaderProducer::NativeDxil
                && stage == dxil_metal::ShaderStage::Fragment
                && !access.comparison
                && access.sampler_lod != SamplerLod::Explicit
            {
                return Err("legacy fragment sampler lacks an instruction MinLOD proof, rebuild the native shader");
            }
            if bias != 0. || self.anisotropic {
                return Err("MipLODBias and anisotropy require a native sampler LOD proof");
            }
            return Ok(());
        }
        if access.sampler_lod == SamplerLod::Unknown {
            return Err("missing native sampler LOD operation");
        }
        // Older derivative libraries cannot apply bias after limiting
        // anisotropy, or keep spatial taps under an instruction minimum.
        // Preserve those restrictions even after re-exporting the plan.
        let footprint = access.sampler_lod.has_footprint();
        if self.anisotropic && access.sampler_lod == SamplerLod::InstructionBias {
            return Err("anisotropic filtering cannot preserve implicit instruction bias");
        }
        if bias != 0.
            && (access.zero_bias
                || self.anisotropic && !footprint && access.sampler_lod != SamplerLod::Explicit)
        {
            return Err("nonzero sampler MipLODBias with explicit gradients or implicit anisotropic filtering");
        }
        if (self.anisotropic || bias != 0.) && limits == 0 {
            return Err("anisotropy or MipLODBias requires representable native sampler limits");
        }
        if access.instruction_clamp == Some(true)
            && (self.anisotropic && !footprint || self.limits.is_none() && !exact)
        {
            return Err(
                "instruction MinLOD needs representable sampler limits and a compatible shader",
            );
        }
        Ok(())
    }
}

pub(in crate::metal) fn sampler_fact(d: &SamplerDesc) -> Result<SamplerFact, &'static str> {
    let comparison = d.filter & 0x80 != 0;
    // sampler_state sets linear min/mag/mip and the D3D limit for these
    // two enumerants. Do not admit arbitrary combinations of the aniso bit,
    // reduction filters or the optional OPTIONS19 point-mip extension.
    let aniso = matches!(d.filter, 0x55 | 0xd5);
    if !aniso && d.filter & !0x95 != 0 {
        Err("unsupported sampler filter")
    } else if aniso && !matches!(d.max_anisotropy, 1 | 2 | 4 | 8 | 16) {
        // Metal accepts intermediate limits but can round UP (e.g. 3 to
        // 4 on Apple9). Never let that or the builder's clamp prove a limit.
        Err("anisotropic sampler requires exactly representable MaxAnisotropy (1, 2, 4, 8 or 16)")
    } else if comparison && !(1..=8).contains(&d.comparison) {
        Err("invalid sampler comparison function")
    } else if d.address.iter().any(|a| !(1..=5).contains(a)) {
        Err("unsupported sampler address mode")
    } else if d.address.contains(&4) && ![[0.; 4], [0., 0., 0., 1.], [1.; 4]].contains(&d.border) {
        Err("Metal cannot represent the sampler border color")
    } else if !(-16.0..=15.99).contains(&d.mip_lod_bias) {
        Err("sampler MipLODBias outside the D3D range")
    } else if !d.min_lod.is_finite() || !d.max_lod.is_finite() || d.min_lod > d.max_lod {
        Err("invalid sampler LOD interval")
    } else {
        let mut projectable = 0;
        if d.mip_lod_bias == 0. && matches!(d.filter, 0 | 1 | 0x14 | 0x15) && d.min_lod <= 0.0 {
            for n in 0..dxil_metal::native_dxil::mip::LEVELS {
                if n as f32 <= d.max_lod {
                    projectable |= 1 << n;
                }
            }
        }
        let native = crate::metal::views::sampler_slot(0, d, true);
        let mut signs = 0;
        for (i, c) in d.border.iter().enumerate() {
            if c.to_bits() == (-0.0f32).to_bits() {
                signs |= 1 << i;
            }
        }
        Ok(SamplerFact {
            native_words: Some((native.texture_view_id, native.metadata)),
            spatial: crate::metal::views::Spatial::of(d),
            linear_mips: d.filter & 1 != 0,
            comparison,
            anisotropic: aniso && d.max_anisotropy > 1,
            border: d.address.contains(&4),
            negative_border: d.address.map(|mode| if mode == 4 { signs } else { 0 }),
            limits: dxil_metal::native_dxil::sampler::limits(
                d.filter,
                d.max_anisotropy,
                d.min_lod,
                d.max_lod,
            ),
            projectable,
        })
    }
}

pub(in crate::metal) fn note_sampler(d: &SamplerDesc, state: &ProtocolObject<dyn MTLSamplerState>) {
    if !registry::enabled() {
        return;
    }
    let id = unsafe { std::mem::transmute::<MTLResourceID, u64>(state.gpuResourceID()) };
    let slot = crate::metal::views::sampler_slot(id, d, registry::native_sampler_layout());
    let fact = sampler_fact(d);
    // Metal may intern distinct D3D descriptions to the same sampler ID.
    // An approximated description must never be admitted via that collision.
    if let Some(live) = registry::live_read() {
        if live.has_sampler_id(id) && live.samplers.get(&slot) == Some(&fact) {
            return;
        }
    }
    let mut live = registry::registry().write().unwrap();
    live.publish_sampler_id(id);
    registry::note_sampler_published(live.sampler_id_count());
    let old = live.samplers.entry(slot).or_insert(fact);
    if *old != fact {
        *old = match (*old, fact) {
            (Ok(mut a), Ok(b)) if a.comparison == b.comparison => {
                if a.spatial != b.spatial {
                    a.spatial = crate::metal::views::Spatial::Mixed;
                }
                a.anisotropic |= b.anisotropic;
                a.linear_mips |= b.linear_mips;
                a.border |= b.border;
                for (axis, mask) in a.negative_border.iter_mut().zip(b.negative_border) {
                    *axis |= mask;
                }
                if a.limits != b.limits {
                    a.limits = None;
                }
                if a.native_words != b.native_words {
                    a.native_words = None;
                }
                a.projectable &= b.projectable;
                Ok(a)
            }
            _ => Err("ambiguous Metal sampler encoding"),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anisotropic_sampler_limits_and_projection() {
        let mut d = SamplerDesc {
            address: [3; 3],
            comparison: 2,
            max_lod: f32::MAX,
            ..Default::default()
        };
        for filter in [0x55, 0xd5] {
            d.filter = filter;
            for limit in 0..=17 {
                d.max_anisotropy = limit;
                let fact = sampler_fact(&d);
                if matches!(limit, 1 | 2 | 4 | 8 | 16) {
                    let fact = fact.unwrap();
                    assert_eq!(fact.comparison, filter == 0xd5);
                    assert_eq!(fact.anisotropic, limit > 1);
                    assert_eq!(fact.projectable, 0);
                } else {
                    assert!(fact.unwrap_err().contains("MaxAnisotropy"));
                }
            }
        }
        d.max_anisotropy = 8;
        for filter in [0x40, 0x45, 0x54, 0x56, 0xd4, 0x155, 0x1d5, 0x255] {
            d.filter = filter;
            assert!(sampler_fact(&d).is_err(), "{filter:#x}");
        }
        d.filter = 0xd5;
        d.comparison = 0;
        assert!(sampler_fact(&d).is_err());
        // Ordinary trilinear ignores the inactive limit, as before.
        d.filter = 0x15;
        d.max_anisotropy = 0;
        assert!(!sampler_fact(&d).unwrap().anisotropic);
        assert_ne!(sampler_fact(&d).unwrap().projectable, 0);
        for bias in [-16., -0.4375, 0.25, 15.99] {
            d.mip_lod_bias = bias;
            assert_eq!(sampler_fact(&d).unwrap().projectable, 0);
        }
        for bias in [-16.01, 16., f32::INFINITY, f32::NAN] {
            d.mip_lod_bias = bias;
            assert!(sampler_fact(&d).is_err());
        }
        d.mip_lod_bias = -0.;
        assert_ne!(sampler_fact(&d).unwrap().projectable, 0);
    }
}
