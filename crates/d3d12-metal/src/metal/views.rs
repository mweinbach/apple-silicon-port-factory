//! Shader-visible descriptors: D3D12 SRV/UAV/CBV/sampler descriptions →
//! 24-byte `IRDescriptorTableEntry`s (`dxil_metal::runtime`).
//!
//! Texture views and samplers produce Metal `MTLResourceID`s that go into the
//! entry. Native views use the Metal 4 [`super::view_pool`]. Software typed
//! buffers carry an exact byte range and a format tag instead of a texture ID.
//! See `docs/design/TYPED_BUFFER_VIEWS.md` for the Direct3D format rules,
//! GPU fixtures and reference limitations.

use super::resource::{
    is_texture_buffer_format_supported, Resource, MAX_TEXTURE_BUFFER_WIDTH, SWIZZLE_IDENTITY,
};
use crate::format;
use dxil_metal::runtime::{buffer_metadata_sw, BufferView, DescriptorTableEntry, SwTypedFormat};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

pub type Entry = [u8; 24];

/// Carry the registration returned by this encoding operation. Another
/// write can publish identical bytes with different facts before the
/// caller even gets a chance to store this descriptor.
#[derive(Clone, Copy)]
pub(super) struct Encoded {
    pub(super) bytes: Entry,
    pub(super) view: Option<super::native::Generation>,
}

impl Encoded {
    pub(super) fn plain(bytes: Entry) -> Self {
        Self { bytes, view: None }
    }

    pub(super) fn gpu_va(self) -> u64 {
        u64::from_le_bytes(self.bytes[..8].try_into().unwrap())
    }
}

// ---------------------------------------------------------------------------
// Active software typed-buffer format mask (for Metal function-constant PSO specialization)
// ---------------------------------------------------------------------------

static ACTIVE_SW_TYPED_READ_MASK: AtomicU64 = AtomicU64::new(0);
static ACTIVE_SW_TYPED_WRITE_MASK: AtomicU64 = AtomicU64::new(0);

/// Returns `true` unless `PORT_AIR_TBUF_SPEC=0` disables function-constant specialization of
/// `dxil_metal::air_tbuf` software typed-buffer fallback helpers.
pub fn tbuf_spec_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("PORT_AIR_TBUF_SPEC").ok().as_deref() != Some("0")
    })
}

/// Records that the application created a non-null software typed-buffer view of `fmt`,
/// enabling its format bit in the global function-constant specialization masks.
///
/// Writable UAV views set both read and write masks because HLSL `RWBuffer<T>` supports reads,
/// writes, atomics, and `GetDimensions` on the same descriptor.
#[inline]
pub fn note_sw_typed_view(fmt: SwTypedFormat, writable: bool, non_default_swizzle: bool) {
    let bit = dxil_metal::air_tbuf::tbuf_format_bit(fmt);
    if writable {
        let prev_r = ACTIVE_SW_TYPED_READ_MASK.fetch_or(bit, Ordering::Release);
        let prev_w = ACTIVE_SW_TYPED_WRITE_MASK.fetch_or(bit, Ordering::Release);
        if (prev_r & bit) == 0 || (prev_w & bit) == 0 {
            log::info!(
                target: "d3d",
                "air_tbuf: activated sw typed UAV format {fmt:?} (read_mask={:#x}, write_mask={:#x})",
                prev_r | bit,
                prev_w | bit
            );
        }
    } else {
        let rbit = bit | if non_default_swizzle { dxil_metal::air_tbuf::TBUF_SWIZZLE_BIT } else { 0 };
        let prev_r = ACTIVE_SW_TYPED_READ_MASK.fetch_or(rbit, Ordering::Release);
        if (prev_r & rbit) != rbit {
            log::info!(
                target: "d3d",
                "air_tbuf: activated sw typed SRV format {fmt:?} (swz={non_default_swizzle}, read_mask={:#x}, write_mask={:#x})",
                prev_r | rbit,
                ACTIVE_SW_TYPED_WRITE_MASK.load(Ordering::Relaxed)
            );
        }
    }
}

/// Returns `(read_mask, write_mask)` of all software typed-buffer formats created so far in this
/// process (or `(u64::MAX, u64::MAX)` when `PORT_AIR_TBUF_SPEC=0`).
#[inline(always)]
pub fn active_sw_typed_masks() -> (u64, u64) {
    if !tbuf_spec_enabled() {
        return (u64::MAX, u64::MAX);
    }
    (
        ACTIVE_SW_TYPED_READ_MASK.load(Ordering::Acquire),
        ACTIVE_SW_TYPED_WRITE_MASK.load(Ordering::Acquire),
    )
}

#[cfg(test)]
pub(crate) fn reset_sw_typed_masks_for_test() {
    ACTIVE_SW_TYPED_READ_MASK.store(0, Ordering::Release);
    ACTIVE_SW_TYPED_WRITE_MASK.store(0, Ordering::Release);
}

// ---------------------------------------------------------------------------
// Samplers
// ---------------------------------------------------------------------------

/// `D3D12_SAMPLER_DESC` (52 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SamplerDesc {
    pub filter: u32,
    pub address: [u32; 3],
    pub mip_lod_bias: f32,
    pub max_anisotropy: u32,
    pub comparison: u32,
    pub border: [f32; 4],
    pub min_lod: f32,
    pub max_lod: f32,
}
const _: () = assert!(std::mem::size_of::<SamplerDesc>() == 52);

struct SamplerCache(Mutex<HashMap<[u32; 13], Retained<ProtocolObject<dyn MTLSamplerState>>>>);
unsafe impl Send for SamplerCache {}
unsafe impl Sync for SamplerCache {}

fn address_mode(a: u32) -> MTLSamplerAddressMode {
    match a {
        2 => MTLSamplerAddressMode::MirrorRepeat,
        3 => MTLSamplerAddressMode::ClampToEdge,
        4 => MTLSamplerAddressMode::ClampToBorderColor,
        5 => MTLSamplerAddressMode::MirrorClampToEdge,
        _ => MTLSamplerAddressMode::Repeat,
    }
}

/// Metal has three fixed border colors; pick the closest.
fn border_color(c: [f32; 4]) -> MTLSamplerBorderColor {
    if c[3] < 0.5 {
        MTLSamplerBorderColor::TransparentBlack
    } else if c[0] + c[1] + c[2] > 1.5 {
        MTLSamplerBorderColor::OpaqueWhite
    } else {
        MTLSamplerBorderColor::OpaqueBlack
    }
}

/// D3D12_COMPARISON_FUNC (1..=8) → MTLCompareFunction (0..=7).
pub fn compare_function(f: u32) -> MTLCompareFunction {
    MTLCompareFunction(f.clamp(1, 8) as usize - 1)
}

// The sampler cache retains these objects permanently. Record IDs only for the
// linear experiment so dispatch never needs to scan every cached Metal sampler.
static LINEAR_SAMPLERS: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();

pub(super) fn known_sampler(id: u64) -> bool {
    LINEAR_SAMPLERS.get().is_some_and(|ids| ids.lock().unwrap().contains(&id))
}

/// The sampler state for `d` (cached; never freed: descriptor heaps may
/// reference it at any time).
pub fn sampler_state(d: &SamplerDesc) -> Result<Retained<ProtocolObject<dyn MTLSamplerState>>, String> {
    let key: [u32; 13] = unsafe { std::mem::transmute(*d) };
    let cache = SAMPLERS.get_or_init(|| SamplerCache(Mutex::new(HashMap::new())));
    let mut m = cache.0.lock().unwrap();
    if let Some(s) = m.get(&key) {
        return Ok(s.clone());
    }
    let dev = super::device().ok_or("no device")?;
    let f = d.filter;
    // The selector is available on Metal 4 but min/max reduction starts
    // at Apple10 (Metal Feature Set Tables). Validation aborts during
    // state creation on earlier families, before descriptor admission.
    if f & 0x100 != 0 && !dev.apple10 {
        return Err("sampler minimum or maximum reduction requires Apple10".into());
    }
    let sd = MTLSamplerDescriptor::new();
    let lin = |b: u32| if b & 1 != 0 { MTLSamplerMinMagFilter::Linear } else { MTLSamplerMinMagFilter::Nearest };
    sd.setMinFilter(lin(f >> 4));
    sd.setMagFilter(lin(f >> 2));
    sd.setMipFilter(if f & 1 != 0 { MTLSamplerMipFilter::Linear } else { MTLSamplerMipFilter::Nearest });
    if f & 0x40 != 0 {
        sd.setMaxAnisotropy(d.max_anisotropy.clamp(1, 16) as usize);
    }
    match (f >> 7) & 3 {
        1 => sd.setCompareFunction(compare_function(d.comparison)),
        2 => sd.setReductionMode(MTLSamplerReductionMode::Minimum),
        3 => sd.setReductionMode(MTLSamplerReductionMode::Maximum),
        _ => {}
    }
    sd.setSAddressMode(address_mode(d.address[0]));
    sd.setTAddressMode(address_mode(d.address[1]));
    sd.setRAddressMode(address_mode(d.address[2]));
    sd.setBorderColor(border_color(d.border));
    sd.setLodMinClamp(d.min_lod.max(0.0));
    sd.setLodMaxClamp(if d.max_lod.is_finite() { d.max_lod.max(d.min_lod.max(0.0)) } else { f32::MAX });
    sd.setSupportArgumentBuffers(true);
    let s = dev.dev.newSamplerStateWithDescriptor(&sd).ok_or_else(|| format!("newSamplerState({d:?})"))?;
    super::native::note_sampler(d, &s);
    m.insert(key, s.clone());
    if super::linear::track_bindings() {
        let id = unsafe { std::mem::transmute::<MTLResourceID, u64>(s.gpuResourceID()) };
        LINEAR_SAMPLERS.get_or_init(Default::default).lock().unwrap().insert(id);
    }
    Ok(s)
}

static SAMPLERS: OnceLock<SamplerCache> = OnceLock::new();

