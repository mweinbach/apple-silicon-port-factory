//! Shader-visible descriptors: D3D12 SRV/UAV/CBV/sampler descriptions →
//! 24-byte `IRDescriptorTableEntry`s (`dxil_metal::runtime`).
//!
//! Texture views and samplers produce Metal `MTLResourceID`s that go into the
//! entry; non-identity texture and typed-buffer views are allocated from the
//! Metal 4 [`super::view_pool`] (cached on their resource, recycled after GPU
//! completion), while samplers live in a process-wide table.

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
    static C: OnceLock<SamplerCache> = OnceLock::new();
    let key: [u32; 13] = unsafe { std::mem::transmute(*d) };
    let cache = C.get_or_init(|| SamplerCache(Mutex::new(HashMap::new())));
    let mut m = cache.0.lock().unwrap();
    if let Some(s) = m.get(&key) {
        return Ok(s.clone());
    }
    let dev = super::device().ok_or("no device")?;
    let sd = MTLSamplerDescriptor::new();
    let f = d.filter;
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
    m.insert(key, s.clone());
    if super::linear::track_bindings() {
        let id = unsafe { std::mem::transmute::<MTLResourceID, u64>(s.gpuResourceID()) };
        LINEAR_SAMPLERS.get_or_init(Default::default).lock().unwrap().insert(id);
    }
    Ok(s)
}