#[cfg(target_os = "macos")]
pub(crate) fn sampler_words(id: u64, spatial: u64, metadata: u64) -> Option<[u32; 13]> {
    // Require the complete metadata of the active layout. An erased high
    // word in a native heap must not pass as an MSC descriptor.
    let native = super::native::native_sampler_layout();
    let cache = SAMPLERS.get()?.0.lock().unwrap();
    let matching = cache.iter().filter_map(|(words, state)| {
        let actual = unsafe { std::mem::transmute::<MTLResourceID, u64>(state.gpuResourceID()) };
        if actual != id {
            return None;
        }
        let d = unsafe { std::mem::transmute::<[u32; 13], SamplerDesc>(*words) };
        let slot = sampler_slot(id, &d, native);
        (slot.texture_view_id == spatial && slot.metadata == metadata).then_some(*words)
    });
    super::dispatch_snapshot::resolve_sampler(matching)
}

/// The mip mode alone cannot distinguish the spatial filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spatial {
    Point,
    Linear,
    Mixed,
}

impl Spatial {
    pub(super) fn of(d: &SamplerDesc) -> Self {
        match d.filter & 0x14 {
            0 => Self::Point,
            0x14 => Self::Linear,
            _ => Self::Mixed,
        }
    }
}

pub(super) fn sampler_slot(id: u64, d: &SamplerDesc, native: bool) -> DescriptorTableEntry {
    let (spatial, limits) = if native {
        dxil_metal::native_dxil::sampler::native_border_words(
            d.filter,
            d.max_anisotropy,
            d.min_lod,
            d.max_lod,
            d.address,
            d.border,
        )
    } else {
        (0, 0)
    };
    DescriptorTableEntry {
        gpu_va: id,
        texture_view_id: spatial,
        metadata: u64::from(d.mip_lod_bias.to_bits()) | (u64::from(limits) << 32),
    }
}

pub(super) fn sampler_descriptor_for(
    d: &SamplerDesc,
    native: bool,
) -> Result<DescriptorTableEntry, String> {
    let s = sampler_state(d)?;
    let id: u64 = unsafe { std::mem::transmute::<MTLResourceID, u64>(s.gpuResourceID()) };
    Ok(sampler_slot(id, d, native))
}

pub(super) fn sampler_entry_for(d: &SamplerDesc, native: bool) -> Result<Entry, String> {
    Ok(sampler_descriptor_for(d, native)?.to_bytes())
}

pub fn sampler_entry(d: &SamplerDesc) -> Result<Entry, String> {
    sampler_entry_for(d, super::native::native_sampler_layout())
}

// ---------------------------------------------------------------------------
// CBV
// ---------------------------------------------------------------------------

/// `D3D12_CONSTANT_BUFFER_VIEW_DESC`: BufferLocation, SizeInBytes.
pub fn cbv_entry(va: u64, size: u32) -> Entry {
    DescriptorTableEntry::buffer(va, dxil_metal::runtime::buffer_metadata(size as u64, 0, false)).to_bytes()
}

// ---------------------------------------------------------------------------
// SRV / UAV
// ---------------------------------------------------------------------------

/// D3D12 `Shader4ComponentMapping` → packed Metal swizzle, also folding the
/// stencil-in-G convention of `X24_TYPELESS_G8_UINT`/`X32_TYPELESS_G8X24_UINT`
/// (Metal stencil views return stencil in R).
pub(super) fn swizzle(mapping: u32, dxgi: u32) -> u32 {
    let stencil_in_g = matches!(dxgi, 47 | 22);
    let bgrx = matches!(dxgi, 88 | 93); // B8G8R8X8: alpha reads as 1
    let mut out = 0u32;
    for c in 0..4 {
        let m = (mapping >> (3 * c)) & 7;
        let s = match m {
            0..=3 => {
                let ch = if stencil_in_g {
                    // X32_TYPELESS_G8X24_UINT has an absent UINT alpha.
                    // Apply D3D's default one before the caller's mapping.
                    // Leave the separately emulated D24 family unchanged.
                    match m {
                        1 => 0, // G → stencil (Metal R)
                        3 if dxgi == 22 => 5,
                        _ => 4,
                    }
                } else if bgrx && m == 3 {
                    5
                } else {
                    m
                };
                match ch {
                    4 => 0u32, // Zero
                    5 => 1,    // One
                    ch => 2 + ch,
                }
            }
            4 => 0, // FORCE_VALUE_0
            _ => 1, // FORCE_VALUE_1
        };
        out |= s << (8 * c);
    }
    out
}

const DEFAULT_MAPPING: u32 = 0x1688;

// Metal leaves unused depth channels undefined. Keep the actual depth plane
// (including its filtering and comparison support), but supply the channel
// defaults of the D3D single-channel SRV to ordinary vector fetches.
pub(super) const DEPTH_SRV_SWIZZLE: u32 = 0x0100_0002; // red, zero, zero, one

pub(super) fn depth_srv_format(fmt: MTLPixelFormat) -> Option<u32> {
    match fmt {
        MTLPixelFormat::Depth16Unorm => Some(56), // R16_UNORM
        MTLPixelFormat::Depth32Float => Some(41), // R32_FLOAT
        _ => None,
    }
}

// The packed format stays packed. An ordinary read and a comparison can
// share this depth view while a sibling X32_Stencil8 view reads stencil.
pub(super) fn mapped_depth_format(fmt: MTLPixelFormat, ty: MTLTextureType) -> Option<u32> {
    use MTLTextureType as T;
    match (fmt, ty) {
        (MTLPixelFormat::Depth32Float_Stencil8, T::Type2D | T::Type2DArray) => Some(21),
        (_, T::Type2D) => depth_srv_format(fmt),
        _ => None,
    }
}

pub(super) fn single_depth_srv(
    fmt: MTLPixelFormat, ty: MTLTextureType, dxgi: u32, dimension: u32, mapping: u32,
) -> bool {
    matches!((dimension, ty), (4, MTLTextureType::Type2D) | (5, MTLTextureType::Type2DArray))
        && mapping == DEFAULT_MAPPING && mapped_depth_format(fmt, ty) == Some(dxgi)
}

fn mip_range(r: &Resource, most_detailed: u32, levels: u32) -> (u32, u32) {
    let total = r.desc.mip_levels();
    let first = most_detailed.min(total.saturating_sub(1));
    let n = if levels == u32::MAX || levels == 0 { total - first } else { levels.min(total - first) };
    (first, n)
}

/// Only the strict native layout owns this word. Replay reconstructs it
/// from the checked physical view and restores the original MSC slot.
pub(super) fn packed_metadata(
    fmt: MTLPixelFormat,
    ty: MTLTextureType,
    swizzle: u32,
    native: bool,
) -> u64 {
    use dxil_metal::native_dxil::packed_filter;
    use MTLTextureType as T;
    if !native
        || !matches!(
            ty,
            T::Type2D | T::Type2DArray | T::Type3D | T::TypeCube | T::TypeCubeArray
        )
    {
        return 0;
    }
    let dxgi = match fmt {
        MTLPixelFormat::R16Float => 54,
        MTLPixelFormat::RG16Float => 34,
        MTLPixelFormat::RGBA16Float => 10,
        MTLPixelFormat::RGB9E5Float => 67,
        MTLPixelFormat::BC6H_RGBUfloat => 95,
        MTLPixelFormat::BC6H_RGBFloat => 96,
        MTLPixelFormat::RG11B10Float => 26,
        _ => return 0,
    };
    if dxgi != 26 {
        // The selector range was checked when constructing the Metal
        // view. A missing marker cannot authorize weighted filtering.
        return packed_filter::half_image(dxgi, swizzle.to_le_bytes()).unwrap_or(0) << 32;
    }
    match ty {
        T::TypeCube | T::TypeCubeArray => packed_filter::PACKED << 32,
        T::Type2D | T::Type2DArray | T::Type3D => {
            // Apply the same channel defaults and mapping as the physical
            // view to both possible RGB border colors. Missing A is one.
            let (mut black, mut white) = (0, 0);
            for (i, channel) in swizzle.to_le_bytes().into_iter().enumerate() {
                black |= u8::from(matches!(channel, 1 | 5)) << i;
                white |= u8::from(channel != 0) << i;
            }
            packed_filter::mapped_image(black, white) << 32
        }
        _ => 0,
    }
}

fn srv_texture(
    id: Option<u64>,
    min_lod: f32,
    fmt: MTLPixelFormat,
    ty: MTLTextureType,
    swizzle: u32,
) -> Result<Entry, String> {
    let mut slot =
        DescriptorTableEntry::texture(id.ok_or("texture view creation failed")?, min_lod, 0);
    slot.metadata |= packed_metadata(fmt, ty, swizzle, super::native::native_sampler_layout());
    Ok(slot.to_bytes())
}

fn texture_entry(id: Option<u64>, min_lod: f32) -> Result<Entry, String> {
    let id = id.ok_or("texture view creation failed")?;
    Ok(DescriptorTableEntry::texture(id, min_lod, 0).to_bytes())
}

/// The BC6H allocation supports both float interpretations. Conversely,
/// equal byte sizes cannot authorize a shared-exponent view. Apply the
/// same D3D family check to live SRVs and relocated physical views.
pub(super) fn decoded_rgb_cast(resource: u32, view: u32) -> Option<bool> {
    use crate::format_ext::{view_cast_ok, ViewKind};
    (matches!(resource, 67 | 94..=96) || matches!(view, 67 | 94..=96))
        .then(|| view_cast_ok(resource, view, ViewKind::Srv))
}

/// Resolve an explicit D3D view against the allocation. A one-row D3D 2D
/// resource is still a different dimension. Both shader producers require
/// a 2D Metal view for a D3D 1D resource.
pub(super) fn texture_view_shape(
    r: &Resource,
    ty: MTLTextureType,
    mips: (u32, u32),
    mut slices: (u32, u32),
) -> Result<(MTLTextureType, (u32, u32)), String> {
    use MTLTextureType as T;
    let line = matches!(ty, T::Type1D | T::Type1DArray);
    if line != (r.desc.Dimension == crate::types::dim::TEXTURE1D) {
        return Err("1D view and resource dimensions disagree".into());
    }
    if (ty == T::Type3D) != (r.desc.Dimension == crate::types::dim::TEXTURE3D) {
        return Err("3D view and resource dimensions disagree".into());
    }
    if !line {
        return Ok((ty, slices));
    }
    let count = r.desc.array_size();
    if slices.1 == u32::MAX {
        slices.1 = count.saturating_sub(slices.0);
    }
    let fits = |(first, n): (u32, u32), limit| n > 0 && first.checked_add(n).is_some_and(|end| end <= limit);
    if !fits(mips, r.desc.mip_levels()) || !fits(slices, count) || (ty == T::Type1D && count != 1) {
        return Err("invalid 1D mip or slice range".into());
    }
    let t = r.texture().ok_or("missing 1D backing")?;
    if t.height() != 1 || !matches!(t.textureType(), T::Type2D | T::Type2DArray) {
        return Err("1D view requires height-one Metal 2D storage".into());
    }
    Ok((if ty == T::Type1D { T::Type2D } else { T::Type2DArray }, slices))
}

/// Compute a validated raw or structured buffer view `(byte_offset, metadata_size)` inside
/// `buf_len`, or `None` when the view is empty / starts past the end of the buffer.
fn plan_raw_or_structured_buffer_view(buf_len: u64, elem: u64, first: u64, num: u32) -> Option<(u64, u64)> {
    if elem == 0 || num == 0 {
        return None;
    }
    let off = first.checked_mul(elem)?;
    if off >= buf_len {
        return None;
    }
    let avail = buf_len - off;
    let req = (num as u64).checked_mul(elem).unwrap_or(u64::MAX);
    let size = req.min(avail);
    if size == 0 {
        return None;
    }
    // `IRDescriptorTableEntry.metadata` carries byte size in its low 32 bits; saturate at
    // `u32::MAX` so >= 4 GiB views never wrap around to 0 bytes.
    Some((off, size.min(u32::MAX as u64)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypedBufferPlan {
    Empty,
    Native {
        format: MTLPixelFormat,
        offset: u64,
        aligned_offset: u64,
        prefix: u32,
        elements: u64,
        metadata_size: u64,
    },
    Software { offset: u64, size: u32 },
}

/// Enable 8-bit element-prefix rounding for unaligned native-format typed
/// buffers only when running a native-only `compat` shader profile. MSC 4.0.1
/// ignores the descriptor prefix on ordinary typed buffers, and `Profile::Strict`
/// keeps unaligned views on the software helper.
fn allow_typed_buffer_prefix() -> bool {
    static FLAG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FLAG.get_or_init(|| {
        super::m41::auto_compat_enabled()
            && dxil_metal::CompilerPolicy::from_env()
                .is_ok_and(|p| p == dxil_metal::CompilerPolicy::Native)
    })
}

#[cfg(test)]
fn plan_typed_buffer_view(
    buf_len: u64,
    bpe: u64,
    first: u64,
    num: u32,
    native: Option<(MTLPixelFormat, u64)>,
) -> Result<TypedBufferPlan, String> {
    plan_typed_buffer_view_with(buf_len, bpe, first, num, native, false)
}

/// Both representations see the same complete texels. When `allow_prefix` is
/// false, rounding down is avoided because MSC 4.0.1 uses the texture origin
/// and width directly even with an element bias in the descriptor. When
/// `allow_prefix` is true (native-only compat), `pf_tb` indexes `index + prefix`
/// and subtracts `prefix` from width while `gpu_va` stays at the exact offset.
fn plan_typed_buffer_view_with(
    buf_len: u64,
    bpe: u64,
    first: u64,
    num: u32,
    native: Option<(MTLPixelFormat, u64)>,
    allow_prefix: bool,
) -> Result<TypedBufferPlan, String> {
    if bpe == 0 {
        return Err("zero-sized typed buffer element".into());
    }
    let Some(offset) = first.checked_mul(bpe) else {
        return Ok(TypedBufferPlan::Empty);
    };
    let elements = u64::from(num).min(buf_len.saturating_sub(offset) / bpe);
    if elements == 0 {
        return Ok(TypedBufferPlan::Empty);
    }
    let bytes = elements * bpe;
    if let Some((format, alignment)) = native {
        let align = alignment.max(1);
        if offset.is_multiple_of(align) {
            if elements <= MAX_TEXTURE_BUFFER_WIDTH {
                // The native texture width remains exact at 2^28 RGBA32 elements
                // (4 GiB), even though MSC's auxiliary byte count saturates.
                return Ok(TypedBufferPlan::Native {
                    format,
                    offset,
                    aligned_offset: offset,
                    prefix: 0,
                    elements,
                    metadata_size: bytes.min(u32::MAX as u64),
                });
            }
        } else if allow_prefix && align.is_multiple_of(bpe) {
            let aligned_offset = (offset / align) * align;
            let prefix = (offset - aligned_offset) / bpe;
            if prefix <= u64::from(u8::MAX)
                && elements.checked_add(prefix).is_some_and(|w| w <= MAX_TEXTURE_BUFFER_WIDTH)
            {
                return Ok(TypedBufferPlan::Native {
                    format,
                    offset,
                    aligned_offset,
                    prefix: prefix as u32,
                    elements,
                    metadata_size: bytes.min(u32::MAX as u64),
                });
            }
        }
    }
    // The software helper derives both bounds and GetDimensions from this
    // field. Saturation would silently lose the last complete elements.
    let size = u32::try_from(bytes)
        .map_err(|_| format!("{bytes} bytes exceed the software typed buffer's 32-bit byte count"))?;
    Ok(TypedBufferPlan::Software { offset, size })
}

/// Buffer SRV/UAV (`D3D12_BUFFER_SRV`/`_UAV`): raw (flag 1), structured
/// (stride) or typed (format, native or software). When `counter` is
/// supplied on a structured buffer UAV, its `R32Uint` texture-buffer
/// view is attached in `texture_buffer_view_id` (matching `IRRuntimeCreateAppendBufferView`)
/// so append/consume and `IncrementCounter`/`DecrementCounter` instructions hit the GPU counter.
#[allow(clippy::too_many_arguments)]
fn buffer_entry(
    r: &Resource,
    dxgi: u32,
    mapping: u32,
    first: u64,
    num: u32,
    stride: u32,
    flags: u32,
    writable: bool,
    counter: Option<(&Resource, u64)>,
) -> Result<Encoded, String> {
    let Some(b) = r.buffer() else {
        return Err("buffer view of a non-buffer resource".into());
    };
    let raw = flags & 1 != 0;
    let base = r.gpu_va;
    let len = r.desc.Width.min(b.length() as u64);
    if flags & !1 != 0 {
        return Err(format!("unsupported buffer view flags {flags:#x}"));
    }
    if raw && dxgi != 39 {
        return Err("raw buffer views require R32_TYPELESS".into());
    }
    if !raw && stride != 0 && dxgi != 0 {
        return Err("structured buffer views require UNKNOWN format".into());
    }
    if raw && stride != 0 {
        return Err(format!("raw buffer view cannot have non-zero StructureByteStride ({stride})"));
    }
    if counter.is_some() {
        if !writable {
            return Err("read-only buffer view cannot have a counter resource".into());
        }
        if raw {
            return Err("raw buffer UAV cannot have a counter resource".into());
        }
        if stride == 0 {
            return Err("typed buffer UAV cannot have a counter resource".into());
        }
    }
    if raw || stride != 0 {
        let elem = if raw { 4 } else { stride as u64 };
        let validated_counter = if let Some((cr, coff)) = counter {
            let Some(cb) = cr.buffer() else {
                return Err("UAV counter resource is not a buffer".into());
            };
            if coff % 4 != 0 {
                return Err(format!("UAV counter byte offset {coff} is not 4-byte aligned"));
            }
            let clen = cr.desc.Width.min(cb.length() as u64);
            if coff.checked_add(4).is_none_or(|end| end > clen) {
                return Err(format!("UAV counter offset {coff} + 4 exceeds counter buffer length {clen}"));
            }
            Some((cr, coff))
        } else {
            None
        };
        let Some((off, size)) = plan_raw_or_structured_buffer_view(len, elem, first, num) else {
            return Ok(Encoded::plain(DescriptorTableEntry::NULL.to_bytes()));
        };
        if let Some((cr, coff)) = validated_counter {
            cr.register_ptr();
            let dev = super::device().ok_or("no device")?;
            let align = dev.dev.minimumTextureBufferAlignmentForPixelFormat(MTLPixelFormat::R32Uint).max(16) as u64;
            // The counter ABI explicitly indexes an R32Uint texture with an
            // eight-bit element bias. Ordinary typed loads have no such step.
            let aligned = (coff / align) * align;
            let el_off = (coff - aligned) / 4;
            if !aligned.is_multiple_of(4) || el_off > u64::from(u8::MAX) {
                return Err(format!("cannot encode UAV counter offset {coff} with alignment {align}"));
            }
            let native = match (&r.native, &cr.native) {
                (Some(_), Some(_)) => cr.counter_texture(aligned, 1 + el_off),
                _ => None,
            };
            // Reference shaders retain their existing path even when Metal
            // cannot supply the stronger native proof.
            let tv_id = match native {
                Some((id, _)) => id,
                None => cr.buffer_texture_view_id(MTLPixelFormat::R32Uint, aligned, 1 + el_off, true)
                    .ok_or("UAV counter texture buffer view creation failed")?,
            };
            let v = BufferView {
                gpu_va: base + off,
                size,
                texture_buffer_view_id: tv_id,
                texture_view_offset_in_elements: el_off as u32,
                typed_buffer: false,
            };
            let entry = DescriptorTableEntry::buffer_view(&v);
            let view = super::native::note_counter(r, cr, entry, first, num, stride, coff, native.map(|(_, v)| v));
            return Ok(Encoded { bytes: entry.to_bytes(), view });
        }
        let entry = DescriptorTableEntry::buffer(base + off, dxil_metal::runtime::buffer_metadata(size, 0, false));
        let view = super::native::note_buffer(r, writable, entry, dxgi, first, num, stride, raw, mapping);
        return Ok(Encoded { bytes: entry.to_bytes(), view });
    }
    // Check the guest contract first. A Metal texture format or a software
    // conversion routine alone says nothing about legal Direct3D buffer views.
    use format::support1::{BUFFER, SHADER_LOAD, TYPED_UNORDERED_ACCESS_VIEW};
    let kind = if writable { "UAV" } else { "SRV" };
    let required = BUFFER | if writable { TYPED_UNORDERED_ACCESS_VIEW } else { SHADER_LOAD };
    let fi = format::info(dxgi);
    if format::support(dxgi).0 & required != required {
        return Err(format!("unsupported typed buffer {kind} format {} ({dxgi})", fi.name));
    }
    // Keep the existing zero-as-identity convention for legacy descriptors.
    let mapping = if mapping == 0 { DEFAULT_MAPPING } else { mapping };
    if mapping & !0x1fff != 0 || (0..4).any(|c| ((mapping >> (3 * c)) & 7) > 5) {
        return Err(format!("invalid typed buffer SRV component mapping {mapping:#x}"));
    }
    let dev = super::device().ok_or("no device")?;
    // Metal 4.1 adds read-only RGB32 buffer formats on Apple10 and later.
    let fmt = match dxgi {
        6 => MTLPixelFormat(122), // RGB32Float
        7 => MTLPixelFormat(120), // RGB32Uint
        8 => MTLPixelFormat(121), // RGB32Sint
        _ => fi.mtl,
    };
    let native = is_texture_buffer_format_supported(dev, fmt, writable)
        .then(|| (fmt, dev.dev.minimumTextureBufferAlignmentForPixelFormat(fmt) as u64));
    let plan = plan_typed_buffer_view_with(
        len,
        fi.bytes as u64,
        first,
        num,
        native,
        allow_typed_buffer_prefix(),
    )
        .map_err(|e| format!("typed buffer {kind} {} first={first} num={num}: {e}", fi.name))?;
    if log::log_enabled!(target: "d3d", log::Level::Debug) && num != 0 {
        let available = (len / u64::from(fi.bytes)).saturating_sub(first);
        if u64::from(num) > available {
            log::debug!(
                target: "d3d",
                "typed buffer {kind} {} first={first} num={num} exceeds {len} bytes, using {available} whole elements",
                fi.name,
            );
        }
    }
    let entry = match plan {
        TypedBufferPlan::Empty => return Ok(Encoded::plain(DescriptorTableEntry::NULL.to_bytes())),
        TypedBufferPlan::Native { format, offset, aligned_offset, prefix, elements, metadata_size } => {
            let swz = if writable { SWIZZLE_IDENTITY } else { swizzle(mapping, dxgi) };
            let id = r
                .buffer_texture_view_id_swizzled(
                    format,
                    aligned_offset,
                    elements + u64::from(prefix),
                    writable,
                    swz,
                )
                .ok_or_else(|| {
                    format!("native typed buffer {kind} {} first={first} elements={elements} creation failed", fi.name)
                })?;
            let metadata = if writable && matches!(dxgi, 42 | 43) {
                dxil_metal::runtime::buffer_metadata_word_uav_with_prefix(metadata_size, dxgi == 43, prefix)
            } else if !writable && mapping & 0xfff != dxil_metal::runtime::DEFAULT_SWIZZLE {
                let (storage, _) = SwTypedFormat::from_dxgi(dxgi)
                    .ok_or_else(|| format!("no mapped typed buffer encoding for {}", fi.name))?;
                dxil_metal::runtime::buffer_metadata_mapped_with_prefix(metadata_size, storage, prefix)
            } else {
                dxil_metal::runtime::buffer_metadata(metadata_size, prefix, true)
            };
            DescriptorTableEntry { gpu_va: base + offset, texture_view_id: id, metadata }
        }
        TypedBufferPlan::Software { offset, size } => {
            let (sw_fmt, _) = SwTypedFormat::from_dxgi(dxgi)
                .ok_or_else(|| format!("no software typed buffer {kind} encoding for {}", fi.name))?;
            let swz = mapping & 0xfff;
            note_sw_typed_view(sw_fmt, writable, swz != dxil_metal::runtime::DEFAULT_SWIZZLE);
            log::debug!(
                target: "d3d",
                "software typed buffer {kind} {} first={first} num={num} offset={offset} bytes={size}",
                fi.name,
            );
            DescriptorTableEntry {
                gpu_va: base + offset,
                texture_view_id: 0,
                metadata: buffer_metadata_sw(size.into(), sw_fmt, swz),
            }
        }
    };
    r.note_view_kind(super::resource::HK_TYPED_BUF);
    let view = super::native::note_buffer(r, writable, entry, dxgi, first, num, stride, raw, mapping);
    Ok(Encoded { bytes: entry.to_bytes(), view })
}

fn u32s(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap())
}
fn f32s(d: &[u8], i: usize) -> f32 {
    f32::from_bits(u32s(d, i))
}
fn u64at(d: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(d[off..off + 8].try_into().unwrap())
}

/// `CreateShaderResourceView(resource, desc)`; `desc` = the 40-byte
/// `D3D12_SHADER_RESOURCE_VIEW_DESC` or `None` (whole resource).
pub fn srv_entry(r: Option<&Resource>, desc: Option<&[u8; 40]>) -> Result<Entry, String> {
    encode_srv(r, desc).map(|e| e.bytes)
}

pub(super) fn encode_srv(r: Option<&Resource>, desc: Option<&[u8; 40]>) -> Result<Encoded, String> {
    let e = make_srv_entry(r, desc)?;
    #[cfg(target_os = "macos")]
    if super::dispatch_snapshot::armed() {
        if let Some(r) = r {
            super::dispatch_snapshot::record_descriptor(r, false, e.bytes, desc);
        }
    }
    Ok(e)
}

fn make_srv_entry(r: Option<&Resource>, desc: Option<&[u8; 40]>) -> Result<Encoded, String> {
    let Some(r) = r else {
        // NULL resource: null descriptor (acceleration structures excepted).
        if let Some(d) = desc {
            if u32s(d, 1) == 11 {
                return Ok(Encoded::plain(DescriptorTableEntry::buffer(u64at(d, 16), 0).to_bytes()));
            }
        }
        return Ok(Encoded::plain(DescriptorTableEntry::NULL.to_bytes()));
    };
    r.register_ptr();
    let Some(d) = desc else {
        if r.desc.is_buffer() {
            return Err("SRV of a buffer without a desc".into());
        }
        if r.desc.Format == 94 {
            return Err("BC6H_TYPELESS requires a typed SRV".into());
        }
        let t = r.texture().ok_or("no texture")?;
        let fmt = r.mtl_format;
        let ty = t.textureType();
        let view = r.texture_view_id(fmt, ty, (0, r.desc.mip_levels()), (0, r.desc.array_size()));
        let bytes = srv_texture(view, 0.0, fmt, ty, SWIZZLE_IDENTITY)?;
        let view = super::native::note_texture(
            r, None, false, bytes, ty, fmt, (0, r.desc.mip_levels()), (0, r.desc.array_size()), SWIZZLE_IDENTITY,
        );
        return Ok(Encoded { bytes, view });
    };
    let dxgi = u32s(d, 0);
    let dimension = u32s(d, 1);
    let mapping = u32s(d, 2);
    let u = &d[16..];
    if dimension == 1 {
        return buffer_entry(r, dxgi, mapping, u64at(u, 0), u32s(u, 2), u32s(u, 3), u32s(u, 4), false, None);
    }
    let texture = r.texture().ok_or_else(|| format!("texture SRV (dimension {dimension}) of a buffer"))?;
    let fmt = format::view_format(dxgi, r.mtl_format);
    if let Some(ok) = decoded_rgb_cast(r.desc.Format, dxgi) {
        if !ok || (texture.pixelFormat() != fmt && !texture.usage().contains(MTLTextureUsage::PixelFormatView)) {
            return Err("unsupported BC6H or RGB9E5 texture view cast".into());
        }
    }
    let swz = if mapping == DEFAULT_MAPPING && !matches!(dxgi, 47 | 22 | 88 | 93) { SWIZZLE_IDENTITY } else { swizzle(mapping, dxgi) };
    use MTLTextureType as T;
    let (ty, mips, slices, min_lod) = match dimension {
        2 => (T::Type1D, mip_range(r, u32s(u, 0), u32s(u, 1)), (0, 1), f32s(u, 2)),
        3 => (T::Type1DArray, mip_range(r, u32s(u, 0), u32s(u, 1)), (u32s(u, 2), u32s(u, 3)), f32s(u, 4)),
        4 => (T::Type2D, mip_range(r, u32s(u, 0), u32s(u, 1)), (0, 1), f32s(u, 3)),
        5 => (T::Type2DArray, mip_range(r, u32s(u, 0), u32s(u, 1)), (u32s(u, 2), u32s(u, 3)), f32s(u, 5)),
        6 => (T::Type2DMultisample, (0, 1), (0, 1), 0.0),
        7 => (T::Type2DMultisampleArray, (0, 1), (u32s(u, 0), u32s(u, 1)), 0.0),
        8 => (T::Type3D, mip_range(r, u32s(u, 0), u32s(u, 1)), (0, 1), f32s(u, 2)),
        9 => (T::TypeCube, mip_range(r, u32s(u, 0), u32s(u, 1)), (0, 6), f32s(u, 2)),
        10 => {
            let faces = u32s(u, 3).checked_mul(6).ok_or("cube array face count overflow")?;
            (T::TypeCubeArray, mip_range(r, u32s(u, 0), u32s(u, 1)), (u32s(u, 2), faces), f32s(u, 4))
        }
        _ => return Err(format!("SRV view dimension {dimension}")),
    };
    if matches!(ty, T::Type1D | T::Type1DArray)
        && (u32s(u, 0) != mips.0 || ![u32::MAX, mips.1].contains(&u32s(u, 1)))
    {
        return Err("invalid 1D SRV mip range".into());
    }
    let (physical, slices) = texture_view_shape(r, ty, mips, slices)?;
    // Metal validates the physical slice interval before queue admission.
    let packed_depth = r.mtl_format == MTLPixelFormat::Depth32Float_Stencil8;
    let cube = matches!(ty, T::TypeCube | T::TypeCubeArray);
    if r.native.is_some() && (ty == T::Type2DArray || cube || packed_depth)
        && (slices.1 == 0 || slices.0.checked_add(slices.1).is_none_or(|end| end > r.desc.array_size()))
    {
        return Err("invalid array SRV slice range".into());
    }
    if r.native.is_some() && cube {
        let size = |n: u64| (n >> mips.0).max(1);
        if r.desc.SampleCount > 1 || size(r.desc.Width) != size(u64::from(r.desc.Height)) {
            return Err("cube SRV requires square, single-sample faces".into());
        }
    }
    // Reject invalid physical requests before Metal creates a view. The
    // queue checks the exact D3D format, plane and mip range at submission.
    if r.native.is_some() && packed_depth {
        if !matches!(fmt, MTLPixelFormat::Depth32Float_Stencil8 | MTLPixelFormat::X32_Stencil8) {
            return Err("invalid packed depth/stencil SRV format".into());
        }
        let ms = matches!(ty, T::Type2DMultisample | T::Type2DMultisampleArray);
        if ms != (r.desc.SampleCount > 1) {
            return Err("depth/stencil SRV sample count mismatch".into());
        }
    }
    r.note_view_kind(super::resource::view_tex_handle_kind_mask(dxgi, r.desc.Format, ty));
    let swz = if r.native.is_some() && single_depth_srv(fmt, physical, dxgi, dimension, mapping) {
        DEPTH_SRV_SWIZZLE
    } else {
        swz
    };
    // Single-slice 2D views of an array texture keep their slice.
    let view = r.texture_view_id_swizzled_min_lod(fmt, physical, mips, slices, swz, min_lod);
    let bytes = srv_texture(view, min_lod, fmt, physical, swz)?;
    let view = super::native::note_texture(r, Some(d), false, bytes, physical, fmt, mips, slices, swz);
    Ok(Encoded { bytes, view })
}

/// `CreateUnorderedAccessView(resource, counter, desc)`; `desc` = the
/// 40-byte `D3D12_UNORDERED_ACCESS_VIEW_DESC` or `None`.
pub fn uav_entry(r: Option<&Resource>, desc: Option<&[u8; 40]>) -> Result<Entry, String> {
    uav_entry_with_counter(r, None, desc)
}

/// [`uav_entry`] with an optional `(counter_buffer, counter_byte_offset)` for
/// append/consume and structured-counter UAVs.
pub fn uav_entry_with_counter(
    r: Option<&Resource>,
    counter: Option<(&Resource, u64)>,
    desc: Option<&[u8; 40]>,
) -> Result<Entry, String> {
    encode_uav(r, counter, desc).map(|e| e.bytes)
}

pub(super) fn encode_uav(
    r: Option<&Resource>,
    counter: Option<(&Resource, u64)>,
    desc: Option<&[u8; 40]>,
) -> Result<Encoded, String> {
    let e = make_uav_entry(r, counter, desc)?;
    #[cfg(target_os = "macos")]
    if super::dispatch_snapshot::armed() {
        if let Some(r) = r {
            super::dispatch_snapshot::record_descriptor(r, true, e.bytes, desc);
        }
    }
    Ok(e)
}

fn make_uav_entry(
    r: Option<&Resource>,
    counter: Option<(&Resource, u64)>,
    desc: Option<&[u8; 40]>,
) -> Result<Encoded, String> {
    let Some(r) = r else {
        if counter.is_some() {
            return Err("UAV counter requires a structured buffer resource".into());
        }
        return Ok(Encoded::plain(DescriptorTableEntry::NULL.to_bytes()));
    };
    r.register_ptr();
    let Some(d) = desc else {
        if counter.is_some() {
            return Err("UAV counter requires a structured buffer UAV desc".into());
        }
        if r.desc.is_buffer() {
            return Err("UAV of a buffer without a desc".into());
        }
        let t = r.texture().ok_or("no texture")?;
        let view = r.texture_view_id(r.mtl_format, t.textureType(), (0, 1), (0, r.desc.array_size()));
        let bytes = texture_entry(view, 0.0)?;
        let view = super::native::note_texture(
            r, None, true, bytes, t.textureType(), r.mtl_format, (0, 1), (0, r.desc.array_size()), SWIZZLE_IDENTITY,
        );
        return Ok(Encoded { bytes, view });
    };
    let dxgi = u32s(d, 0);
    let dimension = u32s(d, 1);
    let u = &d[8..];
    if dimension == 1 {
        // FirstElement, NumElements, StructureByteStride, CounterOffset, Flags
        let desc_off = u64at(u, 16);
        if counter.is_none() && desc_off != 0 {
            return Err("nonzero CounterOffsetInBytes requires a counter resource".into());
        }
        let counter_arg =
            counter.map(|(cr, explicit_off)| (cr, if explicit_off != 0 { explicit_off } else { desc_off }));
        return buffer_entry(
            r,
            dxgi,
            DEFAULT_MAPPING,
            u64at(u, 0),
            u32s(u, 2),
            u32s(u, 3),
            u32s(u, 6),
            true,
            counter_arg,
        );
    }
    if counter.is_some() {
        return Err(format!("UAV counter is only valid for structured buffer UAVs (dimension {dimension})"));
    }
    if r.texture().is_none() {
        return Err(format!("texture UAV (dimension {dimension}) of a buffer"));
    }
    let fmt = format::view_format(dxgi, r.mtl_format);
    use MTLTextureType as T;
    let (ty, mip, slices) = match dimension {
        2 => (T::Type1D, u32s(u, 0), (0, 1)),
        3 => (T::Type1DArray, u32s(u, 0), (u32s(u, 1), u32s(u, 2))),
        4 => (T::Type2D, u32s(u, 0), (0, 1)),
        5 => (T::Type2DArray, u32s(u, 0), (u32s(u, 1), u32s(u, 2))),
        6 => (T::Type2DMultisample, 0, (0, 1)),
        7 => (T::Type2DMultisampleArray, 0, (u32s(u, 0), u32s(u, 1))),
        // Metal views cannot select a W range of a 3D texture: whole mip.
        8 => (T::Type3D, u32s(u, 0), (0, 1)),
        _ => return Err(format!("UAV view dimension {dimension}")),
    };
    // Metal API validation can abort while creating an out-of-range view,
    // before native submission gets a chance to reject the descriptor.
    if matches!(ty, T::Type2D | T::Type2DArray | T::Type3D) && mip >= r.desc.mip_levels() {
        return Err("texture UAV mip is outside the resource".into());
    }
    if ty == T::Type2DArray
        && (slices.1 == 0 || slices.0.checked_add(slices.1).is_none_or(|end| end > r.desc.array_size()))
    {
        return Err("texture UAV slice range is empty or outside the resource".into());
    }
    let (physical, slices) = texture_view_shape(r, ty, (mip, 1), slices)?;
    r.note_view_kind(super::resource::view_tex_handle_kind_mask(dxgi, r.desc.Format, ty));
    let view = r.texture_view_id(fmt, physical, (mip, 1), slices);
    let bytes = texture_entry(view, 0.0)?;
    let view = super::native::note_texture(r, Some(d), true, bytes, physical, fmt, (mip, 1), slices, SWIZZLE_IDENTITY);
    Ok(Encoded { bytes, view })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swizzles() {
        assert_eq!(swizzle(DEFAULT_MAPPING, 28), SWIZZLE_IDENTITY);
        // B8G8R8X8: alpha forced to one.
        assert_eq!(swizzle(DEFAULT_MAPPING, 88), 0x0104_0302);
        // Stencil SRV (X24_TYPELESS_G8_UINT) reads stencil from G.
        assert_eq!(swizzle(DEFAULT_MAPPING, 47), 0x0000_0200);
        assert_eq!(swizzle(DEFAULT_MAPPING, 22), 0x0100_0200);
        // A, G, forced zero, forced one.
        assert_eq!(swizzle(0x1000 | 3 | (1 << 3) | (4 << 6) | (5 << 9), 22), 0x0100_0201);
        // FORCE_VALUE_1 in all channels: 5 | 5<<3 | 5<<6 | 5<<9.
        assert_eq!(swizzle(0x0B6D, 28), 0x0101_0101);
    }

    #[test]
    fn compare_functions() {
        assert_eq!(compare_function(1), MTLCompareFunction::Never);
        assert_eq!(compare_function(4), MTLCompareFunction::LessEqual);
        assert_eq!(compare_function(8), MTLCompareFunction::Always);
    }

    #[test]
    fn acceleration_structure_srv() {
        let mut d = [0u8; 40];
        d[4..8].copy_from_slice(&11u32.to_le_bytes()); // D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE
        d[8..12].copy_from_slice(&DEFAULT_MAPPING.to_le_bytes());
        d[16..24].copy_from_slice(&0x1234_5600u64.to_le_bytes());
        let e = srv_entry(None, Some(&d)).unwrap();
        assert_eq!(u64::from_le_bytes(e[0..8].try_into().unwrap()), 0x1234_5600);
        assert_eq!(&e[8..24], &[0u8; 16]);
    }

    #[test]
    fn structured_uav_with_counter_encodes_buffer_view() {
        if super::super::device().is_none() {
            return;
        }
        use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
        let bdesc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 256,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
        let data = Resource::new_committed_default(&bdesc, &hp, "uav data").unwrap();
        let ctr = Resource::new_committed_default(&bdesc, &hp, "uav counter").unwrap();
        let mut desc = [0u8; 40];
        desc[4..8].copy_from_slice(&1u32.to_le_bytes()); // BUFFER
        desc[8..16].copy_from_slice(&0u64.to_le_bytes()); // FirstElement
        desc[16..20].copy_from_slice(&16u32.to_le_bytes()); // NumElements
        desc[20..24].copy_from_slice(&16u32.to_le_bytes()); // StructureByteStride
        let e = uav_entry_with_counter(Some(&data), Some((&ctr, 0)), Some(&desc)).unwrap();
        let gpu_va = u64::from_le_bytes(e[0..8].try_into().unwrap());
        let tex_id = u64::from_le_bytes(e[8..16].try_into().unwrap());
        let meta = u64::from_le_bytes(e[16..24].try_into().unwrap());
        assert_eq!(gpu_va, data.gpu_va);
        assert_ne!(tex_id, 0, "counter texture buffer view resource ID must be populated");
        assert_eq!(meta & 0xffff_ffff, 256);
        assert_eq!(meta >> 63, 0, "structured buffer with counter must NOT set typed_buffer bit");

        // Non-zero CounterOffsetInBytes from desc (both 4096-byte aligned and 12-byte unaligned).
        let big_desc = ResourceDesc { Width: 8192, ..bdesc };
        let big_ctr = Resource::new_committed_default(&big_desc, &hp, "uav counter 8k").unwrap();
        let mut desc_4k = desc;
        desc_4k[24..32].copy_from_slice(&4096u64.to_le_bytes()); // CounterOffsetInBytes = 4096
        let e4k = uav_entry_with_counter(Some(&data), Some((&big_ctr, 0)), Some(&desc_4k)).unwrap();
        let tid_4k = u64::from_le_bytes(e4k[8..16].try_into().unwrap());
        let meta_4k = u64::from_le_bytes(e4k[16..24].try_into().unwrap());
        assert_ne!(tid_4k, 0);
        assert_eq!((meta_4k >> 32) & 0xff, 0, "4096-byte offset is 16-byte aligned -> el_off == 0");
        assert_eq!(meta_4k >> 63, 0);

        let mut desc_12 = desc;
        desc_12[24..32].copy_from_slice(&12u64.to_le_bytes()); // CounterOffsetInBytes = 12
        let e12 = uav_entry_with_counter(Some(&data), Some((&big_ctr, 0)), Some(&desc_12)).unwrap();
        let tid_12 = u64::from_le_bytes(e12[8..16].try_into().unwrap());
        let meta_12 = u64::from_le_bytes(e12[16..24].try_into().unwrap());
        assert_ne!(tid_12, 0);
        assert_eq!((meta_12 >> 32) & 0xff, 3, "12-byte offset -> el_off == 3 within 16-byte aligned view");
        assert_eq!(meta_12 >> 63, 0);

        // Same-buffer embedded counter (pCounterResource == pResource at offset 4096).
        let combined = Resource::new_committed_default(&big_desc, &hp, "uav combined").unwrap();
        let esame = uav_entry_with_counter(Some(&combined), Some((&combined, 0)), Some(&desc_4k)).unwrap();
        assert_eq!(u64::from_le_bytes(esame[0..8].try_into().unwrap()), combined.gpu_va);
        assert_ne!(u64::from_le_bytes(esame[8..16].try_into().unwrap()), 0);
        assert_eq!(u64::from_le_bytes(esame[16..24].try_into().unwrap()) >> 63, 0);

        // Counter buffer texture-view ID must be registered in ResourceRegistry for barrier tracking.
        let big_ctr_key = &big_ctr as *const Resource as usize;
        assert_eq!(
            super::super::resource::with_resource_registry(|reg| reg.lookup_texture_id(tid_4k)),
            Some(big_ctr_key)
        );
        assert_eq!(
            super::super::resource::with_resource_registry(|reg| reg.lookup_texture_id(tid_12)),
            Some(big_ctr_key)
        );

        // Validation: reject invalid counter combinations honestly.
        let tdesc = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 28,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let tex = Resource::new_committed_default(&tdesc, &hp, "uav tex").unwrap();
        // Null resource with counter.
        assert!(uav_entry_with_counter(None, Some((&ctr, 0)), Some(&desc)).is_err());
        // Null desc with counter.
        assert!(uav_entry_with_counter(Some(&tex), Some((&ctr, 0)), None).is_err());
        // Texture UAV with counter.
        let mut tex_uav_desc = [0u8; 40];
        tex_uav_desc[0..4].copy_from_slice(&28u32.to_le_bytes());
        tex_uav_desc[4..8].copy_from_slice(&4u32.to_le_bytes()); // TEXTURE2D
        assert!(uav_entry_with_counter(Some(&tex), Some((&ctr, 0)), Some(&tex_uav_desc)).is_err());
        // Raw buffer UAV with counter.
        let mut raw_desc = [0u8; 40];
        raw_desc[0..4].copy_from_slice(&39u32.to_le_bytes()); // R32_TYPELESS
        raw_desc[4..8].copy_from_slice(&1u32.to_le_bytes()); // BUFFER
        raw_desc[16..20].copy_from_slice(&16u32.to_le_bytes()); // NumElements
        raw_desc[32..36].copy_from_slice(&1u32.to_le_bytes()); // RAW flag
        assert!(uav_entry_with_counter(Some(&data), Some((&ctr, 0)), Some(&raw_desc)).is_err());
        // Typed buffer UAV with counter.
        let mut typed_desc = [0u8; 40];
        typed_desc[0..4].copy_from_slice(&42u32.to_le_bytes()); // R32_UINT
        typed_desc[4..8].copy_from_slice(&1u32.to_le_bytes()); // BUFFER
        typed_desc[16..20].copy_from_slice(&16u32.to_le_bytes()); // NumElements
        assert!(uav_entry_with_counter(Some(&data), Some((&ctr, 0)), Some(&typed_desc)).is_err());
        // Non-buffer counter resource.
        assert!(uav_entry_with_counter(Some(&data), Some((&tex, 0)), Some(&desc)).is_err());
        // Unaligned counter offset (not a multiple of 4).
        let mut unaligned_desc = desc;
        unaligned_desc[24..32].copy_from_slice(&2u64.to_le_bytes());
        assert!(uav_entry_with_counter(Some(&data), Some((&ctr, 0)), Some(&unaligned_desc)).is_err());
        // Out-of-bounds counter offset.
        let mut oob_desc = desc;
        oob_desc[24..32].copy_from_slice(&256u64.to_le_bytes());
        assert!(uav_entry_with_counter(Some(&data), Some((&ctr, 0)), Some(&oob_desc)).is_err());
    }

    /// End-to-end Metal 4 GPU compute test verifying `uav_entry_with_counter`'s
    /// `IRDescriptorTableEntry` layout: a shader unpacks both the structured buffer VA
    /// and the `R32Uint` counter texture-buffer view + `textureViewOffsetInElements`
    /// (tested at `CounterOffsetInBytes = 4096` and non-16-byte-aligned `12`),
    /// increments the counter, writes an element into the structured buffer, and
    /// confirms exact GPU readback under `MTL_DEBUG_LAYER=1`.
    #[test]
    fn structured_uav_counter_view_gpu_roundtrip() {
        let Some(d) = super::super::device() else { return };
        use crate::metal::descriptor::{heap_kind, DescriptorHeap};
        use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
        use objc2::runtime::ProtocolObject;

        let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
        let data = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 256,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            &hp,
            "uav_ctr_gpu_data",
        )
        .unwrap();
        let ctr = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 8192,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            &hp,
            "uav_ctr_gpu_ctr",
        )
        .unwrap();

        // Seed initial counter values: 5 at offset 4096 and 9 at offset 12.
        let ctr_buf = ctr.buffer().unwrap();
        let data_buf = data.buffer().unwrap();
        unsafe {
            std::ptr::write_bytes(data_buf.contents().as_ptr() as *mut u8, 0, 256);
            std::ptr::write_bytes(ctr_buf.contents().as_ptr() as *mut u8, 0, 8192);
            *(ctr_buf.contents().as_ptr().cast::<u8>().add(4096) as *mut u32) = 5;
            *(ctr_buf.contents().as_ptr().cast::<u8>().add(12) as *mut u32) = 9;
        }

        let make_desc = |counter_off: u64| {
            let mut desc = [0u8; 40];
            desc[4..8].copy_from_slice(&1u32.to_le_bytes()); // BUFFER
            desc[8..16].copy_from_slice(&0u64.to_le_bytes()); // FirstElement
            desc[16..20].copy_from_slice(&64u32.to_le_bytes()); // NumElements
            desc[20..24].copy_from_slice(&4u32.to_le_bytes()); // StructureByteStride = 4
            desc[24..32].copy_from_slice(&counter_off.to_le_bytes()); // CounterOffsetInBytes
            desc
        };
        let e0 = uav_entry_with_counter(Some(&data), Some((&ctr, 0)), Some(&make_desc(4096))).unwrap();
        let e1 = uav_entry_with_counter(Some(&data), Some((&ctr, 0)), Some(&make_desc(12))).unwrap();

        let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 4, true, "uav_ctr_gpu_heap").unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(e0.as_ptr(), heap.cpu_base as *mut u8, 24);
            std::ptr::copy_nonoverlapping(e1.as_ptr(), (heap.cpu_base + 24) as *mut u8, 24);
        }

        let msl = r#"