pub fn sampler_entry(d: &SamplerDesc) -> Result<Entry, String> {
    let s = sampler_state(d)?;
    let id: u64 = unsafe { std::mem::transmute::<MTLResourceID, u64>(s.gpuResourceID()) };
    Ok(DescriptorTableEntry::sampler(id, d.mip_lod_bias).to_bytes())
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
fn swizzle(mapping: u32, dxgi: u32) -> u32 {
    let stencil_in_g = matches!(dxgi, 47 | 22);
    let bgrx = matches!(dxgi, 88 | 93); // B8G8R8X8: alpha reads as 1
    let mut out = 0u32;
    for c in 0..4 {
        let m = (mapping >> (3 * c)) & 7;
        let s = match m {
            0..=3 => {
                let ch = if stencil_in_g {
                    if m == 1 { 0 } else { 4 } // G → stencil (Metal R), others 0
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

fn mip_range(r: &Resource, most_detailed: u32, levels: u32) -> (u32, u32) {
    let total = r.desc.mip_levels();
    let first = most_detailed.min(total.saturating_sub(1));
    let n = if levels == u32::MAX || levels == 0 { total - first } else { levels.min(total - first) };
    (first, n)
}

fn texture_entry(id: Option<u64>, min_lod: f32) -> Result<Entry, String> {
    let id = id.ok_or("texture view creation failed")?;
    Ok(DescriptorTableEntry::texture(id, min_lod, 0).to_bytes())
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// Align a typed texture-buffer start byte offset (`first * bpe`) down to a byte offset
/// that satisfies BOTH Metal's `minimumTextureBufferAlignmentForPixelFormat` (`align`) AND
/// whole-texel alignment (`(off - aligned) % bpe == 0`), so 12-byte `RGB32*` views never
/// start mid-texel when `align` does not divide `bpe` (e.g. `align=16, bpe=12 -> lcm=48`).
fn align_typed_buffer_offset(first: u64, bpe: u64, align: u64) -> Result<(u64, u64), String> {
    let bpe = bpe.max(1);
    let align = align.max(1);
    let step = (align / gcd_u64(align, bpe))
        .checked_mul(bpe)
        .ok_or_else(|| format!("typed buffer alignment overflow (align={align}, bpe={bpe})"))?;
    let off = first
        .checked_mul(bpe)
        .ok_or_else(|| format!("typed buffer offset overflow (first={first}, bpe={bpe})"))?;
    let aligned = (off / step) * step;
    let el_off = (off - aligned) / bpe;
    debug_assert_eq!(aligned + el_off * bpe, off);
    if el_off > 255 {
        return Err(format!("typed buffer view element offset {el_off} > 255"));
    }
    Ok((aligned, el_off))
}

/// Planned byte offset and Metal texture-buffer geometry for a D3D12 typed buffer view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TypedBufferViewPlan {
    aligned_offset: u64,
    element_offset: u32,
    width: u64,
    bytes_per_row: u64,
    metadata_size: u64,
    clamped_to_buffer: bool,
    clamped_to_max_width: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypedBufferPlan {
    /// Zero elements lie inside the backing buffer (`NumElements == 0` or `FirstElement` past end):
    /// encode a null descriptor (D3D12 OOB reads return 0, writes are discarded).
    Empty,
    View(TypedBufferViewPlan),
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

/// Plan a Metal `MTLTextureTypeTextureBuffer` backing a D3D12 typed buffer SRV/UAV.
///
/// Enforces every Metal hardware and debug-layer constraint:
/// - `aligned_offset` is a multiple of `lcm(align, bpe)` with `element_offset <= 255`
/// - `1 <= width <= max_width` (clamped if the D3D12 view exceeds Metal's `maxTextureBufferWidth`)
/// - `aligned_offset + width * bpe <= buf_len` (clamped if `FirstElement + NumElements` overhangs)
/// - `num == 0` or starting past the buffer end yields `TypedBufferPlan::Empty` (null descriptor).
fn plan_typed_buffer_view(
    buf_len: u64,
    bpe: u64,
    align: u64,
    first: u64,
    num: u32,
    max_width: u64,
) -> Result<TypedBufferPlan, String> {
    if bpe == 0 || max_width == 0 {
        return Err(format!("invalid typed buffer geometry (bpe={bpe}, max_width={max_width})"));
    }
    if num == 0 {
        return Ok(TypedBufferPlan::Empty);
    }
    let Some(start_byte) = first.checked_mul(bpe) else {
        return Ok(TypedBufferPlan::Empty);
    };
    if start_byte >= buf_len {
        return Ok(TypedBufferPlan::Empty);
    }
    let (aligned_offset, el_off) = align_typed_buffer_offset(first, bpe, align)?;
    let avail_elements = (buf_len - aligned_offset) / bpe;
    if avail_elements <= el_off {
        return Ok(TypedBufferPlan::Empty);
    }
    let requested = (num as u64).saturating_add(el_off);
    let in_bounds = requested.min(avail_elements);
    let clamped_to_buffer = in_bounds < requested;
    let width = in_bounds.min(max_width);
    let clamped_to_max_width = width < in_bounds;
    if width <= el_off {
        return Err(format!(
            "typed buffer view element offset {el_off} exceeds hardware maxTextureBufferWidth {max_width}"
        ));
    }
    let bytes_per_row = width
        .checked_mul(bpe)
        .ok_or_else(|| format!("typed buffer bytesPerRow overflow ({width} * {bpe})"))?;
    Ok(TypedBufferPlan::View(TypedBufferViewPlan {
        aligned_offset,
        element_offset: el_off as u32,
        width,
        bytes_per_row,
        metadata_size: bytes_per_row.min(u32::MAX as u64),
        clamped_to_buffer,
        clamped_to_max_width,
    }))
}

/// Deduplicated warning helper so oversized typed-buffer SRVs/UAVs are logged honestly once
/// per distinct `(dxgi, writable, first, num, buf_len)` without spamming per-frame rebuilds.
fn warn_clamped_typed_buffer_once(
    dxgi: u32,
    writable: bool,
    first: u64,
    num: u32,
    buf_len: u64,
    plan: &TypedBufferViewPlan,
) {
    static SEEN: OnceLock<Mutex<HashSet<(u32, bool, u64, u32, u64)>>> = OnceLock::new();
    let set = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    let mut g = set.lock().unwrap();
    if g.len() < 256 && g.insert((dxgi, writable, first, num, buf_len)) {
        let kind = if writable { "UAV" } else { "SRV" };
        let visible = plan.width - plan.element_offset as u64;
        log::warn!(
            target: "d3d",
            "typed buffer {kind} ({}) requests {} elements (first={}, num={}, el_off={}, buf={} B) exceeding Metal maxTextureBufferWidth ({}); clamping to {} elements ({} visible, {} B); accesses at index >= {} will read 0 / drop writes",
            format::name(dxgi),
            num as u64 + plan.element_offset as u64,
            first,
            num,
            plan.element_offset,
            buf_len,
            MAX_TEXTURE_BUFFER_WIDTH,
            plan.width,
            visible,
            plan.bytes_per_row,
            visible,
        );
    }
}

/// Buffer SRV/UAV (`D3D12_BUFFER_SRV`/`_UAV`): raw (flag 1), structured
/// (stride) or typed (format, via a texture-buffer view). When `counter` is
/// supplied on a writable raw/structured buffer UAV, its `R32Uint` texture-buffer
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
) -> Result<Entry, String> {
    let Some(b) = r.buffer() else {
        return Err("buffer view of a non-buffer resource".into());
    };
    let raw = flags & 1 != 0;
    let base = r.gpu_va;
    let len = r.desc.Width.min(b.length() as u64);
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
            return Ok(DescriptorTableEntry::NULL.to_bytes());
        };
        if let Some((cr, coff)) = validated_counter {
            cr.register_ptr();
            let dev = super::device().ok_or("no device")?;
            let align = dev.dev.minimumTextureBufferAlignmentForPixelFormat(MTLPixelFormat::R32Uint).max(16) as u64;
            let (aligned, el_off) = align_typed_buffer_offset(coff / 4, 4, align)?;
            let tv_id = cr
                .buffer_texture_view_id(MTLPixelFormat::R32Uint, aligned, 1 + el_off, true)
                .ok_or("UAV counter texture buffer view creation failed")?;
            let v = BufferView {
                gpu_va: base + off,
                size,
                texture_buffer_view_id: tv_id,
                texture_view_offset_in_elements: el_off as u32,
                typed_buffer: false,
            };
            return Ok(DescriptorTableEntry::buffer_view(&v).to_bytes());
        }
        return Ok(DescriptorTableEntry::buffer(base + off, dxil_metal::runtime::buffer_metadata(size, 0, false)).to_bytes());
    }
    let fi = format::info(dxgi);
    if matches!(fi.num, format::Num::Typeless | format::Num::Video)
        || fi.is_bc()
        || fi.is_depth_stencil()
        || fi.block_w != 1
        || fi.block_h != 1
    {
        return Err(format!("typed buffer view with unsupported format {}", format::name(dxgi)));
    }
    let dev = super::device().ok_or("no device")?;
    let eff_mapping = if mapping == 0 { DEFAULT_MAPPING } else { mapping };
    let encode_sw_typed = |sw_fmt: SwTypedFormat, sw_bpe: u64, reason: &str| -> Result<Entry, String> {
        let Some((off, size)) = plan_raw_or_structured_buffer_view(len, sw_bpe, first, num) else {
            return Ok(DescriptorTableEntry::NULL.to_bytes());
        };
        const DEFAULT_SWZ_12: u32 = DEFAULT_MAPPING & 0xfff;
        let swz_12 = if writable { DEFAULT_SWZ_12 } else { eff_mapping & 0xfff };
        note_sw_typed_view(sw_fmt, writable, swz_12 != DEFAULT_SWZ_12);
        r.note_view_kind(super::resource::HK_TYPED_BUF);
        log::debug!(
            target: "d3d",
            "typed buffer {} ({}) first={} num={} buf={} B using software raw-buffer fallback ({reason})",
            if writable { "UAV" } else { "SRV" },
            format::name(dxgi),
            first,
            num,
            len,
        );
        let e = DescriptorTableEntry {
            gpu_va: base + off,
            texture_view_id: 0,
            metadata: buffer_metadata_sw(size, sw_fmt, swz_12),
        };
        Ok(e.to_bytes())
    };
    // Metal 4.1 (`macOS 27` / `iOS 27`, Apple10+): read-only 3-channel RGB32 texture buffers
    // (`MTLPixelFormatRGB32{Uint=120, Sint=121, Float=122}`) support D3D12/D3D11 typed
    // `Buffer<float3>` / `Buffer<uint3>` / `Buffer<int3>` SRVs natively. On Apple7–9 (or
    // writable RGB32 UAVs, or oversized > 2^28 element views), fall back cleanly to the
    // `dxil_metal::air_tbuf` software raw-buffer path via `IRDescriptorTableEntry.metadata`.
    let native_fmt_bpe = if fi.mtl != MTLPixelFormat::Invalid && fi.bytes != 0 {
        let f = fi.mtl;
        is_texture_buffer_format_supported(dev, f, writable).then_some((f, fi.bytes as u64))
    } else if !writable && dev.supports_rgb32_texture_buffer() {
        match dxgi {
            6 => Some((MTLPixelFormat(122), 12u64)), // DXGI_FORMAT_R32G32B32_FLOAT -> MTLPixelFormatRGB32Float
            7 => Some((MTLPixelFormat(120), 12u64)), // DXGI_FORMAT_R32G32B32_UINT  -> MTLPixelFormatRGB32Uint
            8 => Some((MTLPixelFormat(121), 12u64)), // DXGI_FORMAT_R32G32B32_SINT  -> MTLPixelFormatRGB32Sint
            _ => None,
        }
    } else {
        None
    };
    let Some((mtl_fmt, bpe)) = native_fmt_bpe else {
        if let Some((sw_fmt, sw_bpe)) = SwTypedFormat::from_dxgi(dxgi) {
            return encode_sw_typed(sw_fmt, sw_bpe, "format unsupported by hardware texture buffers");
        }
        return Err(format!("typed buffer view with format {}", format::name(dxgi)));
    };
    let align = dev.dev.minimumTextureBufferAlignmentForPixelFormat(mtl_fmt).max(1) as u64;
    let plan = match plan_typed_buffer_view(len, bpe, align, first, num, MAX_TEXTURE_BUFFER_WIDTH)? {
        TypedBufferPlan::Empty => {
            if num > 0 {
                log::debug!(
                    target: "d3d",
                    "typed buffer {} ({}) first={} num={} starts past buffer length {} (null descriptor)",
                    if writable { "UAV" } else { "SRV" },
                    format::name(dxgi),
                    first,
                    num,
                    len,
                );
            }
            return Ok(DescriptorTableEntry::NULL.to_bytes());
        }
        TypedBufferPlan::View(p) => p,
    };
    if plan.clamped_to_max_width {
        if let Some((sw_fmt, sw_bpe)) = SwTypedFormat::from_dxgi(dxgi) {
            return encode_sw_typed(sw_fmt, sw_bpe, "exceeds Metal maxTextureBufferWidth");
        }
        warn_clamped_typed_buffer_once(dxgi, writable, first, num, len, &plan);
    } else if plan.clamped_to_buffer {
        log::debug!(
            target: "d3d",
            "typed buffer {} ({}) first={} num={} extends past buffer length {}; clamped to {} elements",
            if writable { "UAV" } else { "SRV" },
            format::name(dxgi),
            first,
            num,
            len,
            plan.width,
        );
    }
    let swz = if writable || (eff_mapping == DEFAULT_MAPPING && !matches!(dxgi, 47 | 22 | 88 | 93)) {
        SWIZZLE_IDENTITY
    } else {
        swizzle(eff_mapping, dxgi)
    };
    let tv_id = r
        .buffer_texture_view_id_swizzled(mtl_fmt, plan.aligned_offset, plan.width, writable, swz)
        .ok_or("texture buffer view creation failed")?;
    r.note_view_kind(super::resource::HK_TYPED_BUF);
    let v = BufferView {
        gpu_va: base + plan.aligned_offset,
        size: plan.metadata_size,
        texture_buffer_view_id: tv_id,
        texture_view_offset_in_elements: plan.element_offset,
        typed_buffer: true,
    };
    Ok(DescriptorTableEntry::buffer_view(&v).to_bytes())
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
    let Some(r) = r else {
        // NULL resource: null descriptor (acceleration structures excepted).
        if let Some(d) = desc {
            if u32s(d, 1) == 11 {
                return Ok(DescriptorTableEntry::buffer(u64at(d, 16), 0).to_bytes());
            }
        }
        return Ok(DescriptorTableEntry::NULL.to_bytes());
    };
    r.register_ptr();
    let Some(d) = desc else {
        if r.desc.is_buffer() {
            return Err("SRV of a buffer without a desc".into());
        }
        let t = r.texture().ok_or("no texture")?;
        let fmt = r.mtl_format;
        let ty = t.textureType();
        let view = r.texture_view_id(fmt, ty, (0, r.desc.mip_levels()), (0, r.desc.array_size()));
        return texture_entry(view, 0.0);
    };
    let dxgi = u32s(d, 0);
    let dimension = u32s(d, 1);
    let mapping = u32s(d, 2);
    let u = &d[16..];
    if dimension == 1 {
        return buffer_entry(r, dxgi, mapping, u64at(u, 0), u32s(u, 2), u32s(u, 3), u32s(u, 4), false, None);
    }
    if r.texture().is_none() {
        return Err(format!("texture SRV (dimension {dimension}) of a buffer"));
    }
    let fmt = format::view_format(dxgi, r.mtl_format);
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
        10 => (T::TypeCubeArray, mip_range(r, u32s(u, 0), u32s(u, 1)), (u32s(u, 2), u32s(u, 3) * 6), f32s(u, 4)),
        _ => return Err(format!("SRV view dimension {dimension}")),
    };
    r.note_view_kind(super::resource::view_tex_handle_kind_mask(dxgi, r.desc.Format, ty));
    // Single-slice 2D views of an array texture keep their slice.
    let view = r.texture_view_id_swizzled_min_lod(fmt, ty, mips, slices, swz, min_lod);
    texture_entry(view, min_lod)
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
    let Some(r) = r else {
        if counter.is_some() {
            return Err("UAV counter requires a structured buffer resource".into());
        }
        return Ok(DescriptorTableEntry::NULL.to_bytes());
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
        return texture_entry(view, 0.0);
    };
    let dxgi = u32s(d, 0);
    let dimension = u32s(d, 1);
    let u = &d[8..];
    if dimension == 1 {
        // FirstElement, NumElements, StructureByteStride, CounterOffset, Flags
        let counter_arg = counter.map(|(cr, explicit_off)| {
            let desc_off = u64at(u, 16);
            (cr, if explicit_off != 0 { explicit_off } else { desc_off })
        });
        return buffer_entry(r, dxgi, DEFAULT_MAPPING, u64at(u, 0), u32s(u, 2), u32s(u, 3), u32s(u, 6), true, counter_arg);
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
    r.note_view_kind(super::resource::view_tex_handle_kind_mask(dxgi, r.desc.Format, ty));
    let view = r.texture_view_id(fmt, ty, (mip, 1), slices);
    texture_entry(view, 0.0)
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
        assert_eq!(crate::metal::resource::resolve_view_min_lod((0, 6), 2.25), 2.25);
        assert_eq!(crate::metal::resource::resolve_view_min_lod((1, 5), 1.5), 1.5);
        assert_eq!(crate::metal::resource::resolve_view_min_lod((2, 4), 1.5), 0.0);
        assert_eq!(crate::metal::resource::resolve_view_min_lod((1, 5), 10.0), 6.0);
        assert_eq!(crate::metal::resource::resolve_view_min_lod((0, 6), f32::NAN), 0.0);

        std::env::set_var("PORT_METAL41_VIEW_MIN_LOD", "1");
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
        assert_eq!(entry_id, tex_id(&v_on), "SRV entry must reference texture view");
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
    }

    #[test]
    fn rgb32_typed_buffer_offset_aligns_to_lcm_of_metal_alignment_and_texel_size() {
        // 12-byte RGB32 texels with Metal alignments that do not divide 12 (16, 64, 256).
        for align in [16u64, 64, 256] {
            for first in [0u64, 1, 2, 3, 4, 5, 7, 16, 17, 63, 64, 65] {
                let (aligned, el_off) = align_typed_buffer_offset(first, 12, align).unwrap();
                assert_eq!(aligned % align, 0, "align={align} first={first} aligned={aligned}");
                assert_eq!(aligned % 12, 0, "align={align} first={first} must be whole-texel aligned");
                assert_eq!(
                    aligned + el_off * 12,
                    first * 12,
                    "align={align} first={first} -> aligned={aligned} el_off={el_off}"
                );
                assert!(el_off <= 255);
            }
        }
        // Specific regression case: align=16, bpe=12, FirstElement=2 -> byte offset 24 -> aligned=0, el_off=2.
        assert_eq!(align_typed_buffer_offset(2, 12, 16).unwrap(), (0, 2));
        assert_eq!(align_typed_buffer_offset(5, 12, 16).unwrap(), (48, 1));
        // Power-of-two texels stay identical to baseline alignment.
        assert_eq!(align_typed_buffer_offset(5, 4, 16).unwrap(), (16, 1));
        assert_eq!(align_typed_buffer_offset(3, 16, 16).unwrap(), (48, 0));
    }

    #[test]
    fn plan_typed_buffer_view_handles_limits_overhang_and_empty() {
        // Exact mega-buffer case that used to abort in Metal validation:
        // 2,145,386,496-byte buffer viewed as R8G8B8A8_UNORM (536,346,624 elements > 2^28).
        let mega = 2_145_386_496u64;
        let plan = plan_typed_buffer_view(mega, 4, 16, 0, (mega / 4) as u32, MAX_TEXTURE_BUFFER_WIDTH).unwrap();
        assert_eq!(
            plan,
            TypedBufferPlan::View(TypedBufferViewPlan {
                aligned_offset: 0,
                element_offset: 0,
                width: MAX_TEXTURE_BUFFER_WIDTH,
                bytes_per_row: MAX_TEXTURE_BUFFER_WIDTH * 4,
                metadata_size: MAX_TEXTURE_BUFFER_WIDTH * 4,
                clamped_to_buffer: false,
                clamped_to_max_width: true,
            })
        );

        // Exact hardware ceiling (2^28) must not report clamping, and a 4 GiB 16-byte view
        // must saturate `metadata_size` at u32::MAX rather than wrapping to 0.
        let four_gib = MAX_TEXTURE_BUFFER_WIDTH * 16;
        let p4 = plan_typed_buffer_view(four_gib, 16, 16, 0, MAX_TEXTURE_BUFFER_WIDTH as u32, MAX_TEXTURE_BUFFER_WIDTH).unwrap();
        assert_eq!(
            p4,
            TypedBufferPlan::View(TypedBufferViewPlan {
                aligned_offset: 0,
                element_offset: 0,
                width: MAX_TEXTURE_BUFFER_WIDTH,
                bytes_per_row: four_gib,
                metadata_size: u32::MAX as u64,
                clamped_to_buffer: false,
                clamped_to_max_width: false,
            })
        );

        // High-offset window beyond 2^28 elements stays unclamped because width <= 2^28.
        let high = plan_typed_buffer_view(mega, 4, 16, 300_000_001, 1024, MAX_TEXTURE_BUFFER_WIDTH).unwrap();
        assert_eq!(
            high,
            TypedBufferPlan::View(TypedBufferViewPlan {
                aligned_offset: 1_200_000_000,
                element_offset: 1,
                width: 1025,
                bytes_per_row: 4100,
                metadata_size: 4100,
                clamped_to_buffer: false,
                clamped_to_max_width: false,
            })
        );

        // Partial overhang clamps cleanly to buffer capacity.
        let overhang = plan_typed_buffer_view(64, 4, 16, 5, 100, MAX_TEXTURE_BUFFER_WIDTH).unwrap();
        assert_eq!(
            overhang,
            TypedBufferPlan::View(TypedBufferViewPlan {
                aligned_offset: 16,
                element_offset: 1,
                width: 12,
                bytes_per_row: 48,
                metadata_size: 48,
                clamped_to_buffer: true,
                clamped_to_max_width: false,
            })
        );

        // Empty, past-end, overflow, and sub-element tail all yield Empty (null descriptor).
        assert_eq!(plan_typed_buffer_view(64, 4, 16, 0, 0, MAX_TEXTURE_BUFFER_WIDTH).unwrap(), TypedBufferPlan::Empty);
        assert_eq!(plan_typed_buffer_view(64, 4, 16, 16, 4, MAX_TEXTURE_BUFFER_WIDTH).unwrap(), TypedBufferPlan::Empty);
        assert_eq!(plan_typed_buffer_view(64, 4, 16, u64::MAX, 4, MAX_TEXTURE_BUFFER_WIDTH).unwrap(), TypedBufferPlan::Empty);
        assert_eq!(plan_typed_buffer_view(6, 4, 16, 1, 4, MAX_TEXTURE_BUFFER_WIDTH).unwrap(), TypedBufferPlan::Empty);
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

        // 2) R32G32B32_SINT UAV (always software) and SRV (software on Apple7–9) encode valid
        //    non-null software descriptors with exact gpu_va, byte size, format, and swizzle.
        let mut uav_rgb32 = [0u8; 40];
        uav_rgb32[0..4].copy_from_slice(&8u32.to_le_bytes()); // DXGI_FORMAT_R32G32B32_SINT
        uav_rgb32[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3D12_UAV_DIMENSION_BUFFER
        uav_rgb32[8..16].copy_from_slice(&2u64.to_le_bytes()); // FirstElement = 2 (24 B)
        uav_rgb32[16..20].copy_from_slice(&10u32.to_le_bytes()); // NumElements = 10 (120 B)
        let e_uav = uav_entry(Some(&buf), Some(&uav_rgb32)).unwrap();
        let va_uav = u64::from_le_bytes(e_uav[0..8].try_into().unwrap());
        let tid_uav = u64::from_le_bytes(e_uav[8..16].try_into().unwrap());
        let meta_uav = u64::from_le_bytes(e_uav[16..24].try_into().unwrap());
        assert_eq!(va_uav, buf.gpu_va + 24);
        assert_eq!(tid_uav, 0);
        assert_eq!(meta_uav & 0xffff_ffff, 120);
        assert_eq!((meta_uav >> SW_FORMAT_OFFSET) & 0x3f, SwTypedFormat::R32G32B32Sint as u64);
        assert_eq!((meta_uav >> SWIZZLE_OFFSET) & 0xfff, (DEFAULT_MAPPING & 0xfff) as u64);
        assert_eq!(meta_uav >> 63, 1);

        let custom_swz = 2u32 | (1u32 << 3) | (0u32 << 6) | (4u32 << 9); // B, G, R, 0
        let mut srv_rgb32 = [0u8; 40];
        srv_rgb32[0..4].copy_from_slice(&8u32.to_le_bytes()); // DXGI_FORMAT_R32G32B32_SINT
        srv_rgb32[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3D12_SRV_DIMENSION_BUFFER
        srv_rgb32[8..12].copy_from_slice(&custom_swz.to_le_bytes());
        srv_rgb32[16..24].copy_from_slice(&1u64.to_le_bytes()); // FirstElement = 1 (12 B)
        srv_rgb32[24..28].copy_from_slice(&5u32.to_le_bytes()); // NumElements = 5 (60 B)
        let e_srv = srv_entry(Some(&buf), Some(&srv_rgb32)).unwrap();
        let meta_srv = u64::from_le_bytes(e_srv[16..24].try_into().unwrap());
        if !dev.supports_rgb32_texture_buffer() {
            assert_eq!(u64::from_le_bytes(e_srv[0..8].try_into().unwrap()), buf.gpu_va + 12);
            assert_eq!(u64::from_le_bytes(e_srv[8..16].try_into().unwrap()), 0);
            assert_eq!(meta_srv & 0xffff_ffff, 60);
            assert_eq!((meta_srv >> SW_FORMAT_OFFSET) & 0x3f, SwTypedFormat::R32G32B32Sint as u64);
            assert_eq!((meta_srv >> SWIZZLE_OFFSET) & 0xfff, custom_swz as u64);
            assert_eq!(meta_srv >> 63, 1);
        }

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
        reset_sw_typed_masks_for_test();
    }
}