#include <metal_stdlib>
using namespace metal;
struct IRDescEntry {
    device uint* data;
    texture_buffer<uint, access::read_write> counter;
    ulong meta;
};
kernel void test_uav_counter(device IRDescEntry* table [[buffer(0)]], uint tid [[thread_position_in_grid]]) {
    if (tid >= 2u) return;
    uint el_off = uint((table[tid].meta >> 32ul) & 0xfful);
    uint old_val = table[tid].counter.read(el_off).x;
    table[tid].counter.write(uint4(old_val + 1u, 0u, 0u, 0u), el_off);
    table[tid].data[old_val] = 0x1000u + tid * 0x100u + old_val;
}
"#;
        let lib = super::super::pipeline::library_from_source("test_uav_counter", msl).unwrap();
        let pso = super::super::pipeline::compute_pipeline_from_function(&lib, "test_uav_counter").unwrap();

        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setMaxBufferBindCount(1);
        let at = d.dev.newArgumentTableWithDescriptor_error(&atd).unwrap();
        let q = d.dev.newMTL4CommandQueue().unwrap();
        d.commit_residency();
        q.addResidencySet(&d.residency);
        let alloc = d.dev.newCommandAllocator().unwrap();
        let cb = d.dev.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&alloc);
        let enc = cb.computeCommandEncoder().unwrap();
        unsafe {
            enc.setComputePipelineState(&pso);
            at.setAddress_atIndex(heap.gpu_base, 0);
            enc.setArgumentTable(Some(&at));
            enc.dispatchThreads_threadsPerThreadgroup(
                MTLSize { width: 2, height: 1, depth: 1 },
                MTLSize { width: 2, height: 1, depth: 1 },
            );
        }
        enc.endEncoding();
        cb.endCommandBuffer();

        let ev = d.dev.newSharedEvent().unwrap();
        let mut cbs = [std::ptr::NonNull::from(&*cb)];
        unsafe { q.commit_count(std::ptr::NonNull::new(cbs.as_mut_ptr()).unwrap(), 1) };
        q.signalEvent_value(ProtocolObject::from_ref(&*ev), 1);
        assert!(ev.waitUntilSignaledValue_timeoutMS(1, 5000));

        let (ctr_4k, ctr_12, d5, d9) = unsafe {
            let cp = ctr_buf.contents().as_ptr().cast::<u8>();
            let dp = data_buf.contents().as_ptr().cast::<u32>();
            (
                *(cp.add(4096) as *const u32),
                *(cp.add(12) as *const u32),
                *dp.add(5),
                *dp.add(9),
            )
        };
        assert_eq!(ctr_4k, 6, "counter at offset 4096 must increment 5 -> 6");
        assert_eq!(ctr_12, 10, "counter at offset 12 (el_off=3) must increment 9 -> 10");
        assert_eq!(d5, 0x1005, "structured element at old counter 5 must be written");
        assert_eq!(d9, 0x1109, "structured element at old counter 9 must be written");
    }

    #[test]
    fn metal41_view_min_lod_creates_hardware_min_lod_view_when_enabled() {
        if super::super::device().is_none() {
            return;
        }
        let _lock = crate::metal::env_test_lock();
        let saved_master = std::env::var_os("PORT_METAL41");
        let saved_sub = std::env::var_os("PORT_METAL41_VIEW_MIN_LOD");

        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};
        let tdesc = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 6,
            Format: 28, // R8G8B8A8_UNORM
            SampleCount: 1,
            ..Default::default()
        };
        let tex_id = |t: &crate::metal::resource::MtlTexture| -> u64 {
            unsafe { std::mem::transmute::<MTLResourceID, u64>(t.gpuResourceID()) }
        };
        let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
        let res = Resource::new_committed_default(&tdesc, &hp, "min_lod test").unwrap();
        let base_id = tex_id(res.texture().unwrap());

        let mut d = [0u8; 40];
        d[0..4].copy_from_slice(&28u32.to_le_bytes()); // R8G8B8A8_UNORM
        d[4..8].copy_from_slice(&4u32.to_le_bytes()); // TEXTURE2D
        d[8..12].copy_from_slice(&DEFAULT_MAPPING.to_le_bytes());
        d[16..20].copy_from_slice(&1u32.to_le_bytes()); // MostDetailedMip = 1
        d[20..24].copy_from_slice(&5u32.to_le_bytes()); // MipLevels = 5
        d[28..32].copy_from_slice(&1.5f32.to_bits().to_le_bytes()); // ResourceMinLODClamp = 1.5

        // Off: no hardware minLOD view override; returns standard mip-range view.
        std::env::set_var("PORT_METAL41", "0");
        std::env::set_var("PORT_METAL41_VIEW_MIN_LOD", "0");
        crate::metal::m41::reset_env_cache();
        let v_off = res
            .texture_view_swizzled_min_lod(
                MTLPixelFormat::RGBA8Unorm,
                MTLTextureType::Type2D,
                (0, 6),
                (0, 1),
                SWIZZLE_IDENTITY,
                2.25,
            )
            .unwrap();
        assert_eq!(tex_id(&v_off), base_id, "disabled minLOD must reuse base texture");

        // On: Metal 4.1 hardware MTLTextureViewDescriptor.minLOD is resource-relative on Apple10+
        // (MostDetailedMip=1 + ResourceMinLODClamp=1.5 -> hardware minLOD = 1.5, NOT 2.5);
        // on Apple9 and earlier falls back cleanly to descriptor-table min_lod_clamp.
        assert_eq!(crate::metal::m41::resolve_view_min_lod((0, 6), 2.25), 2.25);
        assert_eq!(crate::metal::m41::resolve_view_min_lod((1, 5), 1.5), 1.5);
        assert_eq!(crate::metal::m41::resolve_view_min_lod((2, 4), 1.5), 0.0);
        assert_eq!(crate::metal::m41::resolve_view_min_lod((1, 5), 10.0), 6.0);
        assert_eq!(crate::metal::m41::resolve_view_min_lod((0, 6), f32::NAN), 0.0);

        std::env::set_var("PORT_METAL41_VIEW_MIN_LOD", "1");
        crate::metal::m41::reset_env_cache();
        let dev = super::super::device().unwrap();
        let v_on = res
            .texture_view_swizzled_min_lod(
                MTLPixelFormat::RGBA8Unorm,
                MTLTextureType::Type2D,
                (1, 5),
                (0, 1),
                SWIZZLE_IDENTITY,
                1.5,
            )
            .unwrap();
        let e_on = srv_entry(Some(&res), Some(&d)).unwrap();
        let entry_id = u64::from_le_bytes(e_on[8..16].try_into().unwrap());
        let entry_min_lod = f32::from_bits(u32::from_le_bytes(e_on[16..20].try_into().unwrap()));
        assert!((entry_min_lod - 1.5).abs() < 1e-6, "descriptor min_lod_clamp must be 1.5");
        // Native descriptors name a pooled copy. Check the retained source of
        // that exact publication against the requested Metal view.
        let source_id = match &res.native {
            Some(native) => tex_id(&native.published_source(entry_id).expect("published SRV")),
            None => entry_id,
        };
        assert_eq!(source_id, tex_id(&v_on), "SRV entry must reference texture view");
        if dev.supports_texture_view_min_lod() {
            let has_min_lod: objc2::runtime::Bool = unsafe {
                objc2::msg_send![&*v_on, respondsToSelector: objc2::sel!(minLOD)]
            };
            if has_min_lod.as_bool() {
                let hw_min_lod: f32 = unsafe { objc2::msg_send![&*v_on, minLOD] };
                assert!(
                    (hw_min_lod - 1.5).abs() < 1e-4,
                    "expected resource-relative hardware minLOD = 1.5, got {hw_min_lod}"
                );
            }
        }

        match saved_master {
            Some(v) => std::env::set_var("PORT_METAL41", v),
            None => std::env::remove_var("PORT_METAL41"),
        }
        match saved_sub {
            Some(v) => std::env::set_var("PORT_METAL41_VIEW_MIN_LOD", v),
            None => std::env::remove_var("PORT_METAL41_VIEW_MIN_LOD"),
        }
        crate::metal::m41::reset_env_cache();
    }

    #[test]
    fn rgb32_needs_an_exact_whole_texel_start_even_when_hardware_supports_it() {
        let format = MTLPixelFormat(122);
        for align in [16u64, 64, 256] {
            for first in [0u64, 1, 2, 3, 4, 5, 7, 16, 17, 63, 64, 65] {
                let offset = first * 12;
                let expected = if offset.is_multiple_of(align) {
                    TypedBufferPlan::Native {
                        format,
                        offset,
                        aligned_offset: offset,
                        prefix: 0,
                        elements: 2,
                        metadata_size: 24,
                    }
                } else {
                    TypedBufferPlan::Software { offset, size: 24 }
                };
                assert_eq!(
                    plan_typed_buffer_view(1024, 12, first, 2, Some((format, align))).unwrap(),
                    expected,
                    "align={align} first={first}",
                );
                assert_eq!(
                    plan_typed_buffer_view_with(1024, 12, first, 2, Some((format, align)), true).unwrap(),
                    expected,
                    "prefix align={align} first={first}",
                );
            }
        }
    }

    #[test]
    fn plan_typed_buffer_view_handles_limits_overhang_and_empty() {
        use TypedBufferPlan::*;
        let rgba = MTLPixelFormat::RGBA8Unorm;
        let native = Some((rgba, 16));
        let limit = MAX_TEXTURE_BUFFER_WIDTH;
        let mega = 2_145_386_496u64;
        assert_eq!(
            plan_typed_buffer_view((limit + 1) * 4, 4, 0, limit as u32 + 1, native).unwrap(),
            Software { offset: 0, size: (limit as u32 + 1) * 4 },
        );
        assert_eq!(
            plan_typed_buffer_view(mega, 4, 0, (mega / 4) as u32, native).unwrap(),
            Software { offset: 0, size: mega as u32 },
        );
        // Only the visible span determines eligibility. A high start can be
        // native, but rounding it down would expose a preceding element.
        assert_eq!(
            plan_typed_buffer_view(mega, 4, 300_000_000, 1024, native).unwrap(),
            Native {
                format: rgba,
                offset: 1_200_000_000,
                aligned_offset: 1_200_000_000,
                prefix: 0,
                elements: 1024,
                metadata_size: 4096,
            },
        );
        assert_eq!(
            plan_typed_buffer_view(mega, 4, 300_000_001, 1024, native).unwrap(),
            Software { offset: 1_200_000_004, size: 4096 },
        );
        // Native-only compat enables element-prefix rounding for unaligned offsets.
        assert_eq!(
            plan_typed_buffer_view_with(mega, 4, 300_000_001, 1024, native, true).unwrap(),
            Native {
                format: rgba,
                offset: 1_200_000_004,
                aligned_offset: 1_200_000_000,
                prefix: 1,
                elements: 1024,
                metadata_size: 4096,
            },
        );
        assert_eq!(
            plan_typed_buffer_view_with(67, 4, 5, 100, native, true).unwrap(),
            Native {
                format: rgba,
                offset: 20,
                aligned_offset: 16,
                prefix: 1,
                elements: 11,
                metadata_size: 44,
            },
        );
        // Drop partial trailing texels in both representations, including
        // software-only formats. A large overhang alone does not force software.
        assert_eq!(
            plan_typed_buffer_view(67, 4, 4, u32::MAX, native).unwrap(),
            Native {
                format: rgba,
                offset: 16,
                aligned_offset: 16,
                prefix: 0,
                elements: 12,
                metadata_size: 48,
            },
        );
        assert_eq!(plan_typed_buffer_view(67, 4, 5, 100, native).unwrap(), Software { offset: 20, size: 44 });
        assert_eq!(plan_typed_buffer_view(35, 12, 1, 10, None).unwrap(), Software { offset: 12, size: 12 });
        for backing in [native, None] {
            assert_eq!(plan_typed_buffer_view(64, 4, 0, 0, backing).unwrap(), Empty);
            assert_eq!(plan_typed_buffer_view(64, 4, 16, 4, backing).unwrap(), Empty);
            assert_eq!(plan_typed_buffer_view(64, 4, u64::MAX, 4, backing).unwrap(), Empty);
            assert_eq!(plan_typed_buffer_view(6, 4, 1, 4, backing).unwrap(), Empty);
        }
        // At exactly 4 GiB a native texture still has the full width. A
        // software descriptor has only the 32-bit byte count and must fail.
        let wide = MTLPixelFormat::RGBA32Uint;
        assert_eq!(
            plan_typed_buffer_view(limit * 16, 16, 0, limit as u32, Some((wide, 16))).unwrap(),
            Native {
                format: wide,
                offset: 0,
                aligned_offset: 0,
                prefix: 0,
                elements: limit,
                metadata_size: u32::MAX as u64,
            },
        );
        assert!(plan_typed_buffer_view(limit * 16, 16, 0, limit as u32, None).unwrap_err().contains("32-bit"));
        assert!(plan_typed_buffer_view(u64::MAX, 16, 0, limit as u32 + 1, Some((wide, 16))).is_err());
        assert_eq!(
            plan_typed_buffer_view(u64::MAX, 1, 1 << 33, u32::MAX, native).unwrap(),
            Software { offset: 1 << 33, size: u32::MAX },
        );
    }

    #[test]
    fn plan_raw_or_structured_handles_bounds_and_u32_saturation() {
        assert_eq!(plan_raw_or_structured_buffer_view(256, 16, 2, 4), Some((32, 64)));
        assert_eq!(plan_raw_or_structured_buffer_view(256, 16, 12, 10), Some((192, 64)));
        assert_eq!(plan_raw_or_structured_buffer_view(256, 16, 0, 0), None);
        assert_eq!(plan_raw_or_structured_buffer_view(256, 16, 16, 1), None);
        assert_eq!(plan_raw_or_structured_buffer_view(256, 16, u64::MAX, 1), None);
        // 4 GiB view saturates metadata size to u32::MAX instead of wrapping to 0.
        let four_gib = 1u64 << 32;
        assert_eq!(plan_raw_or_structured_buffer_view(four_gib, 16, 0, 1 << 28), Some((0, u32::MAX as u64)));
    }

    #[test]
    fn typed_buffer_software_fallback_for_rgb32_and_oversized_views() {
        let Some(dev) = super::super::device() else { return };
        use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};
        use dxil_metal::runtime::{SwTypedFormat, SWIZZLE_OFFSET, SW_FORMAT_OFFSET};

        let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
        let bdesc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 256,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let buf = Resource::new_committed_default(&bdesc, &hp, "tbuf_sw_test").unwrap();

        // 1) Normal in-range supported typed buffer stays on native hardware fast path (`sw_fmt == 0`).
        let mut srv_r16 = [0u8; 40];
        srv_r16[0..4].copy_from_slice(&57u32.to_le_bytes()); // DXGI_FORMAT_R16_UINT
        srv_r16[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3D12_SRV_DIMENSION_BUFFER
        srv_r16[8..12].copy_from_slice(&DEFAULT_MAPPING.to_le_bytes());
        srv_r16[16..24].copy_from_slice(&0u64.to_le_bytes()); // FirstElement
        srv_r16[24..28].copy_from_slice(&64u32.to_le_bytes()); // NumElements
        let e_native = srv_entry(Some(&buf), Some(&srv_r16)).unwrap();
        let tid_native = u64::from_le_bytes(e_native[8..16].try_into().unwrap());
        let meta_native = u64::from_le_bytes(e_native[16..24].try_into().unwrap());
        assert_ne!(tid_native, 0, "in-range R16_UINT must use native hardware texture_buffer");
        assert_eq!((meta_native >> SW_FORMAT_OFFSET) & 0x3f, 0);
        assert_eq!(meta_native >> 63, 1);

        // 2) RGB32 is SRV-only. A software store codec is not a Direct3D capability.
        reset_sw_typed_masks_for_test();
        let mut uav_rgb32 = [0u8; 40];
        uav_rgb32[0..4].copy_from_slice(&8u32.to_le_bytes()); // DXGI_FORMAT_R32G32B32_SINT
        uav_rgb32[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3D12_UAV_DIMENSION_BUFFER
        uav_rgb32[8..16].copy_from_slice(&2u64.to_le_bytes()); // FirstElement = 2 (24 B)
        uav_rgb32[16..20].copy_from_slice(&10u32.to_le_bytes()); // NumElements = 10 (120 B)
        assert!(uav_entry(Some(&buf), Some(&uav_rgb32)).unwrap_err().contains("UAV"));
        if tbuf_spec_enabled() {
            assert_eq!(active_sw_typed_masks(), (0, 0));
        }

        let custom_swz = 0x1000u32 | 2 | (1 << 3) | (4 << 9); // B, G, R, 0
        let mut srv_rgb32 = [0u8; 40];
        srv_rgb32[0..4].copy_from_slice(&8u32.to_le_bytes()); // DXGI_FORMAT_R32G32B32_SINT
        srv_rgb32[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3D12_SRV_DIMENSION_BUFFER
        srv_rgb32[8..12].copy_from_slice(&custom_swz.to_le_bytes());
        srv_rgb32[16..24].copy_from_slice(&1u64.to_le_bytes()); // FirstElement = 1 (12 B)
        srv_rgb32[24..28].copy_from_slice(&5u32.to_le_bytes()); // NumElements = 5 (60 B)
        let e_srv = srv_entry(Some(&buf), Some(&srv_rgb32)).unwrap();
        let meta_srv = u64::from_le_bytes(e_srv[16..24].try_into().unwrap());
        let rgb_native = dev.supports_rgb32_texture_buffer()
            && 12 % dev.dev.minimumTextureBufferAlignmentForPixelFormat(MTLPixelFormat(121)).max(1) == 0;
        assert_eq!(u64::from_le_bytes(e_srv[0..8].try_into().unwrap()), buf.gpu_va + 12);
        assert_eq!(u64::from_le_bytes(e_srv[8..16].try_into().unwrap()) != 0, rgb_native);
        assert_eq!(meta_srv & 0xffff_ffff, 60);
        assert_eq!(meta_srv >> 63, 1);
        if !rgb_native {
            assert_eq!((meta_srv >> SW_FORMAT_OFFSET) & 0x3f, SwTypedFormat::R32G32B32Sint as u64);
            assert_eq!((meta_srv >> SWIZZLE_OFFSET) & 0xfff, (custom_swz & 0xfff) as u64);
        }
        // Also exercise the native RGB32 branch on capable devices.
        srv_rgb32[16..24].copy_from_slice(&0u64.to_le_bytes());
        let aligned = srv_entry(Some(&buf), Some(&srv_rgb32)).unwrap();
        assert_eq!(u64::from_le_bytes(aligned[8..16].try_into().unwrap()) != 0, dev.supports_rgb32_texture_buffer());

        // 3) Oversized typed buffer (> MAX_TEXTURE_BUFFER_WIDTH = 2^28 elements) falls back to
        //    the unclamped software descriptor instead of truncating at 2^28 elements, and an
        //    identity Shader4ComponentMapping (DEFAULT_MAPPING = 0x1688) must NOT arm TBUF_SWIZZLE_BIT.
        reset_sw_typed_masks_for_test();
        let big_len = MAX_TEXTURE_BUFFER_WIDTH + 4096; // 256 MiB + 4 KiB of R8_UINT
        let big_buf = Resource::new_committed_default(
            &ResourceDesc { Width: big_len, ..bdesc },
            &hp,
            "tbuf_oversized_test",
        )
        .unwrap();
        let mut srv_big = [0u8; 40];
        srv_big[0..4].copy_from_slice(&62u32.to_le_bytes()); // DXGI_FORMAT_R8_UINT
        srv_big[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3D12_SRV_DIMENSION_BUFFER
        srv_big[8..12].copy_from_slice(&DEFAULT_MAPPING.to_le_bytes());
        srv_big[16..24].copy_from_slice(&0u64.to_le_bytes()); // FirstElement = 0
        srv_big[24..28].copy_from_slice(&(big_len as u32).to_le_bytes()); // NumElements > 2^28
        let e_big = srv_entry(Some(&big_buf), Some(&srv_big)).unwrap();
        let va_big = u64::from_le_bytes(e_big[0..8].try_into().unwrap());
        let tid_big = u64::from_le_bytes(e_big[8..16].try_into().unwrap());
        let meta_big = u64::from_le_bytes(e_big[16..24].try_into().unwrap());
        assert_eq!(va_big, big_buf.gpu_va);
        assert_eq!(tid_big, 0);
        assert_eq!(meta_big & 0xffff_ffff, big_len, "oversized typed buffer must NOT clamp to 2^28");
        assert_eq!((meta_big >> SW_FORMAT_OFFSET) & 0x3f, SwTypedFormat::R8Uint as u64);
        assert_eq!(meta_big >> 63, 1);
        if !tbuf_spec_enabled() {
            assert_eq!(active_sw_typed_masks(), (u64::MAX, u64::MAX));
            reset_sw_typed_masks_for_test();
            return;
        }
        let (r_mask_id, w_mask_id) = active_sw_typed_masks();
        assert_ne!(r_mask_id & dxil_metal::air_tbuf::tbuf_format_bit(SwTypedFormat::R8Uint), 0);
        assert_eq!(
            r_mask_id & dxil_metal::air_tbuf::TBUF_SWIZZLE_BIT,
            0,
            "identity DEFAULT_MAPPING (0x1688) must not arm TBUF_SWIZZLE_BIT"
        );
        assert_eq!(w_mask_id, 0);

        // Non-identity swizzle on the same software typed-buffer SRV MUST arm TBUF_SWIZZLE_BIT.
        srv_big[8..12].copy_from_slice(&custom_swz.to_le_bytes());
        let _ = srv_entry(Some(&big_buf), Some(&srv_big)).unwrap();
        let (r_mask_swz, _) = active_sw_typed_masks();
        assert_ne!(
            r_mask_swz & dxil_metal::air_tbuf::TBUF_SWIZZLE_BIT,
            0,
            "non-identity swizzle must arm TBUF_SWIZZLE_BIT"
        );
        // Zero is a legacy identity input. D3D's always-set bit makes the
        // all-red mapping distinguishable even though its low 12 bits are zero.
        for (mapping, expected) in [(0u32, DEFAULT_MAPPING & 0xfff), (0x1000, 0)] {
            srv_big[8..12].copy_from_slice(&mapping.to_le_bytes());
            let entry = srv_entry(Some(&big_buf), Some(&srv_big)).unwrap();
            let meta = u64::from_le_bytes(entry[16..24].try_into().unwrap());
            assert_eq!(meta, buffer_metadata_sw(big_len, SwTypedFormat::R8Uint, expected));
        }

        // A legal software UAV activates both directions.
        let mut bgra = uav_rgb32;
        bgra[0..4].copy_from_slice(&87u32.to_le_bytes());
        let entry = uav_entry(Some(&buf), Some(&bgra)).unwrap();
        assert_eq!(u64::from_le_bytes(entry[0..8].try_into().unwrap()), buf.gpu_va + 8);
        assert_eq!(u64::from_le_bytes(entry[8..16].try_into().unwrap()), 0);
        assert_eq!(
            u64::from_le_bytes(entry[16..24].try_into().unwrap()),
            buffer_metadata_sw(40, SwTypedFormat::B8G8R8A8Unorm, dxil_metal::runtime::DEFAULT_SWIZZLE),
        );
        let bit = dxil_metal::air_tbuf::tbuf_format_bit(SwTypedFormat::B8G8R8A8Unorm);
        assert_eq!(active_sw_typed_masks(), (r_mask_swz | bit, bit));
        reset_sw_typed_masks_for_test();
    }
}
