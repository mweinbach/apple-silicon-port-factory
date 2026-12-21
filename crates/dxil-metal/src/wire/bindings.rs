//! Versioned resource requirements carried by a native cache entry. Wire
//! tags are explicit. No compiler, platform layout or source parsing is needed.
use super::{bad, Reader, Writer};
use crate::{
    native::NativeBindings,
    native_dxbc::{self as bc, Location as L, Resource as R, Scalar},
    native_dxil::{
        self as il,
        inactive::{Guard, Predicate},
        mip, Binding as B, ResourceKind as K,
    },
    root_signature::flags,
    DescriptorRangeType, Error, ShaderProducer, ShaderStage,
};

// Keep v1 singleton records readable. A new tag makes older consumers
// reject ranges rather than checking just their first descriptor.
const DXIL_V1: u8 = 1;
const DXBC_V1: u8 = 2;
const DXIL_V2: u8 = 3;
// Readers that cannot enforce depth/sampler constraints must reject these entries.
const DXIL_V3: u8 = 4;
// Counter lifetimes and device coherence require additional live checks.
const DXIL_V4: u8 = 5;
// A root selector always accompanies the original conservative interval.
const DXIL_V5: u8 = 6;
// Same width as tag 6. Older readers must never lose the ordering contract.
const DXIL_V6: u8 = 7;
// V6 rows followed by one checked link between the sampled view, sampler
// and level source. Earlier libraries never accept the private root argument.
const DXIL_V7: u8 = 8;
// This resource kind, independent of the enclosing plan version, requires
// an explicit yes/no instruction-clamp proof. Clearing a requirement on a
// new row cannot make it look like a legacy sampler to any reader.
const SAMPLER_WITH_LIMITS: u8 = 17;
// Derivative libraries that apply bias after limiting anisotropy. Require
// both the kind and the operation bit so neither a changed tag nor a lost
// constraint can grant an old library the new submission contract.
const SAMPLER_WITH_FOOTPRINT: u8 = 18;
const FOOTPRINT: u8 = 128;
// Parameter 1 plus the all-operations code proves dimension handling.
// A reader that only knows parameter 0 must reject the stronger contract.
const DIMENSIONAL: u32 = 1;
const ALL_LOD_OPS: u8 = 4 | 8 | 16;
const MIP_BYTES: usize = 4 + 9 + 9;
// V6 rows followed by a table CBV predicate and one membership byte per row.
// Older libraries and unguarded stages must never select the private arguments.
const DXIL_V8: u8 = 9;
const INACTIVE_BYTES: usize = 4 + 4 + 4 + 1;
// Indexed tags accept raw kind parameter 1. Changing a legacy tag alone
// cannot grant use of a private root to a library without the load checks.
const DXIL_INDEXED_RAW: u8 = 10;
// Same row width. This compute tag permits bit 7 of the access byte, and at
// least one row must carry it. Repeat directory membership in the flags
// byte so a lost link cannot change the root offset or directory count.
const DXIL_INDEXED_TEXTURE: u8 = 11;
// Only a single integer condition has the tag 9 argument layout. Additional
// conditions or a signed-zero test require a reader that checks every group.
const DXIL_INACTIVE_GROUPS: u8 = 12;
const GROUP_BYTES: usize = 1 + 4 * 4;
const SM13_V1: u8 = 13;
const OPENGL_V1: u8 = 14;
// A graphics directory never has the compute argument layout. Persist
// the entry stage alongside each guarded link, even on a raw-only draw.
const DXIL_INDEXED_DRAW: u8 = 15;
const VULKAN_V1: u8 = 16;
const VULKAN_V2: u8 = 17;
const VULKAN_PROGRAM_V1: u8 = 18;
// Wrap an ordinary plan with a separate stream of sampler links. The
// image kind also has to opt in, so adding or losing a header cannot
// silently promote a legacy library. Keep all existing row widths.
const DXIL_HEAP_LOD: u8 = 16;
const HEAP_LOD_IMAGE: u8 = 19;
// A stage may use both extensions. Tag 17 shares the row-ordered link
// stream with tag 16, including a positive zero count for gather-only cubes.
const DXIL_CUBE_FILTER: u8 = 17;
const CUBE_IMAGE: u8 = 20;
// A stage using any table or static operand for an image minimum opts in
// twice. Its wrapper and every minimum-bearing image must agree. Cubes
// still use kind 20 and share the same row-ordered stream.
const DXIL_VIEW_LOD: u8 = 18;
const VIEW_LOD_IMAGE: u8 = 21;
// Every ordinary float image in a current stage opts into this wrapper.
// If all uses also support an image floor the two proofs have exactly
// the same sampler rows. Store those once and protect the shape and floor
// flag in the link stream as well as the fixed-width record.
const DXIL_PACKED_FILTER: u8 = 19;
const PACKED_IMAGE: u8 = 22;
const WITH_FLOOR: u32 = 1 << 8;
// Also complemented in the link stream. Older readers see an invalid
// stage. Keep this bit clear for pre-existing libraries on read and re-export.
const WITH_HALF: u32 = 1 << 31;
// Only this emitter separates the resource bound from physical sampler
// endpoints. Echo it with the stage and shape, including for fragments.
const WITH_FRACTIONAL_LOD: u32 = 1 << 30;
// Direct heap guards always consume a private argument at byte zero.
// Require both the compute plan tag and a distinct location on each
// protected row. Older table and ordinary heap entries grant no access.
const DXIL_INDEXED_HEAP: u8 = 20;
const GUARDED_HEAP_LOCATION: u8 = 6;

// Exactly the plans outside the old wire contract must name their stage
// above the floor bit, on every floor image and in its complemented copy.
// Old readers reject these as unknown components. Preserve the spelling
// (and the permissions) of all previously valid plans on re-export.
fn floor_stage(stage: ShaderStage, rows: &[il::ResourceAccess]) -> u32 {
    let extended = rows.iter().any(|a| {
        !a.heap_lod_samplers.is_empty()
            && (a.fractional_lod
                || stage != ShaderStage::Fragment
                || matches!(a.binding, B::Heap { .. })
                    && a.heap_lod_samplers.iter().any(|&i| {
                        rows.get(i as usize).is_some_and(|s| {
                            matches!(
                                s.sampler_lod,
                                il::SamplerLod::Explicit | il::SamplerLod::Gradient
                            )
                        })
                    }))
    });
    if extended {
        stage.to_raw()
    } else {
        0
    }
}

fn packed_param(e: &il::ResourceAccess, stage: u32) -> u32 {
    let shape = match e.kind {
        K::Texture1d { .. } => 1,
        K::Texture2d { .. } => 2,
        K::Texture3d { .. } => 4,
        K::TextureCube { .. } => 5,
        K::Texture1dArray { .. } => 6,
        K::Texture2dArray { .. } => 7,
        K::TextureCubeArray { .. } => 9,
        _ => return 0,
    };
    let Some(component @ (9 | 13 | 14)) = e.kind.texture_component() else {
        return 0;
    };
    let shape = shape | (component << 4) | if e.float16_filter { WITH_HALF } else { 0 };
    if e.cube_samplers.is_some() {
        return 0;
    }
    if e.heap_lod_samplers.is_empty() {
        shape
    } else if e.packed_samplers.as_deref() == Some(&*e.heap_lod_samplers) {
        let floor = WITH_FLOOR | (stage << 9);
        shape | floor | if e.fractional_lod { WITH_FRACTIONAL_LOD } else { 0 }
    } else {
        0
    }
}

fn link_tag(rows: &[il::ResourceAccess]) -> Option<u8> {
    if rows.iter().any(|r| r.packed_samplers.is_some()) {
        return Some(DXIL_PACKED_FILTER);
    }
    let mut tag = None;
    for image in rows {
        if image.cube_samplers.is_some() {
            tag = Some(DXIL_CUBE_FILTER);
        }
        if image.heap_lod_samplers.is_empty() {
            continue;
        }
        if !matches!(image.binding, B::Heap { .. })
            || !image.heap_lod_samplers.iter().all(|&i| {
                rows.get(i as usize)
                    .is_some_and(|s| matches!(s.binding, B::Heap { .. }))
            })
        {
            return Some(DXIL_VIEW_LOD);
        }
        tag.get_or_insert(DXIL_HEAP_LOD);
    }
    tag
}

fn lod_image(tag: Option<u8>) -> u8 {
    if tag == Some(DXIL_VIEW_LOD) {
        VIEW_LOD_IMAGE
    } else {
        HEAP_LOD_IMAGE
    }
}

// Echo the filter mask with the image kind and stage folded into its
// complement. A changed shape or stage must never reinterpret the mask.
fn token_filter(kind: u8, stage: ShaderStage, mask: u16) -> u32 {
    let echo = !mask ^ (u16::from(kind) << 8) ^ (stage.to_raw() as u16);
    u32::from(mask) | (u32::from(echo) << 16)
}

fn scalar(s: Scalar) -> u32 {
    match s {
        Scalar::Float => 0,
        Scalar::Int => 1,
        Scalar::Uint => 2,
    }
}

fn read_scalar(n: u32) -> Result<Scalar, Error> {
    match n {
        0 => Ok(Scalar::Float),
        1 => Ok(Scalar::Int),
        2 => Ok(Scalar::Uint),
        _ => Err(bad("binding scalar")),
    }
}

// Locations are common to DXBC and DXIL except for inline linear descriptors.
fn location(w: &mut Writer, b: L) {
    let (tag, offset, index) = match b {
        L::RootDescriptor { offset } => (0, offset, 0),
        L::Constants { offset, words } => (1, offset, words),
        L::Table { offset, index } => (2, offset, index),
        L::StaticSampler { offset, index } => (3, offset, index),
        L::Linear { offset } => (4, offset, 0),
    };
    w.u8(tag).u32(offset).u32(index);
}

fn read_location(r: &mut Reader<'_>) -> Result<L, Error> {
    let (tag, offset, index) = (r.u8()?, r.u32()?, r.u32()?);
    decode_location(tag, offset, index)
}

fn decode_location(tag: u8, offset: u32, index: u32) -> Result<L, Error> {
    Ok(match tag {
        0 if index == 0 => L::RootDescriptor { offset },
        1 => L::Constants {
            offset,
            words: index,
        },
        2 => L::Table { offset, index },
        3 => L::StaticSampler { offset, index },
        4 if index == 0 => L::Linear { offset },
        _ => return Err(bad("binding location")),
    })
}

fn inactive_tag(entries: &[il::ResourceAccess]) -> Option<u8> {
    let mut guards = entries.iter().filter_map(|e| e.inactive);
    let g = guards.next()?;
    Some(
        if g.group == 0 && g.predicate != Predicate::FloatZero && guards.all(|h| h == g) {
            DXIL_V8
        } else {
            DXIL_INACTIVE_GROUPS
        },
    )
}

fn put_group(w: &mut Writer, guard: Option<Guard>) {
    let (kind, group, offset, index, word) = match guard {
        None => (0, 0, 0, 0, 0),
        Some(g) => (
            match g.predicate {
                Predicate::Nonzero => 1,
                Predicate::Zero => 2,
                Predicate::FloatZero => 3,
            },
            g.group,
            g.offset,
            g.index,
            g.word,
        ),
    };
    w.u8(kind).u32(group).u32(offset).u32(index).u32(word);
}

fn get_group(r: &mut Reader<'_>) -> Result<Option<Guard>, Error> {
    let (kind, group, offset, index, word) = (r.u8()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?);
    let predicate = match kind {
        0 if (group, offset, index, word) == (0, 0, 0, 0) => return Ok(None),
        1 => Predicate::Nonzero,
        2 => Predicate::Zero,
        3 => Predicate::FloatZero,
        _ => return Err(bad("DXIL inactive group predicate")),
    };
    Ok(Some(Guard {
        group,
        offset,
        index,
        word,
        predicate,
    }))
}

pub(super) fn put(w: &mut Writer, stage: ShaderStage, bindings: &NativeBindings) {
    match bindings {
        NativeBindings::Sm13(meta) => {
            w.u8(SM13_V1);
            crate::native_sm13::encode_metadata(w, meta);
        }
        NativeBindings::OpenGl(meta) => meta.encode(w.u8(OPENGL_V1)),
        NativeBindings::Vulkan(meta) => {
            if meta.has_extensions() {
                meta.encode_v2(w.u8(VULKAN_V2));
            } else {
                meta.encode(w.u8(VULKAN_V1));
            }
        }
        NativeBindings::VulkanProgram(meta) => meta.encode(w.u8(VULKAN_PROGRAM_V1)),
        NativeBindings::Dxil(entries) => {
            let floor_stage = floor_stage(stage, entries);
            let mut links = Writer::default();
            for (i, e) in entries.iter().enumerate() {
                let states = e
                    .packed_samplers
                    .as_deref()
                    .or(e.cube_samplers.as_deref())
                    .or_else(|| {
                        (!e.heap_lod_samplers.is_empty()).then_some(e.heap_lod_samplers.as_ref())
                    });
                if let Some(states) = states {
                    links.u64(i as u64).u64(states.len() as u64);
                    if e.packed_samplers.is_some() {
                        links.u32(!packed_param(e, floor_stage));
                    }
                    for &s in states {
                        // A damaged link must not redirect the proof to a
                        // different, otherwise compatible sampler row.
                        links.u32(s).u32(!s);
                    }
                }
            }
            let wrapper = link_tag(entries);
            if let Some(tag) = wrapper {
                w.u8(tag).bytes(&links.buf);
            }
            let tag = if entries.iter().any(|e| e.indexed_draw.is_some()) {
                DXIL_INDEXED_DRAW
            } else if let Some(tag) = inactive_tag(entries) {
                tag
            } else if entries.iter().any(il::ResourceAccess::guarded_heap) {
                DXIL_INDEXED_HEAP
            } else if entries.iter().any(|e| e.guarded_texture) {
                DXIL_INDEXED_TEXTURE
            } else if entries.iter().any(|e| e.guarded_raw) {
                DXIL_INDEXED_RAW
            } else if entries.iter().any(|e| e.mip_guard.is_some()) {
                DXIL_V7
            } else if entries.iter().any(|e| e.raster_ordered) {
                DXIL_V6
            } else if entries.iter().any(|e| e.root_index.is_some()) {
                DXIL_V5
            } else if entries.iter().any(|e| e.counter || e.globally_coherent) {
                DXIL_V4
            } else {
                DXIL_V3
            };
            w.u8(tag).u64(entries.len() as u64);
            for e in entries {
                let (kind, param) = match e.kind {
                    // Never silently discard a conflicting link on encode.
                    // Kind zero is invalid in every DXIL binding version.
                    k if (e.guarded_raw && k != K::Raw)
                        || (e.float16_filter && e.packed_samplers.is_none())
                        || (e.fractional_lod
                            && (e.packed_samplers.is_none() || e.heap_lod_samplers.is_empty()))
                        || (tag == DXIL_INDEXED_DRAW && e.inactive.is_some())
                        || (tag != DXIL_V7 && e.mip_guard.is_some()) =>
                    {
                        (0, 0)
                    }
                    _ if e.packed_samplers.is_some() => {
                        (PACKED_IMAGE, packed_param(e, floor_stage))
                    }
                    k if e.cube_samplers.is_some() && e.heap_lod_samplers.is_empty() => match k {
                        K::TextureCube { component: 9 } => (CUBE_IMAGE, 5),
                        K::TextureCubeArray { component: 9 } => (CUBE_IMAGE, 9),
                        _ => (0, 0),
                    },
                    _ if e.cube_samplers.is_some() => (0, 0),
                    k if !e.heap_lod_samplers.is_empty() => match k {
                        K::Texture2d { component: 9 } => (lod_image(wrapper), 2),
                        K::Texture2dArray { component: 9 } => (lod_image(wrapper), 7),
                        _ => (0, 0),
                    },
                    K::Texture1d { component } => (1, component),
                    K::Texture2d { component } => (2, component),
                    K::Texture3d { component } => (4, component),
                    K::TextureCube { component } => (5, component),
                    K::Texture1dArray { component } => (6, component),
                    K::Texture2dArray { component } => (7, component),
                    K::TextureCubeArray { component } => (9, component),
                    K::TypedBuffer { component } => (10, component),
                    K::Raw => (11, u32::from(e.guarded_raw)),
                    K::Structured { stride } => (12, stride),
                    K::ConstantBuffer { bytes } => (13, bytes),
                    K::Sampler if e.sampler_lod == il::SamplerLod::DimensionAware => {
                        (SAMPLER_WITH_FOOTPRINT, DIMENSIONAL)
                    }
                    K::Sampler if e.sampler_lod.has_footprint() => (SAMPLER_WITH_FOOTPRINT, 0),
                    K::Sampler if e.instruction_clamp.is_some() => (SAMPLER_WITH_LIMITS, 0),
                    K::Sampler => (14, 0),
                    K::AccelerationStructure => (16, 0),
                };
                w.u32(e.class as u32)
                    .u32(e.space)
                    .u32(e.register)
                    .u8(kind)
                    .u32(param);
                match e.binding {
                    B::Root { offset } => location(w, L::RootDescriptor { offset }),
                    B::Constants { offset, words } => location(w, L::Constants { offset, words }),
                    B::Table { offset, index } => location(w, L::Table { offset, index }),
                    B::StaticSampler { offset, index } => {
                        location(w, L::StaticSampler { offset, index })
                    }
                    B::Heap { index } => {
                        let tag = if e.guarded_heap() { GUARDED_HEAP_LOCATION } else { 5 };
                        w.u8(tag).u32(0).u32(index);
                    }
                }
                w.u8(e.read as u8
                    | (e.write as u8) << 1
                    | (e.sampled as u8) << 2
                    | (e.texel_load as u8) << 3
                    | (e.index_value.is_some() as u8) << 4
                    | (e.nonuniform as u8) << 5
                    | (e.atomic as u8) << 6
                    | (e.guarded_texture as u8) << 7)
                    .u32(e.count.unwrap_or(0))
                    .u32(e.index_value.unwrap_or(0))
                    .u32(e.flags)
                    .u8(e.comparison as u8
                        | (e.zero_bias as u8) << 1
                        | match e.instruction_clamp {
                            None => 0,
                            Some(false) => 32,
                            Some(true) => 64,
                        }
                        | match e.sampler_lod {
                            il::SamplerLod::Unknown => 0,
                            il::SamplerLod::Explicit => 4,
                            il::SamplerLod::Implicit => 8,
                            il::SamplerLod::InstructionBias => 16,
                            il::SamplerLod::Gradient => FOOTPRINT | 4,
                            il::SamplerLod::ImplicitGradient => FOOTPRINT | 8,
                            il::SamplerLod::BiasedGradient => FOOTPRINT | 16,
                            il::SamplerLod::DimensionAware => FOOTPRINT | ALL_LOD_OPS,
                        });
                if tag >= DXIL_V4 {
                    let directory = if matches!(tag, DXIL_INDEXED_TEXTURE | DXIL_INDEXED_DRAW | DXIL_INDEXED_HEAP) {
                        (e.guarded_raw as u8) << 3 | (e.guarded_texture as u8) << 4
                    } else {
                        0
                    };
                    let draw = match e.indexed_draw {
                        None => 0,
                        Some(crate::ShaderStage::Mesh) => 1,
                        Some(crate::ShaderStage::Fragment) => 2,
                        Some(crate::ShaderStage::Vertex) => 3,
                        Some(_) => 7, // invalid, never silently weaken it
                    };
                    w.u8(e.counter as u8
                        | (e.globally_coherent as u8) << 1
                        | (e.raster_ordered as u8) << 2
                        | directory | draw << 5);
                }
                if tag >= DXIL_V5 {
                    if let Some(p) = e.root_index {
                        w.u32(p.offset).u8(p.shift).u32(p.mask).u32(p.add);
                    } else {
                        // A real root word is aligned.
                        w.u32(u32::MAX).u8(0).u32(0).u32(0);
                    }
                }
            }
            if tag == DXIL_V8 {
                let g = entries.iter().find_map(|e| e.inactive).unwrap();
                w.u32(g.offset)
                    .u32(g.index)
                    .u32(g.word)
                    .u8((g.predicate == Predicate::Zero) as u8);
                for e in entries {
                    w.u8(e.inactive.is_some() as u8);
                }
            }
            if tag == DXIL_INACTIVE_GROUPS {
                for e in entries {
                    put_group(w, e.inactive);
                }
            }
            if tag == DXIL_V7 {
                for (i, e) in entries.iter().enumerate() {
                    let Some(g) = e.mip_guard else { continue };
                    w.u32(i as u32);
                    match g.sampler {
                        B::Table { offset, index } => location(w, L::Table { offset, index }),
                        B::StaticSampler { offset, index } => location(w, L::StaticSampler { offset, index }),
                        _ => { w.u8(255).u32(0).u32(0); }
                    }
                    match g.level {
                        mip::Level::Fixed(n) => w.u8(0).u32(0).u32(n),
                        mip::Level::RootCbv { offset, word } => w.u8(1).u32(offset).u32(word),
                    };
                }
            }
        }
        NativeBindings::Dxbc(entries) => {
            w.u8(DXBC_V1).u64(entries.len() as u64);
            for e in entries {
                let (kind, param) = match e.resource {
                    R::ConstantBuffer { vectors } => (0, vectors),
                    R::RawBuffer => (1, 0),
                    R::StructuredBuffer { stride } => (2, stride),
                    R::TypedBuffer(t) => (3, scalar(t)),
                    R::Texture2D(t) => (4, scalar(t)),
                    R::Texture2DArray(t) => (5, scalar(t)),
                    R::TextureCube(t) => (7, scalar(t)),
                    R::Sampler => (6, 0),
                };
                // Kind 8/9/10 proves a float SRV with checked ordinary
                // samples. The mask and its complement fit the former
                // scalar parameter. Keep the original kind on re-export.
                let (kind, param) = match (kind, param, e.filter_samplers) {
                    (k @ (4 | 5 | 7), 0, Some(mask)) => {
                        let k = if k == 7 { 10 } else { k + 4 };
                        (k, token_filter(k, stage, mask))
                    }
                    (_, _, Some(_)) => (255, 0),
                    (k, p, None) => (k, p),
                };
                w.u32(e.class as u32).u32(e.register).u8(kind).u32(param);
                location(w, e.location);
                w.u8(
                    e.read as u8
                        | (e.write as u8) << 1
                        | (e.counter as u8) << 2
                        | (e.comparison as u8) << 3
                        | (e.atomic as u8) << 4,
                );
            }
        }
    }
}

fn class(r: &mut Reader<'_>) -> Result<DescriptorRangeType, Error> {
    DescriptorRangeType::from_raw(r.u32()?).ok_or_else(|| bad("binding class"))
}

fn dxil(
    r: &mut Reader<'_>,
    version: u8,
    row: usize,
    wrapper: Option<u8>,
    links: &mut Reader<'_>,
    floor_stage: &mut Option<u32>,
) -> Result<il::ResourceAccess, Error> {
    let (class, space, register) = (class(r)?, r.u32()?, r.u32()?);
    let kind_tag = r.u8()?;
    let param = r.u32()?;
    let mut heap_lod_samplers = Box::default();
    let mut cube_samplers = None;
    let mut packed_samplers = None;
    let mut float16_filter = false;
    let mut fractional_lod = false;
    let kind = match (kind_tag, param) {
        (HEAP_LOD_IMAGE | VIEW_LOD_IMAGE, 2 | 7) | (CUBE_IMAGE, 5 | 9) | (PACKED_IMAGE, _)
            if version >= DXIL_V3 =>
        {
            if (kind_tag == PACKED_IMAGE) != (wrapper == Some(DXIL_PACKED_FILTER)) {
                return Err(bad("DXIL packed image marker"));
            }
            if !matches!(kind_tag, CUBE_IMAGE | PACKED_IMAGE) && kind_tag != lod_image(wrapper) {
                return Err(bad("DXIL resource minimum marker"));
            }
            if links.u64()? != row as u64 {
                return Err(bad("DXIL linked image row"));
            }
            let n = usize::try_from(links.u64()?).map_err(|_| bad("DXIL sampler link count"))?;
            if kind_tag == PACKED_IMAGE && links.u32()? != !param {
                return Err(bad("DXIL packed image shape"));
            }
            let floor = kind_tag == PACKED_IMAGE && param & WITH_FLOOR != 0;
            float16_filter = kind_tag == PACKED_IMAGE && param & WITH_HALF != 0;
            fractional_lod = kind_tag == PACKED_IMAGE && param & WITH_FRACTIONAL_LOD != 0;
            let stage = (param & !(WITH_HALF | WITH_FRACTIONAL_LOD)) >> 9;
            if (floor && floor_stage.replace(stage).is_some_and(|old| old != stage))
                || (!floor && stage != 0)
            {
                return Err(bad("DXIL resource minimum stage"));
            }
            if (n == 0 && (floor || !matches!(kind_tag, CUBE_IMAGE | PACKED_IMAGE)))
                || n > links.remaining() / 8
            {
                return Err(bad("DXIL sampler link count"));
            }
            let states: Box<[u32]> = (0..n)
                .map(|_| {
                    let s = links.u32()?;
                    if links.u32()? != !s {
                        return Err(bad("DXIL sampler link row"));
                    }
                    Ok(s)
                })
                .collect::<Result<_, Error>>()?;
            if kind_tag == PACKED_IMAGE {
                if floor {
                    heap_lod_samplers = states.clone();
                }
                packed_samplers = Some(states);
            } else if kind_tag == CUBE_IMAGE {
                cube_samplers = Some(states);
            } else {
                heap_lod_samplers = states;
            }
            let component = if kind_tag == PACKED_IMAGE {
                match (param >> 4) & 15 {
                    c @ (9 | 13 | 14) => c,
                    _ => return Err(bad("DXIL packed image component")),
                }
            } else {
                9
            };
            match param & 15 {
                1 => K::Texture1d { component },
                2 => K::Texture2d { component },
                4 => K::Texture3d { component },
                5 => K::TextureCube { component },
                6 => K::Texture1dArray { component },
                7 => K::Texture2dArray { component },
                9 => K::TextureCubeArray { component },
                _ => return Err(bad("DXIL packed image kind")),
            }
        }
        // Previously unassigned tags. Old readers reject them as unknown.
        (1, component) if version >= DXIL_V3 => K::Texture1d { component },
        (2, component) => K::Texture2d { component },
        (4, component) => K::Texture3d { component },
        (5, component) => K::TextureCube { component },
        (6, component) if version >= DXIL_V3 => K::Texture1dArray { component },
        (7, component) => K::Texture2dArray { component },
        (9, component) => K::TextureCubeArray { component },
        (10, component) => K::TypedBuffer { component },
        (11, 0) => K::Raw,
        (11, 1) if matches!(version, DXIL_INDEXED_RAW | DXIL_INDEXED_TEXTURE | DXIL_INDEXED_DRAW) => K::Raw,
        (12, stride) => K::Structured { stride },
        (13, bytes) => K::ConstantBuffer { bytes },
        (14, 0) => K::Sampler,
        (SAMPLER_WITH_LIMITS | SAMPLER_WITH_FOOTPRINT, 0) if version >= DXIL_V3 => K::Sampler,
        (SAMPLER_WITH_FOOTPRINT, DIMENSIONAL) if version >= DXIL_V3 => K::Sampler,
        (16, 0) => K::AccelerationStructure,
        _ => return Err(bad("DXIL binding kind")),
    };
    let (tag, offset, index) = (r.u8()?, r.u32()?, r.u32()?);
    let binding = if version != DXIL_V1 && matches!(tag, 5 | GUARDED_HEAP_LOCATION) && offset == 0 {
        B::Heap { index }
    } else {
        match decode_location(tag, offset, index)? {
            L::RootDescriptor { offset } => B::Root { offset },
            L::Constants { offset, words } => B::Constants { offset, words },
            L::Table { offset, index } => B::Table { offset, index },
            L::StaticSampler { offset, index } => B::StaticSampler { offset, index },
            L::Linear { .. } => return Err(bad("linear DXIL binding")),
        }
    };
    let access = r.u8()?;
    let atomic = access & 64 != 0;
    let allowed = match version {
        DXIL_V1 => 15,
        DXIL_INDEXED_TEXTURE | DXIL_INDEXED_DRAW | DXIL_INDEXED_HEAP => 255,
        _ => 127,
    };
    if access & !allowed != 0
        || atomic && (class != DescriptorRangeType::Uav || access & 3 != 3)
    {
        return Err(bad("DXIL access flags"));
    }
    let (count, index_value, flags) = if version == DXIL_V1 {
        // Old records never contained an array or direct heap. They also
        // did not record stability. Require late inspection conservatively.
        let flags = match binding {
            B::Root { .. } => flags::ROOT_DESCRIPTOR_V1_0_DEFAULT,
            B::Table { .. } if class == DescriptorRangeType::Sampler => {
                flags::RANGE_V1_0_DEFAULT_SAMPLER
            }
            B::Table { .. } => flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV,
            _ => 0,
        };
        (Some(1), None, flags)
    } else {
        let (n, value, flags) = (r.u32()?, r.u32()?, r.u32()?);
        let count = (n != 0).then_some(n);
        let index_value = (access & 16 != 0).then_some(value);
        if index_value.is_none() && (value != 0 || count != Some(1) && access & 15 != 0) {
            return Err(bad("DXIL constant selection"));
        }
        if count.is_some_and(|n| index.checked_add(n - 1).is_none()) {
            return Err(bad("DXIL descriptor span"));
        }
        if matches!(binding, B::Heap { .. }) {
            if space != u32::MAX
                || register != u32::MAX
                || flags != flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV
            {
                return Err(bad("DXIL direct heap"));
            }
        } else if count.is_some_and(|n| register.checked_add(n - 1).is_none())
            || !matches!(binding, B::Table { .. }) && (count != Some(1) || index_value.is_some())
        {
            return Err(bad("DXIL register span"));
        }
        (count, index_value, flags)
    };
    let requirements = if version >= DXIL_V3 {
        r.u8()?
    } else {
        0
    };
    let comparison = requirements & 1 != 0;
    let zero_bias = requirements & 2 != 0;
    let sampler = class == DescriptorRangeType::Sampler && kind == K::Sampler;
    let depth = class == DescriptorRangeType::Srv && kind.supports_depth();
    // Missing bits include v1/v2 and old v3+ entries. Preserve Unknown on
    // re-encode. Dropping a proof cannot grant permission to apply bias.
    let sampler_lod = match (requirements & FOOTPRINT != 0, requirements & ALL_LOD_OPS) {
        (false, 0) => il::SamplerLod::Unknown,
        (false, 4) if sampler => il::SamplerLod::Explicit,
        (false, 8) if sampler => il::SamplerLod::Implicit,
        (false, 16) if sampler && !comparison => il::SamplerLod::InstructionBias,
        (true, 4) if sampler && !comparison => il::SamplerLod::Gradient,
        (true, 8) if sampler => il::SamplerLod::ImplicitGradient,
        (true, 16) if sampler && !comparison => il::SamplerLod::BiasedGradient,
        (true, ALL_LOD_OPS) if sampler => il::SamplerLod::DimensionAware,
        _ => return Err(bad("DXIL sampler LOD requirement")),
    };
    let instruction_clamp = match requirements & 96 {
        0 => None,
        32 if sampler_lod != il::SamplerLod::Unknown => Some(false),
        64 if sampler_lod != il::SamplerLod::Unknown
            && !comparison
            && (sampler_lod != il::SamplerLod::Explicit || zero_bias) =>
        {
            Some(true)
        }
        _ => return Err(bad("DXIL instruction clamp requirement")),
    };
    if matches!(kind_tag, SAMPLER_WITH_LIMITS | SAMPLER_WITH_FOOTPRINT)
        != instruction_clamp.is_some()
        || (kind_tag == SAMPLER_WITH_FOOTPRINT) != sampler_lod.has_footprint()
        || (kind_tag == SAMPLER_WITH_FOOTPRINT && param == DIMENSIONAL)
            != (sampler_lod == il::SamplerLod::DimensionAware)
        || comparison && !(sampler || depth)
        || zero_bias && (!sampler || comparison || sampler_lod.has_footprint())
    {
        return Err(bad("DXIL sampling requirements"));
    }
    let uav = if version >= DXIL_V4 { r.u8()? } else { 0 };
    let guarded_raw = (kind_tag, param) == (11, 1);
    let guarded_texture = access & 128 != 0;
    if (tag == GUARDED_HEAP_LOCATION) != (guarded_texture && matches!(binding, B::Heap { .. }))
        || tag == GUARDED_HEAP_LOCATION && version != DXIL_INDEXED_HEAP
    {
        return Err(bad("DXIL guarded heap location"));
    }
    let indexed_draw = match (version, guarded_raw || guarded_texture, uav >> 5) {
        (DXIL_INDEXED_DRAW, true, 1) => Some(crate::ShaderStage::Mesh),
        (DXIL_INDEXED_DRAW, true, 2) => Some(crate::ShaderStage::Fragment),
        (DXIL_INDEXED_DRAW, true, 3) => Some(crate::ShaderStage::Vertex),
        (DXIL_INDEXED_DRAW, true, _) => return Err(bad("missing indexed draw stage")),
        (_, _, 0) => None,
        _ => return Err(bad("unexpected indexed draw stage")),
    };
    let directory = if matches!(version, DXIL_INDEXED_TEXTURE | DXIL_INDEXED_DRAW | DXIL_INDEXED_HEAP) {
        (guarded_raw as u8) << 3 | (guarded_texture as u8) << 4
    } else {
        0
    };
    if uav & !(if version >= DXIL_V6 { 7 } else { 3 }) & 31 != directory {
        return Err(bad("DXIL UAV flags"));
    }
    let root_index = if version >= DXIL_V5 {
        match (r.u32()?, r.u8()?, r.u32()?, r.u32()?) {
            (u32::MAX, 0, 0, 0) => None,
            (offset, shift, mask, add) => {
                let p = il::RootIndex {
                    offset,
                    shift,
                    mask,
                    add,
                };
                if !p.valid()
                    || index_value.is_none()
                    || !matches!(binding, B::Table { .. } | B::Heap { .. })
                {
                    return Err(bad("DXIL root index"));
                }
                Some(p)
            }
        }
    } else {
        None
    };
    let record = il::ResourceAccess {
        root_index,
        mip_guard: None,
        inactive: None,
        guarded_raw,
        guarded_texture,
        indexed_draw,
        counter: uav & 1 != 0,
        globally_coherent: uav & 2 != 0,
        raster_ordered: uav & 4 != 0,
        comparison,
        zero_bias,
        sampler_lod,
        instruction_clamp,
        heap_lod_samplers,
        fractional_lod,
        cube_samplers,
        packed_samplers,
        float16_filter,
        class,
        space,
        register,
        kind,
        binding,
        count,
        index_value,
        nonuniform: access & 32 != 0,
        flags,
        read: access & 1 != 0,
        write: access & 2 != 0,
        sampled: access & 4 != 0,
        texel_load: access & 8 != 0,
        atomic,
    };
    if let K::Texture1d { component } | K::Texture1dArray { component } = kind {
        let srv = class == DescriptorRangeType::Srv;
        if !matches!(component, 4 | 5 | 9 | 13 | 14)
            || !matches!(binding, B::Table { .. } | B::Heap { .. })
            || !(srv || class == DescriptorRangeType::Uav)
            || atomic && !matches!(component, 4 | 5)
            || srv && record.write
            || record.sampled && (!srv || !matches!(component, 9 | 13 | 14))
            || (record.sampled || record.texel_load) && !record.read
            || comparison && !record.sampled
        {
            return Err(bad("DXIL 1D texture contract"));
        }
    }
    record
        .check_uav_requirements()
        .map_err(|_| bad("DXIL UAV requirements"))?;
    Ok(record)
}

fn dxbc(r: &mut Reader<'_>, stage: ShaderStage) -> Result<bc::Binding, Error> {
    let (class, register) = (class(r)?, r.u32()?);
    let mut filter_samplers = None;
    let resource = match (r.u8()?, r.u32()?) {
        (0, vectors) => R::ConstantBuffer { vectors },
        (1, 0) => R::RawBuffer,
        (2, stride) => R::StructuredBuffer { stride },
        (3, n) => R::TypedBuffer(read_scalar(n)?),
        (4, n) => R::Texture2D(read_scalar(n)?),
        (5, n) => R::Texture2DArray(read_scalar(n)?),
        (7, n) => R::TextureCube(read_scalar(n)?),
        (6, 0) => R::Sampler,
        (k @ 8..=10, bits) if bits == token_filter(k, stage, bits as u16) => {
            filter_samplers = Some(bits as u16);
            match k {
                8 => R::Texture2D(Scalar::Float),
                9 => R::Texture2DArray(Scalar::Float),
                _ => R::TextureCube(Scalar::Float),
            }
        }
        _ => return Err(bad("DXBC binding kind")),
    };
    let location = read_location(r)?;
    let flags = r.u8()?;
    if flags & !31 != 0 {
        return Err(bad("DXBC access flags"));
    }
    let read = flags & 1 != 0;
    let write = flags & 2 != 0;
    let counter = flags & 4 != 0;
    let comparison = flags & 8 != 0;
    let atomic = flags & 16 != 0;
    if counter
        && (!matches!(
            stage,
            ShaderStage::Compute | ShaderStage::Vertex | ShaderStage::Fragment
        ) || class != DescriptorRangeType::Uav
            || !matches!(
                resource,
                R::StructuredBuffer { stride }
                    if (4..=2048).contains(&stride) && stride % 4 == 0 && stride != 256
            )
            || !matches!(location, L::Table { .. } | L::Linear { .. })
            || !(read || write))
    {
        return Err(bad("DXBC UAV counter contract"));
    }
    if comparison
        && (!read
            || write
            || filter_samplers.is_some()
            || !(class == DescriptorRangeType::Sampler && resource == R::Sampler
                || class == DescriptorRangeType::Srv
                    && matches!(
                        resource,
                        R::Texture2D(Scalar::Float)
                            | R::Texture2DArray(Scalar::Float)
                            | R::TextureCube(Scalar::Float)
                    )))
    {
        return Err(bad("DXBC comparison sampling contract"));
    }
    if atomic
        && (class != DescriptorRangeType::Uav
            || !matches!(resource, R::RawBuffer | R::StructuredBuffer { .. })
            || !read
            || !write)
    {
        return Err(bad("DXBC atomic buffer contract"));
    }
    Ok(bc::Binding {
        class,
        register,
        resource,
        location,
        read,
        write,
        counter,
        comparison,
        atomic,
        filter_samplers,
    })
}

pub(super) fn get(
    r: &mut Reader<'_>,
    producer: ShaderProducer,
    stage: ShaderStage,
) -> Result<NativeBindings, Error> {
    let tag = r.u8()?;
    if tag == SM13_V1 && producer == ShaderProducer::NativeSm13 {
        return Ok(NativeBindings::Sm13(Box::new(
            crate::native_sm13::decode_metadata(r)?,
        )));
    }
    if tag == OPENGL_V1 && producer == ShaderProducer::Naga {
        return crate::spirv_metal::opengl::StageMetadata::decode(r)
            .map(Box::new).map(NativeBindings::OpenGl);
    }
    if matches!(tag, VULKAN_V1 | VULKAN_V2) && producer == ShaderProducer::Naga {
        return crate::spirv_metal::vulkan::StageMetadata::decode_version(r, stage, tag == VULKAN_V2)
            .map(Box::new).map(NativeBindings::Vulkan);
    }
    if tag == VULKAN_PROGRAM_V1 && producer == ShaderProducer::Naga {
        return crate::spirv_metal::vulkan::ProgramMetadata::decode(r)
            .map(Box::new)
            .map(NativeBindings::VulkanProgram);
    }
    let wrapper = (matches!(
        tag,
        DXIL_HEAP_LOD | DXIL_CUBE_FILTER | DXIL_VIEW_LOD | DXIL_PACKED_FILTER
    ) && producer == ShaderProducer::NativeDxil)
        .then_some(tag);
    let (tag, mut links) = if wrapper.is_some() {
        let bytes = r.bytes()?;
        if bytes.is_empty() {
            return Err(bad("empty DXIL sampler links"));
        }
        (r.u8()?, Reader::new(bytes))
    } else {
        (tag, Reader::new(&[]))
    };
    let n = usize::try_from(r.u64()?).map_err(|_| bad("binding count"))?;
    let size = match (tag, producer) {
        (DXIL_V1, ShaderProducer::NativeDxil) => 27,
        (DXIL_V2, ShaderProducer::NativeDxil) => 39,
        (DXIL_V3, ShaderProducer::NativeDxil) => 40,
        (DXIL_V4, ShaderProducer::NativeDxil) => 41,
        (DXIL_V5 | DXIL_V6 | DXIL_V7 | DXIL_INDEXED_RAW | DXIL_INDEXED_TEXTURE | DXIL_INDEXED_DRAW | DXIL_INDEXED_HEAP, ShaderProducer::NativeDxil) => 54,
        (DXIL_V8, ShaderProducer::NativeDxil) => 55,
        (DXIL_INACTIVE_GROUPS, ShaderProducer::NativeDxil) => 54 + GROUP_BYTES,
        (DXBC_V1, ShaderProducer::NativeDxbc) => 23,
        _ => return Err(bad("binding producer")),
    };
    let extra = match tag {
        DXIL_V7 => MIP_BYTES,
        DXIL_V8 => INACTIVE_BYTES,
        _ => 0,
    };
    if n.checked_mul(size).and_then(|x| x.checked_add(extra)) != Some(r.remaining()) {
        return Err(bad("binding record length"));
    }
    Ok(if tag != DXBC_V1 {
        let mut stored_stage = None;
        let mut entries = (0..n)
            .map(|i| dxil(r, tag, i, wrapper, &mut links, &mut stored_stage))
            .collect::<Result<Vec<_>, _>>()?;
        if tag == DXIL_INDEXED_RAW && !matches!(il::indexed_raw::contract(&entries), Ok(Some(_))) {
            return Err(bad("DXIL indexed raw contract"));
        }
        if tag == DXIL_INDEXED_TEXTURE
            && !matches!(il::indexed::texture_range(&entries), Ok(Some(_)))
        {
            return Err(bad("DXIL indexed texture contract"));
        }
        if tag == DXIL_INDEXED_DRAW && !matches!(il::indexed::contract(&entries), Ok(Some(_))) {
            return Err(bad("DXIL indexed draw contract"));
        }
        if tag == DXIL_INDEXED_HEAP
            && (stage != ShaderStage::Compute
                || !matches!(il::indexed::contract(&entries), Ok(Some(a)) if a.guarded_heap()))
        {
            return Err(bad("DXIL indexed heap contract"));
        }
        if tag == DXIL_V7 {
            let row = r.u32()? as usize;
            let sampler = match read_location(r)? {
                L::Table { offset, index } => B::Table { offset, index },
                L::StaticSampler { offset, index } => B::StaticSampler { offset, index },
                _ => return Err(bad("DXIL mip sampler")),
            };
            let level = match (r.u8()?, r.u32()?, r.u32()?) {
                (0, 0, n) => mip::Level::Fixed(n),
                (1, offset, word) => mip::Level::RootCbv { offset, word },
                _ => return Err(bad("DXIL mip level")),
            };
            entries.get_mut(row).ok_or_else(|| bad("DXIL mip row"))?.mip_guard =
                Some(mip::Guard { sampler, level });
            mip::contract(&entries).map_err(|_| bad("DXIL mip projection contract"))?;
        }
        if tag == DXIL_V8 {
            let g = Guard {
                group: 0,
                offset: r.u32()?,
                index: r.u32()?,
                word: r.u32()?,
                predicate: match r.u8()? {
                    0 => Predicate::Nonzero,
                    1 => Predicate::Zero,
                    _ => return Err(bad("DXIL inactive predicate")),
                },
            };
            for e in &mut entries {
                e.inactive = match r.u8()? {
                    0 => None,
                    1 => Some(g),
                    _ => return Err(bad("DXIL inactive membership")),
                };
            }
        }
        if tag == DXIL_INACTIVE_GROUPS {
            for e in &mut entries {
                e.inactive = get_group(r)?;
            }
        }
        if matches!(tag, DXIL_V8 | DXIL_INACTIVE_GROUPS)
            && (inactive_tag(&entries) != Some(tag) || il::inactive::contract(&entries).is_err())
        {
            return Err(bad("DXIL inactive SRV contract"));
        }
        if tag == DXIL_V4 && !entries.iter().any(|e| e.counter || e.globally_coherent) {
            return Err(bad("empty DXIL UAV requirements"));
        }
        if tag == DXIL_V6 {
            if !entries.iter().any(|e| e.raster_ordered) {
                return Err(bad("empty DXIL raster order contract"));
            }
            il::validate_ordered_bindings(&entries)
                .map_err(|_| bad("DXIL raster order contract"))?;
        }
        if tag >= DXIL_V5 {
            let mut proofs = entries.iter().filter_map(|e| e.root_index).peekable();
            if (tag == DXIL_V5 && proofs.peek().is_none())
                || !proofs.all(|p| p.has_source(&entries))
            {
                return Err(bad("missing DXIL inline root index source"));
            }
        }
        if links.remaining() != 0
            || wrapper != link_tag(&entries)
            || stored_stage.unwrap_or_default() != floor_stage(stage, &entries)
            || il::heap_lod::contract(&entries).is_err()
        {
            return Err(bad("DXIL resource minimum links"));
        }
        if il::packed_filter::contract(&entries).is_err() {
            return Err(bad("DXIL packed filter links"));
        }
        NativeBindings::Dxil(entries)
    } else {
        let rows = (0..n)
            .map(|_| dxbc(r, stage))
            .collect::<Result<Vec<_>, _>>()?;
        bc::check_filter_links(&rows).map_err(|_| bad("DXBC filter links"))?;
        NativeBindings::Dxbc(rows)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(w: &mut Writer, bindings: &NativeBindings) {
        super::put(w, S::Fragment, bindings);
    }

    fn decode(data: &[u8]) -> Result<NativeBindings, Error> {
        get(&mut Reader::new(data), ShaderProducer::NativeDxil, S::Fragment)
    }

    use crate::{wire, CompiledShader, ShaderReflection, ShaderStage as S, StageInfo};

    #[test]
    fn dxbc_uav_counter_wire_round_trip_and_validation() {
        let valid = bc::Binding {
            class: DescriptorRangeType::Uav,
            register: 0,
            resource: R::StructuredBuffer { stride: 16 },
            location: L::Table { offset: 8, index: 3 },
            read: true,
            write: true,
            counter: true,
            comparison: false,
            atomic: false,
            filter_samplers: None,
        };
        let encode = |stage: S, rows: &[bc::Binding]| {
            let mut w = Writer::default();
            super::put(&mut w, stage, &NativeBindings::Dxbc(rows.to_vec()));
            w.buf
        };
        let bytes = encode(S::Compute, &[valid.clone()]);
        assert_eq!(*bytes.last().unwrap(), 7);
        for stage in [S::Compute, S::Vertex, S::Fragment] {
            let decoded = get(&mut Reader::new(&bytes), ShaderProducer::NativeDxbc, stage).unwrap();
            assert_eq!(decoded, NativeBindings::Dxbc(vec![valid.clone()]));
        }
        // Linked pre-raster stages still reject counters.
        assert!(get(&mut Reader::new(&bytes), ShaderProducer::NativeDxbc, S::Geometry).is_err());
        assert!(get(&mut Reader::new(&bytes), ShaderProducer::NativeDxbc, S::Hull).is_err());
        // Non-counter entries keep bit 2 clear.
        let plain = bc::Binding { counter: false, ..valid.clone() };
        assert_eq!(*encode(S::Compute, &[plain.clone()]).last().unwrap(), 3);
        // Atomic and comparison flags round-trip in bits 3 and 4.
        let atomic = bc::Binding { atomic: true, ..plain.clone() };
        let abytes = encode(S::Compute, &[atomic.clone()]);
        assert_eq!(*abytes.last().unwrap(), 3 | 16);
        assert_eq!(
            get(&mut Reader::new(&abytes), ShaderProducer::NativeDxbc, S::Compute).unwrap(),
            NativeBindings::Dxbc(vec![atomic])
        );
        let cmp_tex = bc::Binding {
            class: DescriptorRangeType::Srv,
            register: 0,
            resource: R::Texture2D(Scalar::Float),
            location: L::Linear { offset: 0 },
            read: true,
            write: false,
            counter: false,
            comparison: true,
            atomic: false,
            filter_samplers: None,
        };
        let cmp_sam = bc::Binding {
            class: DescriptorRangeType::Sampler,
            resource: R::Sampler,
            location: L::Linear { offset: 24 },
            ..cmp_tex.clone()
        };
        let cbytes = encode(S::Fragment, &[cmp_tex.clone(), cmp_sam.clone()]);
        assert_eq!(*cbytes.last().unwrap(), 1 | 8);
        assert_eq!(
            get(&mut Reader::new(&cbytes), ShaderProducer::NativeDxbc, S::Fragment).unwrap(),
            NativeBindings::Dxbc(vec![cmp_tex.clone(), cmp_sam])
        );
        // Invalid counter/atomic/comparison combinations must fail closed.
        for bad_row in [
            bc::Binding { class: DescriptorRangeType::Srv, write: false, ..valid.clone() },
            bc::Binding { resource: R::RawBuffer, ..valid.clone() },
            bc::Binding { resource: R::StructuredBuffer { stride: 256 }, ..valid.clone() },
            bc::Binding { location: L::RootDescriptor { offset: 0 }, ..valid.clone() },
            bc::Binding { read: false, write: false, ..valid },
            bc::Binding { atomic: true, write: false, ..plain.clone() },
            bc::Binding { atomic: true, resource: R::TypedBuffer(Scalar::Uint), ..plain },
            bc::Binding { filter_samplers: Some(0), ..cmp_tex.clone() },
            bc::Binding { write: true, ..cmp_tex },
        ] {
            let raw = encode(S::Compute, &[bad_row]);
            assert!(get(&mut Reader::new(&raw), ShaderProducer::NativeDxbc, S::Compute).is_err());
        }
    }

    #[test]
    fn token_half_links_are_checked_and_old_plans_remain_old() {
        let image = bc::Binding {
            class: DescriptorRangeType::Srv,
            register: 1,
            resource: R::Texture2D(Scalar::Float),
            location: L::Linear { offset: 0 },
            read: true,
            write: false,
            counter: false,
            comparison: false,
            atomic: false,
            filter_samplers: Some(1 << 15),
        };
        let sampler = bc::Binding {
            class: DescriptorRangeType::Sampler,
            register: 15,
            resource: R::Sampler,
            location: L::Linear { offset: 24 },
            filter_samplers: None,
            ..image.clone()
        };
        let encode = |rows: &NativeBindings| {
            let mut w = Writer::default();
            put(&mut w, rows);
            w.buf
        };
        let read =
            |bytes: &[u8], stage| get(&mut Reader::new(bytes), ShaderProducer::NativeDxbc, stage);
        for mask in [None, Some(0), Some(1 << 15)] {
            let rows = NativeBindings::Dxbc(vec![
                bc::Binding {
                    filter_samplers: mask,
                    ..image.clone()
                },
                sampler.clone(),
            ]);
            let bytes = encode(&rows);
            assert_eq!(bytes[17], if mask.is_some() { 8 } else { 4 });
            let restored = read(&bytes, S::Fragment).unwrap();
            assert_eq!(rows, restored);
            assert_eq!(encode(&restored), bytes);
            if mask.is_some() {
                assert!(read(&bytes, S::Compute).is_err());
                for i in 17..22 {
                    let mut broken = bytes.clone();
                    broken[i] ^= 1;
                    assert!(read(&broken, S::Fragment).is_err());
                }
            }
        }
        for register in [0, 16] {
            let rows = NativeBindings::Dxbc(vec![
                image.clone(),
                bc::Binding {
                    register,
                    ..sampler.clone()
                },
            ]);
            assert!(read(&encode(&rows), S::Fragment).is_err());
        }
    }

    fn fragment(bindings: NativeBindings) -> CompiledShader {
        CompiledShader {
            key: 1,
            stage: S::Fragment,
            producer: ShaderProducer::NativeDxil,
            function_name: "ps".into(),
            metallib: vec![1],
            native_bindings: Some(bindings),
            reflection: ShaderReflection {
                stage: S::Fragment,
                function_name: "ps".into(),
                resources: vec![],
                needs_function_constants: false,
                function_constants: vec![],
                info: StageInfo::LinkedFragment {
                    outputs: Default::default(),
                    discards: true,
                },
                json: "{}".into(),
            },
        }
    }

    fn round_trip(s: &CompiledShader) -> Result<CompiledShader, Error> {
        let mut w = Writer::default();
        wire::put_shader(&mut w, s);
        wire::get_shader(&mut Reader::new(&w.buf), 1)
    }

    fn check_ordered_stage(bindings: NativeBindings) {
        let mut shader = fragment(bindings);
        assert_eq!(round_trip(&shader).unwrap(), shader);
        shader.stage = S::Vertex;
        assert!(round_trip(&shader).is_err());
        shader.stage = S::Fragment;
        shader.reflection.stage = S::Compute;
        assert!(round_trip(&shader).is_err());
        shader.reflection.stage = S::Fragment;
        shader.reflection.info = StageInfo::None;
        assert!(round_trip(&shader).is_err());

        let entry = crate::native_dxil::STANDALONE_ORDERED_FRAGMENT_ENTRY;
        shader.function_name = entry.into();
        shader.reflection.function_name = entry.into();
        assert!(round_trip(&shader).is_err());
        shader.reflection.info = StageInfo::OrderedStandaloneFragment {
            inputs: crate::OrderedFragmentInputs { layer: true, viewport: false, primitive_base: false },
            outputs: Default::default(),
            discards: false,
        };
        assert_eq!(round_trip(&shader).unwrap(), shader);
        shader.stage = S::Vertex;
        assert!(round_trip(&shader).is_err());
        shader.stage = S::Fragment;
        shader.reflection.stage = S::Vertex;
        assert!(round_trip(&shader).is_err());
        shader.reflection.stage = S::Fragment;
        shader.function_name = "ps".into();
        assert!(round_trip(&shader).is_err());
        shader.function_name = entry.into();
        shader.reflection.function_name = "ps".into();
        assert!(round_trip(&shader).is_err());
        shader.reflection.function_name = entry.into();
        shader.native_bindings = Some(NativeBindings::Dxil(vec![]));
        assert!(round_trip(&shader).is_err());
        shader.native_bindings = None;
        assert!(round_trip(&shader).is_err());
    }

    fn table() -> il::ResourceAccess {
        il::ResourceAccess {
            class: DescriptorRangeType::Srv,
            space: 7,
            register: 3,
            kind: K::Raw,
            binding: B::Table {
                offset: 16,
                index: 5,
            },
            count: Some(4),
            index_value: Some(12),
            root_index: None,
            mip_guard: None,
            inactive: None,
            guarded_raw: false,
            guarded_texture: false,
            indexed_draw: None,
            nonuniform: true,
            flags: 0x10000,
            read: true,
            write: false,
            sampled: false,
            texel_load: false,
            comparison: false,
            zero_bias: false,
            sampler_lod: Default::default(),
            instruction_clamp: None,
            heap_lod_samplers: Box::default(),
            fractional_lod: false,
            cube_samplers: None,
            packed_samplers: None,
            float16_filter: false,
            atomic: false,
            counter: false,
            globally_coherent: false,
            raster_ordered: false,
        }
    }

    #[test]
    fn packed_cube_links_are_stage_local_and_survive_other_extensions() {
        let cube = il::ResourceAccess {
            kind: K::TextureCube { component: 9 },
            sampled: true,
            ..table()
        };
        let sampler = il::ResourceAccess {
            class: DescriptorRangeType::Sampler,
            kind: K::Sampler,
            sampled: false,
            instruction_clamp: Some(false),
            sampler_lod: il::SamplerLod::ImplicitGradient,
            ..table()
        };
        let heap = il::ResourceAccess {
            binding: B::Heap { index: 0 },
            space: u32::MAX,
            register: u32::MAX,
            flags: flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV,
            nonuniform: false,
            ..sampler.clone()
        };
        let mut rows = vec![cube.clone(), sampler, heap, cube];
        rows[3].kind = K::TextureCubeArray { component: 9 };
        let old = fragment(NativeBindings::Dxil(rows.clone()));
        assert_eq!(round_trip(&old).unwrap(), old);

        rows[0].cube_samplers = Some(Box::new([1, 2]));
        rows[3].cube_samplers = Some(Box::default());
        let bindings = NativeBindings::Dxil(rows.clone());
        let new = fragment(bindings.clone());
        assert_eq!(round_trip(&new).unwrap(), new);
        let mut w = Writer::default();
        put(&mut w, &bindings);
        assert_eq!(w.buf[0], DXIL_CUBE_FILTER);
        let base = 9 + u64::from_le_bytes(w.buf[1..9].try_into().unwrap()) as usize;
        assert!(decode(&w.buf[base..]).is_err());
        let mut legacy = Writer::default();
        put(&mut legacy, old.native_bindings.as_ref().unwrap());
        assert!(decode(&[&w.buf[..base], &legacy.buf].concat()).is_err());
        for i in 0..base {
            let mut bytes = w.buf.clone();
            bytes[i] ^= 1;
            assert!(decode(&bytes).is_err(), "accepted changed cube link byte {i}");
        }
        let mut compute = new;
        compute.stage = S::Compute;
        assert!(round_trip(&compute).is_err());
        compute.reflection.stage = S::Compute;
        assert!(round_trip(&compute).is_err());
        compute.reflection.info = StageInfo::Compute { threadgroup_size: [1; 3] };
        assert_eq!(round_trip(&compute).unwrap(), compute);

        let reject = |bad| assert!(round_trip(&fragment(NativeBindings::Dxil(bad))).is_err());
        for links in [vec![0], vec![4], vec![1, 1], vec![2, 1]] {
            let mut bad = rows.clone();
            bad[0].cube_samplers = Some(links.into());
            reject(bad);
        }
        let mut bad = rows.clone();
        bad[0].sampled = false;
        reject(bad);
        let mut bad = rows.clone();
        bad[1].comparison = true;
        reject(bad);
        let mut bad = rows.clone();
        bad[0].heap_lod_samplers = Box::new([2]);
        reject(bad);
        rows.push(il::ResourceAccess {
            class: DescriptorRangeType::Srv,
            kind: K::Texture2d { component: 9 },
            sampled: true,
            instruction_clamp: None,
            sampler_lod: il::SamplerLod::Unknown,
            heap_lod_samplers: Box::new([2]),
            ..rows[2].clone()
        });
        let both = fragment(NativeBindings::Dxil(rows.clone()));
        assert_eq!(round_trip(&both).unwrap(), both);

        // A fixed image and an explicit sampler can coexist with both
        // older link types. All LOD images now require the new marker.
        let fixed = il::ResourceAccess {
            count: Some(1),
            index_value: None,
            nonuniform: false,
            kind: K::Texture2dArray { component: 9 },
            sampled: true,
            heap_lod_samplers: Box::new([2, 6]),
            ..table()
        };
        rows.push(fixed.clone());
        rows.push(il::ResourceAccess {
            class: DescriptorRangeType::Sampler,
            kind: K::Sampler,
            binding: B::StaticSampler { offset: 32, index: 0 },
            flags: 0,
            sampled: false,
            sampler_lod: il::SamplerLod::Explicit,
            instruction_clamp: Some(false),
            heap_lod_samplers: Box::default(),
            ..fixed
        });
        let all = fragment(NativeBindings::Dxil(rows.clone()));
        assert_eq!(round_trip(&all).unwrap(), all);
        let mut w = Writer::default();
        put(&mut w, all.native_bindings.as_ref().unwrap());
        assert_eq!(w.buf[0], DXIL_VIEW_LOD);
        let base = 9 + u64::from_le_bytes(w.buf[1..9].try_into().unwrap()) as usize;
        assert_eq!(w.buf[base], DXIL_V3);
        assert!(decode(&w.buf[base..]).is_err());
        let mut downgraded = w.buf.clone();
        for row in [4, 5] {
            let kind = base + 9 + row * 40 + 12;
            assert_eq!(w.buf[kind], VIEW_LOD_IMAGE);
            downgraded[kind] = HEAP_LOD_IMAGE;
            assert!(decode(&downgraded).is_err());
        }
        // Even changing both markers cannot give an old wrapper a table
        // operand. The parser derives the one permitted tag from all rows.
        for tag in [DXIL_HEAP_LOD, DXIL_CUBE_FILTER] {
            w.buf[0] = tag;
            downgraded[0] = tag;
            assert!(decode(&w.buf).is_err());
            assert!(decode(&downgraded).is_err());
        }
        let mut bad = rows.clone();
        bad[5].index_value = Some(4);
        reject(bad);
        let mut bad = rows.clone();
        bad[4].heap_lod_samplers = Box::new([6]);
        reject(bad);
        // Rebuild this same stage with current spatial proofs. The two
        // floor-bearing rows must keep their exact sampler sets, the
        // gather-only cube retains a positive empty proof, and no legacy
        // cube may silently acquire the new sampler decoding.
        let mut current = rows.clone();
        for a in current.iter_mut().filter(|a| a.sampled) {
            a.packed_samplers = Some(
                a.cube_samplers
                    .take()
                    .unwrap_or_else(|| a.heap_lod_samplers.clone()),
            );
        }
        for kind in [
            K::Texture1d { component: 9 },
            K::Texture1dArray { component: 9 },
            K::Texture3d { component: 9 },
            K::Texture2d { component: 13 },
            K::TextureCube { component: 14 },
        ] {
            current.push(il::ResourceAccess {
                kind,
                texel_load: true,
                ..current[0].clone()
            });
        }
        // Retain the older link spelling exactly. The new proof only
        // applies to float rows with at least one ordinary sampler.
        let old = fragment(NativeBindings::Dxil(current.clone()));
        assert_eq!(round_trip(&old).unwrap(), old);
        for a in &mut current {
            a.float16_filter = a.kind.texture_component() == Some(9)
                && a.packed_samplers.as_ref().is_some_and(|s| !s.is_empty());
        }
        let mut partial = current.clone();
        partial[0].float16_filter = false;
        reject(partial);
        let combined = fragment(NativeBindings::Dxil(current.clone()));
        assert_eq!(round_trip(&combined).unwrap(), combined);
        // Linked bodies have independent handle numbering. Project out
        // a local row, then concatenate two exports in a dispatch kernel.
        let body = [
            None,
            Some(current[1].clone()),
            Some(current[2].clone()),
            Some(current[0].clone()),
        ];
        let mut export = Vec::new();
        il::packed_filter::append(&mut export, body.clone()).unwrap();
        assert_eq!(
            export[2].packed_samplers.as_deref(),
            Some([0, 1].as_slice())
        );
        let mut dispatch = export.clone();
        il::packed_filter::append(&mut dispatch, export.into_iter().map(Some)).unwrap();
        assert_eq!(
            dispatch[5].packed_samplers.as_deref(),
            Some([3, 4].as_slice())
        );
        let mut ray = fragment(NativeBindings::Dxil(dispatch));
        ray.stage = crate::ShaderStage::Compute;
        ray.reflection.stage = ray.stage;
        ray.reflection.info = crate::StageInfo::None;
        ray.function_name = il::ray::ENTRY.into();
        ray.reflection.function_name.clone_from(&ray.function_name);
        assert_eq!(round_trip(&ray).unwrap(), ray);
        ray.reflection.function_name = "ordinary".into();
        assert!(round_trip(&ray).is_err());
        let mut dropped = body;
        dropped[1] = None;
        assert!(il::packed_filter::append(&mut Vec::new(), dropped).is_err());
        let mut packed = Writer::default();
        put(&mut packed, combined.native_bindings.as_ref().unwrap());
        assert_eq!(packed.buf[0], DXIL_PACKED_FILTER);
        let base = 9 + u64::from_le_bytes(packed.buf[1..9].try_into().unwrap()) as usize;
        assert!(decode(&packed.buf[base..]).is_err());
        let mut lost = packed.buf.clone();
        lost[base + 9 + 16] ^= 0x80;
        assert!(decode(&lost).is_err(), "lost float16 bit");
        for i in 0..base {
            let mut bytes = packed.buf.clone();
            bytes[i] ^= 1;
            assert!(
                decode(&bytes).is_err(),
                "accepted changed packed link byte {i}"
            );
        }
        let mut bytes = packed.buf;
        bytes[base + 9 + 5 * 40 + 14] ^= 1;
        assert!(decode(&bytes).is_err(), "lost view floor bit");
        let mut bad = current.clone();
        bad[3].packed_samplers = None;
        reject(bad);
        let mut bad = current.clone();
        bad[5].packed_samplers = Some(Box::new([2]));
        reject(bad);
        current[0] = rows[0].clone();
        reject(current);
        rows[6].instruction_clamp = None;
        reject(rows);
    }

    #[test]
    fn heap_minimum_requires_positive_image_and_sampler_links() {
        let image = il::ResourceAccess {
            kind: K::Texture2dArray { component: 9 },
            binding: B::Heap { index: 0 },
            space: u32::MAX,
            register: u32::MAX,
            flags: flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV,
            nonuniform: false,
            sampled: true,
            ..table()
        };
        let sampler = il::ResourceAccess {
            class: DescriptorRangeType::Sampler,
            kind: K::Sampler,
            sampled: false,
            instruction_clamp: Some(false),
            sampler_lod: il::SamplerLod::ImplicitGradient,
            ..image.clone()
        };
        let mut rows = vec![image.clone(), sampler.clone(), sampler, image];
        rows[3].kind = K::Texture2d { component: 9 };
        let legacy = fragment(NativeBindings::Dxil(rows.clone()));
        assert_eq!(round_trip(&legacy).unwrap(), legacy);
        rows[0].heap_lod_samplers = Box::new([1, 2]);
        rows[3].heap_lod_samplers = Box::new([2]);
        let bindings = NativeBindings::Dxil(rows.clone());
        let mut shader = fragment(bindings.clone());
        assert_eq!(round_trip(&shader).unwrap(), shader);
        shader.stage = S::Compute;
        assert!(round_trip(&shader).is_err());
        shader.stage = S::Fragment;
        shader.reflection.stage = S::Vertex;
        assert!(round_trip(&shader).is_err());
        shader.reflection.stage = S::Fragment;
        shader.reflection.info = StageInfo::None;
        assert!(round_trip(&shader).is_err());

        let mut w = Writer::default();
        put(&mut w, &bindings);
        assert_eq!(w.buf[0], DXIL_HEAP_LOD);
        let base = 9 + u64::from_le_bytes(w.buf[1..9].try_into().unwrap()) as usize;
        assert!(decode(&w.buf[base..]).is_err());
        let mut old = Writer::default();
        put(&mut old, legacy.native_bindings.as_ref().unwrap());
        assert!(decode(&[&w.buf[..base], &old.buf].concat()).is_err());
        for n in 0..w.buf.len() {
            assert!(decode(&w.buf[..n]).is_err());
        }
        for i in 0..base {
            let mut bytes = w.buf.clone();
            bytes[i] ^= 1;
            assert!(decode(&bytes).is_err(), "accepted changed link byte {i}");
        }
        let reject = |bad: Vec<il::ResourceAccess>| {
            assert!(round_trip(&fragment(NativeBindings::Dxil(bad))).is_err());
        };
        for links in [vec![0], vec![4], vec![1, 1], vec![2, 1]] {
            let mut bad = rows.clone();
            bad[0].heap_lod_samplers = links.into();
            reject(bad);
        }
        let mut bad = rows.clone();
        bad[0].texel_load = true;
        reject(bad);
        let mut bad = rows.clone();
        bad[0].nonuniform = true;
        reject(bad);
        let mut bad = rows.clone();
        bad[2].instruction_clamp = Some(true);
        reject(bad);
        rows[2].sampler_lod = il::SamplerLod::Implicit;
        reject(rows);
    }

    #[test]
    fn fractional_minima_require_the_new_emitter_on_every_linked_image() {
        let image = il::ResourceAccess {
            kind: K::Texture2d { component: 9 },
            count: Some(1),
            index_value: None,
            nonuniform: false,
            sampled: true,
            packed_samplers: Some(Box::new([2])),
            heap_lod_samplers: Box::new([2]),
            float16_filter: true,
            ..table()
        };
        let sampler = il::ResourceAccess {
            class: DescriptorRangeType::Sampler,
            kind: K::Sampler,
            sampled: false,
            instruction_clamp: Some(false),
            sampler_lod: il::SamplerLod::ImplicitGradient,
            count: Some(1),
            index_value: None,
            nonuniform: false,
            ..table()
        };
        let mut rows = vec![image.clone(), image, sampler];
        let encode = |rows: &[il::ResourceAccess]| {
            let mut w = Writer::default();
            put(&mut w, &NativeBindings::Dxil(rows.to_vec()));
            w.buf
        };
        let old = encode(&rows);
        let NativeBindings::Dxil(saved) = decode(&old).unwrap() else {
            panic!()
        };
        assert_eq!(saved, rows);
        assert_eq!(encode(&saved), old);

        rows[0].fractional_lod = true;
        assert!(decode(&encode(&rows)).is_err());
        rows[1].fractional_lod = true;
        let bytes = encode(&rows);
        assert_eq!(decode(&bytes).unwrap(), NativeBindings::Dxil(rows.clone()));
        assert!(get(&mut Reader::new(&bytes), ShaderProducer::NativeDxil, S::Vertex).is_err());
        let base = 9 + u64::from_le_bytes(bytes[1..9].try_into().unwrap()) as usize;
        // A one-sided mutation of either copy cannot promote a previous
        // plan or demote a current one. Even changing both copies on just
        // one image must leave the entry unusable.
        for mut damaged in [old, bytes] {
            let original = damaged.clone();
            for i in [9 + 16 + 3, base + 9 + 13 + 3] {
                let mut one = original.clone();
                one[i] ^= 0x40;
                assert!(decode(&one).is_err());
                damaged[i] ^= 0x40;
            }
            assert!(decode(&damaged).is_err());
        }
        let mut bad = rows.clone();
        bad[2].fractional_lod = true;
        assert!(decode(&encode(&bad)).is_err());
        rows[0].heap_lod_samplers = Box::default();
        assert!(decode(&encode(&rows)).is_err());
    }

    #[test]
    fn extended_minima_need_their_exact_stage_and_both_positive_links() {
        let image = il::ResourceAccess {
            kind: K::Texture2dArray { component: 9 },
            binding: B::Heap { index: 0 },
            space: u32::MAX,
            register: u32::MAX,
            flags: flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV,
            nonuniform: false,
            sampled: true,
            ..table()
        };
        let sampler = il::ResourceAccess {
            class: DescriptorRangeType::Sampler,
            kind: K::Sampler,
            sampled: false,
            instruction_clamp: Some(false),
            sampler_lod: il::SamplerLod::Gradient,
            ..image.clone()
        };
        let mut rows = vec![image, sampler];
        rows[0].packed_samplers = Some(Box::new([1]));
        // An earlier direct gradient library can already name exactly
        // the right sampler for packed filtering. It gains no floor.
        let old = fragment(NativeBindings::Dxil(rows.clone()));
        assert_eq!(round_trip(&old).unwrap(), old);
        rows[0].heap_lod_samplers = Box::new([1]);
        for lod in [il::SamplerLod::Gradient, il::SamplerLod::Explicit] {
            rows[1].sampler_lod = lod;
            let mut shader = fragment(NativeBindings::Dxil(rows.clone()));
            assert_eq!(round_trip(&shader).unwrap(), shader);
            shader.stage = S::Compute;
            shader.reflection.stage = S::Compute;
            shader.reflection.info = StageInfo::Compute {
                threadgroup_size: [1; 3],
            };
            assert_eq!(round_trip(&shader).unwrap(), shader);
            let mut w = Writer::default();
            super::put(&mut w, S::Compute, shader.native_bindings.as_ref().unwrap());
            assert!(decode(&w.buf).is_err(), "accepted another stage");
            // Even removing the stage from BOTH the shape and its
            // complement cannot make an old spelling authorize this pair.
            let base = 9 + u64::from_le_bytes(w.buf[1..9].try_into().unwrap()) as usize;
            for byte in [9 + 16 + 1, base + 9 + 13 + 1] {
                w.buf[byte] ^= (S::Compute.to_raw() << 1) as u8;
                assert!(get(
                    &mut Reader::new(&w.buf),
                    ShaderProducer::NativeDxil,
                    S::Compute
                )
                .is_err());
                assert!(decode(&w.buf).is_err());
            }
            let mut legacy = rows.clone();
            legacy[0].packed_samplers = None;
            assert!(round_trip(&fragment(NativeBindings::Dxil(legacy))).is_err());
            shader.reflection.info = StageInfo::None;
            shader.reflection.function_name = il::ray::ENTRY.into();
            assert!(round_trip(&shader).is_err());
        }
        // Rebasing a second body must keep its own links even when a
        // neighboring body happens to have identical access flags.
        let mut joined = rows.clone();
        il::packed_filter::append(&mut joined, rows.into_iter().map(Some)).unwrap();
        assert_eq!(&*joined[2].heap_lod_samplers, &[3]);
        assert_eq!(joined[2].packed_samplers.as_deref(), Some([3].as_slice()));
        assert!(
            il::packed_filter::append(&mut Vec::new(), [Some(joined[0].clone()), None]).is_err()
        );
    }

    #[test]
    fn inactive_links_require_the_exact_cbv_fixed_rows_and_compute_stage() {
        let g = Guard {
            group: 0,
            offset: 8,
            index: 4,
            word: 3,
            predicate: Predicate::Nonzero,
        };
        let srv = il::ResourceAccess {
            kind: K::Texture2dArray { component: 5 },
            count: Some(1),
            index_value: None,
            nonuniform: false,
            texel_load: true,
            inactive: Some(g),
            ..table()
        };
        let cbv = il::ResourceAccess {
            class: DescriptorRangeType::Cbv,
            kind: K::ConstantBuffer { bytes: 16 },
            binding: g.cbv(),
            texel_load: false,
            inactive: None,
            ..srv.clone()
        };
        let bindings = NativeBindings::Dxil(vec![srv, cbv]);
        let mut w = Writer::default();
        put(&mut w, &bindings);
        assert_eq!(w.buf[0], DXIL_V8);
        assert_eq!(decode(&w.buf).unwrap(), bindings);
        let link = w.buf.len() - INACTIVE_BYTES - 2;
        for n in link..w.buf.len() {
            assert!(decode(&w.buf[..n]).is_err());
        }
        for (at, bad) in [
            (0, DXIL_V7), (0, DXIL_V6), (link, 9), (link + 4, 3),
            (link + 8, 4), (link + 12, 2), (link + 13, 0),
            (link + 13, 2), (link + 14, 1),
        ] {
            let mut bytes = w.buf.clone();
            bytes[at] = bad;
            assert!(decode(&bytes).is_err(), "accepted byte {at}");
        }
        let mut shader = fragment(bindings);
        assert!(round_trip(&shader).is_err());
        shader.stage = S::Compute;
        shader.reflection.stage = S::Compute;
        assert!(round_trip(&shader).is_err());
        shader.reflection.info = StageInfo::Compute {
            threadgroup_size: [2, 1, 1],
        };
        assert_eq!(round_trip(&shader).unwrap(), shader);
    }

    #[test]
    fn independent_conditions_keep_their_own_sources_and_argument_offsets() {
        let f = Guard {
            group: 0,
            offset: 8,
            index: 4,
            word: 1,
            predicate: Predicate::FloatZero,
        };
        let i = Guard {
            group: 1,
            offset: 16,
            index: 2,
            word: 3,
            predicate: Predicate::Zero,
        };
        let srv = il::ResourceAccess {
            kind: K::Texture2dArray { component: 5 },
            count: Some(1),
            index_value: None,
            nonuniform: false,
            texel_load: true,
            inactive: Some(f),
            ..table()
        };
        let cbv = il::ResourceAccess {
            class: DescriptorRangeType::Cbv,
            kind: K::ConstantBuffer { bytes: 16 },
            binding: f.cbv(),
            texel_load: false,
            inactive: None,
            ..srv.clone()
        };
        let mut other = srv.clone();
        other.register += 1;
        other.binding = B::Table {
            offset: 0,
            index: 7,
        };
        other.inactive = Some(i);
        let mut source = cbv.clone();
        source.register += 1;
        source.binding = i.cbv();
        let encode = |rows| {
            let mut w = Writer::default();
            put(&mut w, &NativeBindings::Dxil(rows));
            w.buf
        };
        let single = vec![srv.clone(), cbv.clone()];
        let bytes = encode(single.clone());
        assert_eq!(bytes[0], DXIL_INACTIVE_GROUPS);
        assert_eq!(bytes.len(), 9 + single.len() * (54 + GROUP_BYTES));
        assert_eq!(decode(&bytes).unwrap(), NativeBindings::Dxil(single));
        let rows = vec![srv, other, cbv, source];
        let bytes = encode(rows.clone());
        assert_eq!(bytes[0], DXIL_INACTIVE_GROUPS);
        assert_eq!(decode(&bytes).unwrap(), NativeBindings::Dxil(rows.clone()));
        let f = bytes.len() - rows.len() * GROUP_BYTES;
        let i = f + GROUP_BYTES;
        for at in f..bytes.len() {
            assert!(decode(&bytes[..at]).is_err());
        }
        for (at, value) in [
            (0, DXIL_V8),
            (0, DXIL_INDEXED_RAW),
            (0, DXIL_INDEXED_TEXTURE),
            (f, 4),
            (f + 1, 1),
            (i + 1, 0),
            (i + 4, 255),
            (i + 5, 24),
            (i + 9, 4),
            (i + 13, 4),
            (i + GROUP_BYTES + 5, 1),
        ] {
            let mut broken = bytes.clone();
            broken[at] = value;
            assert!(decode(&broken).is_err(), "accepted byte {at}");
        }
        let mut duplicate = bytes.clone();
        duplicate.copy_within(f..i, i);
        duplicate[i + 1] = 1;
        assert!(decode(&duplicate).is_err());
        let mut indexed = rows.clone();
        indexed[0].guarded_texture = true;
        assert!(il::inactive::contract(&indexed).is_err());
        assert!(decode(&encode(indexed)).is_err());
        let mut mixed = rows.clone();
        mixed[1].mip_guard = Some(mip::Guard {
            sampler: B::Table {
                offset: 24,
                index: 0,
            },
            level: mip::Level::Fixed(0),
        });
        assert!(decode(&encode(mixed)).is_err());
        let mut shader = fragment(NativeBindings::Dxil(rows));
        assert!(round_trip(&shader).is_err());
        shader.stage = S::Compute;
        shader.reflection.stage = S::Compute;
        shader.reflection.info = StageInfo::Compute {
            threadgroup_size: [2, 1, 1],
        };
        assert_eq!(round_trip(&shader).unwrap(), shader);
    }

    #[test]
    fn direct_heap_requires_the_new_compute_plan_and_each_guarded_location() {
        let a = il::ResourceAccess {
            kind: K::Texture3d { component: 9 },
            guarded_texture: true,
            space: u32::MAX,
            register: u32::MAX,
            binding: B::Heap { index: 0 },
            count: None,
            flags: flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV,
            texel_load: true,
            ..table()
        };
        let encode = |row| {
            let mut w = Writer::default();
            super::put(&mut w, S::Compute, &NativeBindings::Dxil(vec![row]));
            w.buf
        };
        let read = |bytes: &[u8]| {
            get(&mut Reader::new(bytes), ShaderProducer::NativeDxil, S::Compute)
        };
        let bytes = encode(a.clone());
        assert_eq!(bytes[0], DXIL_INDEXED_HEAP);
        assert_eq!(bytes[9 + 17], GUARDED_HEAP_LOCATION);
        let bindings = read(&bytes).unwrap();
        assert_eq!(bindings, NativeBindings::Dxil(vec![a.clone()]));
        assert!(decode(&bytes).is_err()); // fragment
        for (at, value) in [
            (0, DXIL_INDEXED_TEXTURE),
            (0, DXIL_INDEXED_DRAW),
            (9 + 17, 5), // ordinary heap location
            (9 + 22, 1), // nonzero base
            (9 + 26, bytes[9 + 26] ^ 128),
            (9 + 27, 1), // forged finite interval
            (9 + 40, 0), // lost membership
        ] {
            let mut bad = bytes.clone();
            bad[at] = value;
            assert!(read(&bad).is_err(), "accepted byte {at}");
        }
        let mut shader = fragment(bindings);
        shader.stage = S::Compute;
        assert!(round_trip(&shader).is_err());
        shader.reflection.stage = S::Compute;
        shader.reflection.info = StageInfo::Compute { threadgroup_size: [4, 1, 1] };
        assert_eq!(round_trip(&shader).unwrap(), shader);

        let mut old = a;
        old.guarded_texture = false;
        let mut bytes = encode(old.clone());
        assert_eq!(bytes[9 + 17], 5);
        assert_eq!(read(&bytes).unwrap(), NativeBindings::Dxil(vec![old]));
        bytes[0] = DXIL_INDEXED_HEAP;
        assert!(read(&bytes).is_err());
    }

    #[test]
    fn indexed_texture_checks_directory_links_rebasing_and_stage() {
        let encode = |rows| {
            let mut w = Writer::default();
            put(&mut w, &NativeBindings::Dxil(rows));
            w.buf
        };
        let a = il::ResourceAccess {
            kind: K::Texture2d { component: 9 },
            guarded_texture: true,
            sampled: true,
            ..table()
        };
        let b = il::ResourceAccess {
            register: 4,
            binding: B::Table { offset: 16, index: 6 },
            count: Some(3),
            index_value: Some(13),
            sampled: false,
            texel_load: true,
            ..a.clone()
        };
        let raw = il::ResourceAccess {
            guarded_raw: true,
            space: 3,
            binding: B::Table { offset: 24, index: 0 },
            ..table()
        };
        let rows = vec![b.clone(), a.clone(), raw];
        let bytes = encode(rows.clone());
        assert_eq!(bytes[0], DXIL_INDEXED_TEXTURE);
        let bindings = decode(&bytes).unwrap();
        assert_eq!(bindings, NativeBindings::Dxil(rows));
        for (at, mask) in [
            (9 + 26, 128),            // drop a texture check
            (9 + 40, 16),             // drop its directory link
            (9 + 2 * 54 + 13, 1),    // drop the raw check
            (9 + 2 * 54 + 40, 8),    // change the number of directories
            (9 + 40, 32),             // reserved
        ] {
            let mut bad = bytes.clone();
            bad[at] ^= mask;
            assert!(decode(&bad).is_err(), "accepted byte {at}");
        }
        for tag in [DXIL_V6, DXIL_INDEXED_RAW] {
            let mut bad = bytes.clone();
            bad[0] = tag;
            assert!(decode(&bad).is_err());
        }
        let mut legacy = encode(vec![table()]);
        legacy[0] = DXIL_INDEXED_TEXTURE;
        assert!(decode(&legacy).is_err());
        for bad in [
            il::ResourceAccess { register: 3, ..b.clone() },
            il::ResourceAccess { count: Some(4), ..b.clone() },
            il::ResourceAccess { binding: a.binding, ..b.clone() },
            il::ResourceAccess { flags: 3, ..b.clone() },
            il::ResourceAccess { kind: K::Texture2d { component: 5 }, ..b.clone() },
            il::ResourceAccess { kind: K::Texture3d { component: 9 }, ..b.clone() },
            il::ResourceAccess { comparison: true, ..b.clone() },
            il::ResourceAccess { write: true, ..b.clone() },
            il::ResourceAccess { guarded_raw: true, ..b.clone() },
            il::ResourceAccess { inactive: Some(il::inactive::Guard {
                group: 0, offset: 8, index: 2, word: 0, predicate: Predicate::Zero,
            }), ..b },
        ] {
            assert!(decode(&encode(vec![a.clone(), bad])).is_err());
        }
        let mut shader = fragment(bindings);
        assert!(round_trip(&shader).is_err());
        shader.stage = S::Compute;
        shader.reflection.stage = S::Compute;
        assert!(round_trip(&shader).is_err());
        shader.reflection.info = StageInfo::Compute { threadgroup_size: [32, 1, 1] };
        assert_eq!(round_trip(&shader).unwrap(), shader);
    }

    #[test]
    fn indexed_draw_checks_stage_directory_and_legacy_separation() {
        let encode = |rows| {
            let mut w = Writer::default();
            put(&mut w, &NativeBindings::Dxil(rows));
            w.buf
        };
        let raw = il::ResourceAccess {
            indexed_draw: Some(S::Fragment),
            guarded_raw: true,
            ..table()
        };
        let texture = il::ResourceAccess {
            kind: K::Texture2d { component: 9 },
            indexed_draw: Some(S::Fragment),
            guarded_texture: true,
            sampled: true,
            space: 8,
            ..table()
        };
        let rows = vec![raw.clone(), texture.clone()];
        let bytes = encode(rows.clone());
        assert_eq!(bytes[0], DXIL_INDEXED_DRAW);
        let bindings = decode(&bytes).unwrap();
        assert_eq!(bindings, NativeBindings::Dxil(rows));
        let mut ps = fragment(bindings);
        assert_eq!(round_trip(&ps).unwrap(), ps);
        ps.stage = S::Mesh;
        assert!(round_trip(&ps).is_err());
        for tag in [DXIL_V6, DXIL_INDEXED_RAW, DXIL_INDEXED_TEXTURE, DXIL_INACTIVE_GROUPS] {
            let mut bad = bytes.clone();
            bad[0] = tag;
            assert!(decode(&bad).is_err());
        }
        for (at, mask) in [(9+40, 64), (9+40, 96), (9+40, 8), (9+54+40, 16), (9+54+26, 128)] {
            let mut bad = bytes.clone();
            bad[at] ^= mask;
            assert!(decode(&bad).is_err(), "accepted byte {at}");
        }
        let mut old = encode(vec![il::ResourceAccess { indexed_draw: None, ..raw.clone() }]);
        old[0] = DXIL_INDEXED_DRAW;
        assert!(decode(&old).is_err());
        let mut empty = encode(vec![table()]);
        empty[0] = DXIL_INDEXED_DRAW;
        assert!(decode(&empty).is_err());
        let ms = il::ResourceAccess { indexed_draw: Some(S::Mesh), ..raw.clone() };
        let bindings = decode(&encode(vec![ms])).unwrap();
        assert!(round_trip(&fragment(bindings)).is_err());
        let vs = il::ResourceAccess { indexed_draw: Some(S::Vertex), ..raw.clone() };
        let bindings = decode(&encode(vec![vs])).unwrap();
        let mut vertex = fragment(bindings);
        assert!(round_trip(&vertex).is_err());
        vertex.stage = S::Vertex;
        vertex.reflection.stage = S::Vertex;
        vertex.reflection.info = StageInfo::Vertex {
            instance_id_index: -1,
            vertex_id_index: -1,
            vertex_output_size_in_bytes: 16,
            needs_draw_params: false,
            inputs: vec![],
        };
        assert_eq!(round_trip(&vertex).unwrap(), vertex);
        let wrong = il::ResourceAccess { indexed_draw: Some(S::Vertex), ..texture.clone() };
        vertex.native_bindings = Some(decode(&encode(vec![wrong])).unwrap());
        assert!(round_trip(&vertex).is_err());
        for bad in [
            il::ResourceAccess { indexed_draw: None, ..texture.clone() },
            il::ResourceAccess { indexed_draw: Some(S::Compute), ..texture.clone() },
            il::ResourceAccess { indexed_draw: Some(S::Mesh), ..texture.clone() },
            il::ResourceAccess { inactive: Some(il::inactive::Guard {
                group: 0, offset: 8, index: 2, word: 0, predicate: Predicate::Nonzero,
            }), ..texture },
        ] {
            assert!(decode(&encode(vec![raw.clone(), bad])).is_err());
        }
    }

    #[test]
    fn indexed_raw_requires_the_tag_rows_and_compute_entry_together() {
        let mut a = table();
        let encode = |rows| {
            let mut w = Writer::default();
            put(&mut w, &NativeBindings::Dxil(rows));
            w.buf
        };
        let mut legacy = encode(vec![a.clone()]);
        let NativeBindings::Dxil(old) = decode(&legacy).unwrap() else {
            panic!()
        };
        assert!(!old[0].guarded_raw);
        legacy[0] = DXIL_INDEXED_RAW;
        assert!(decode(&legacy).is_err());

        a.guarded_raw = true;
        let b = il::ResourceAccess {
            index_value: Some(13),
            ..a.clone()
        };
        let mut bytes = encode(vec![a.clone(), b.clone()]);
        assert_eq!(bytes[0], DXIL_INDEXED_RAW);
        let rows = decode(&bytes).unwrap();
        assert_eq!(rows, NativeBindings::Dxil(vec![a.clone(), b.clone()]));
        bytes[0] = DXIL_V5;
        assert!(decode(&bytes).is_err());
        for bad in [
            il::ResourceAccess {
                register: 0,
                ..b.clone()
            },
            il::ResourceAccess {
                count: None,
                ..b.clone()
            },
            il::ResourceAccess {
                write: true,
                ..b.clone()
            },
            il::ResourceAccess {
                class: DescriptorRangeType::Uav,
                ..b.clone()
            },
            il::ResourceAccess {
                kind: K::Structured { stride: 4 },
                ..b.clone()
            },
            il::ResourceAccess {
                mip_guard: Some(mip::Guard {
                    sampler: B::Table {
                        offset: 8,
                        index: 2,
                    },
                    level: mip::Level::Fixed(0),
                }),
                ..b.clone()
            },
            il::ResourceAccess {
                inactive: Some(il::inactive::Guard {
                    group: 0,
                    offset: 8,
                    index: 2,
                    word: 0,
                    predicate: Predicate::Zero,
                }),
                ..b.clone()
            },
            il::ResourceAccess {
                binding: B::Table {
                    offset: 8,
                    index: 5,
                },
                ..b
            },
        ] {
            assert!(decode(&encode(vec![a.clone(), bad])).is_err());
        }
        let mut shader = fragment(rows);
        assert!(round_trip(&shader).is_err());
        shader.stage = S::Compute;
        shader.reflection.stage = S::Compute;
        assert!(round_trip(&shader).is_err());
        shader.reflection.info = StageInfo::Compute {
            threadgroup_size: [8, 1, 1],
        };
        assert_eq!(round_trip(&shader).unwrap(), shader);
    }

    #[test]
    fn mip_links_require_their_exact_rows_and_compute_stage() {
        let srv = il::ResourceAccess {
            kind: K::Texture2d { component: 9 },
            count: Some(1),
            index_value: None,
            nonuniform: false,
            sampled: true,
            ..table()
        };
        let sampler = il::ResourceAccess {
            class: DescriptorRangeType::Sampler,
            kind: K::Sampler,
            binding: B::Table { offset: 8, index: 2 },
            sampled: false,
            ..srv.clone()
        };
        let cbv = il::ResourceAccess {
            class: DescriptorRangeType::Cbv,
            kind: K::ConstantBuffer { bytes: 32 },
            binding: B::Root { offset: 0 },
            sampled: false,
            flags: 2,
            ..srv.clone()
        };
        let mut rows = vec![srv, sampler, cbv];
        let mut old = Writer::default();
        put(&mut old, &NativeBindings::Dxil(rows.clone()));
        assert_ne!(old.buf[0], DXIL_V7);
        assert_eq!(decode(&old.buf).unwrap(), NativeBindings::Dxil(rows.clone()));

        for level in [mip::Level::RootCbv { offset: 0, word: 6 }, mip::Level::Fixed(1)] {
            rows[0].mip_guard = Some(mip::Guard { sampler: rows[1].binding, level });
            // Include both the original tag-8 sampler record and the more
            // precise explicit-level classification in newer libraries.
            rows[1].sampler_lod = match level {
                mip::Level::RootCbv { .. } => il::SamplerLod::Unknown,
                mip::Level::Fixed(_) => il::SamplerLod::Explicit,
            };
            rows[1].instruction_clamp = matches!(level, mip::Level::Fixed(_)).then_some(false);
            let bindings = NativeBindings::Dxil(rows.clone());
            let mut w = Writer::default();
            put(&mut w, &bindings);
            assert_eq!(w.buf[0], DXIL_V7);
            assert_eq!(decode(&w.buf).unwrap(), bindings);
            for n in w.buf.len() - MIP_BYTES..w.buf.len() {
                assert!(decode(&w.buf[..n]).is_err());
            }
            let link = w.buf.len() - MIP_BYTES;
            for (at, bad) in [
                (0, DXIL_V6), // no silent downgrade
                (link, 1), // wrong row
                (link, 3), // out of range
                (link + 4, 3), // static sampler absent
                (link + 9, 3), // wrong sampler index
                (link + 13, 2), // unknown level source
                (link + 14, 8), // wrong CBV or noncanonical literal
                (link + 18, 16), // out of bounds
            ] {
                let mut bytes = w.buf.clone();
                bytes[at] = bad;
                assert!(decode(&bytes).is_err(), "accepted bad byte {at}");
            }
            let mut shader = fragment(bindings);
            assert!(round_trip(&shader).is_err());
            shader.stage = S::Compute;
            shader.reflection.stage = S::Compute;
            assert!(round_trip(&shader).is_err());
            shader.reflection.info = StageInfo::Compute { threadgroup_size: [2, 1, 1] };
            assert_eq!(round_trip(&shader).unwrap(), shader);
        }
    }

    #[test]
    fn versioned_selections_preserve_spans_and_reject_bad_encodings() {
        let table = table();
        let heap = il::ResourceAccess {
            class: DescriptorRangeType::Uav,
            write: true,
            atomic: true,
            binding: B::Heap { index: 0 },
            space: u32::MAX,
            register: u32::MAX,
            count: None,
            flags: 3,
            ..table.clone()
        };
        assert_eq!(table.descriptor_range(9).unwrap(), 5..9);
        assert!(table.descriptor_range(8).is_err());
        assert!(heap.descriptor_range(7).unwrap_err().is_unsupported());
        assert!(heap.descriptor_range(0).is_err());
        let sampler = il::ResourceAccess {
            kind: K::Sampler,
            class: DescriptorRangeType::Sampler,
            comparison: true,
            ..table.clone()
        };
        let depth = il::ResourceAccess {
            kind: K::Texture2dArray { component: 9 },
            comparison: true,
            sampled: true,
            ..table.clone()
        };
        let gradient = il::ResourceAccess {
            comparison: false,
            zero_bias: true,
            ..sampler.clone()
        };
        // The positive proof survives every cache round trip. Removing it
        // must leave a legacy sampler unknown, even after another export.
        for (lod, bits) in [
            (il::SamplerLod::Unknown, 0),
            (il::SamplerLod::Explicit, 4),
            (il::SamplerLod::Implicit, 8),
            (il::SamplerLod::InstructionBias, 16),
        ] {
            let access = il::ResourceAccess {
                comparison: false,
                sampler_lod: lod,
                ..sampler.clone()
            };
            let plan = NativeBindings::Dxil(vec![access]);
            let mut w = Writer::default();
            put(&mut w, &plan);
            assert_eq!(w.buf[48], bits);
            assert_eq!(decode(&w.buf).unwrap(), plan);
            for bad in [4 | 8, 8 | 16, 16 | 1, 128] {
                w.buf[48] = bad;
                assert!(decode(&w.buf).is_err());
            }
            if bits == 0 {
                w.buf.pop();
                w.buf[0] = DXIL_V2;
                assert_eq!(decode(&w.buf).unwrap(), plan);
            }
        }
        for (lod, gradient, clamp, bits) in [
            (il::SamplerLod::Implicit, false, false, 8 | 32),
            (il::SamplerLod::InstructionBias, false, true, 16 | 64),
            (il::SamplerLod::Explicit, true, true, 4 | 2 | 64),
        ] {
            let plan = NativeBindings::Dxil(vec![il::ResourceAccess {
                comparison: false,
                sampler_lod: lod,
                zero_bias: gradient,
                instruction_clamp: Some(clamp),
                ..sampler.clone()
            }]);
            let mut w = Writer::default();
            put(&mut w, &plan);
            assert_eq!((w.buf[21], w.buf[48]), (SAMPLER_WITH_LIMITS, bits));
            assert_eq!(decode(&w.buf).unwrap(), plan);
            // Lost yes/no proof, lost operation, contradictory bits,
            // unsupported comparison clamp or non-gradient explicit clamp.
            for bad in [bits & 31, bits & !28, bits | 96, 8 | 1 | 64, 4 | 64] {
                w.buf[48] = bad;
                assert!(decode(&w.buf).is_err(), "requirements {bad}");
            }
            w.buf[48] = bits;
            w.buf[21] = 14;
            assert!(decode(&w.buf).is_err(), "downgraded sampler kind");
        }
        for (lod, op, comparison, clamp) in [
            (il::SamplerLod::Gradient, 4, false, true),
            (il::SamplerLod::ImplicitGradient, 8, true, false),
            (il::SamplerLod::BiasedGradient, 16, false, false),
            (il::SamplerLod::DimensionAware, ALL_LOD_OPS, false, true),
            (il::SamplerLod::DimensionAware, ALL_LOD_OPS, true, false),
        ] {
            let plan = NativeBindings::Dxil(vec![il::ResourceAccess {
                comparison,
                sampler_lod: lod,
                instruction_clamp: Some(clamp),
                ..sampler.clone()
            }]);
            let mut w = Writer::default();
            put(&mut w, &plan);
            let bits = FOOTPRINT | op | u8::from(comparison) | if clamp { 64 } else { 32 };
            assert_eq!((w.buf[21], w.buf[48]), (SAMPLER_WITH_FOOTPRINT, bits));
            assert_eq!(decode(&w.buf).unwrap(), plan);
            w.buf[22] ^= 1;
            assert!(decode(&w.buf).is_err(), "changed dimension contract");
            w.buf[22] ^= 1;
            for bad in [
                bits & !FOOTPRINT,
                bits & !28,
                bits & !96,
                bits | 96,
                bits | 2,
            ] {
                w.buf[48] = bad;
                assert!(decode(&w.buf).is_err(), "requirements {bad}");
            }
            w.buf[48] = bits;
            for old_kind in [14, SAMPLER_WITH_LIMITS] {
                w.buf[21] = old_kind;
                assert!(decode(&w.buf).is_err());
            }
        }
        let sampling = NativeBindings::Dxil(vec![depth, sampler, gradient]);
        let mut samples = Writer::default();
        put(&mut samples, &sampling);
        assert_eq!(decode(&samples.buf).unwrap(), sampling);

        let counter = il::ResourceAccess {
            kind: K::Structured { stride: 8 },
            counter: true,
            ..heap.clone()
        };
        root_selectors(&table, &counter);
        // The version applies to the whole plan. A counter on a different
        // binding must not drop the logical 1D kind or its depth requirement.
        for kind in [
            K::Texture1d { component: 9 },
            K::Texture1dArray { component: 9 },
        ] {
            let line = il::ResourceAccess {
                kind,
                comparison: true,
                sampled: true,
                ..table.clone()
            };
            let mixed = NativeBindings::Dxil(vec![counter.clone(), line]);
            let mut bytes = Writer::default();
            put(&mut bytes, &mixed);
            assert_eq!(bytes.buf[0], DXIL_V4);
            assert_eq!(decode(&bytes.buf).unwrap(), mixed);
        }
        let extended = NativeBindings::Dxil(vec![table.clone(), counter]);
        let mut v4 = Writer::default();
        put(&mut v4, &extended);
        assert_eq!(v4.buf[0], DXIL_V4);
        assert_eq!(decode(&v4.buf).unwrap(), extended);
        // The first counter kernels used atomic data words even for a
        // counter-only RMW. Keep their original path after decoding. New
        // kernels can clear just that bit and keep full counter admission.
        let mut ordinary = v4.buf.clone();
        ordinary[35 + 41] &= !(1 << 6);
        for (bytes, words) in [(&v4.buf, true), (&ordinary, false)] {
            let NativeBindings::Dxil(rows) = decode(bytes).unwrap() else {
                unreachable!()
            };
            assert!(rows[1].counter);
            assert_eq!(rows[1].atomic, words);
            assert_eq!(rows[0].uses_atomic_buffer_words(&rows, None), words);
            assert_eq!(rows[1].uses_atomic_buffer_words(&rows, None), words);
            assert!(rows[1]
                .check_descriptor(&crate::runtime::DescriptorTableEntry::NULL)
                .is_err());
        }
        for (index, byte) in [(0, DXIL_V3), (49, 1), (90, 0), (90, 4), (62, 11)] {
            let mut corrupt = v4.buf.clone();
            corrupt[index] = byte;
            assert!(decode(&corrupt).is_err(), "byte {index}");
        }
        assert!(decode(&v4.buf[..90]).is_err());
        let coherent = NativeBindings::Dxil(vec![il::ResourceAccess {
            globally_coherent: true,
            ..heap.clone()
        }]);
        let mut v4 = Writer::default();
        put(&mut v4, &coherent);
        assert_eq!((v4.buf[0], v4.buf[49]), (DXIL_V4, 2));
        assert_eq!(decode(&v4.buf).unwrap(), coherent);
        let bindings = NativeBindings::Dxil(vec![table, heap]);
        let mut w = Writer::default();
        put(&mut w, &bindings);
        assert_eq!(w.buf[0], DXIL_V3);
        // v2 has the same spans and effects but no sampling requirements.
        let mut old = w.buf.clone();
        old[0] = DXIL_V2;
        old.remove(88);
        old.remove(48);
        assert_eq!(decode(&old).unwrap(), bindings);
        assert_eq!(decode(&w.buf).unwrap(), bindings);
        for n in 0..w.buf.len() {
            assert!(decode(&w.buf[..n]).is_err());
        }
        // Downgrade tag, reserved access bit, absent dynamic flag, overflowing
        // span, bogus direct root offset and lost heap volatility.
        for (i, bytes) in [
            (0, &[DXIL_V1][..]),
            (35, &[128]),
            (35, &[115]), // SRV cannot be atomic
            (75, &[113]), // atomic requires write access
            (35, &[1]),
            (36, &[255; 4]),
            (48, &[1]), // a raw buffer cannot be a comparison view
            (48, &[2]), // zero bias requires a sampler
            (48, &[4]), // reserved bit
            (67, &[1]),
            (84, &[0]),
        ] {
            let mut bad = w.buf.clone();
            bad[i..i + bytes.len()].copy_from_slice(bytes);
            assert!(decode(&bad).is_err(), "byte {i}");
        }
        w.buf.push(0);
        assert!(decode(&w.buf).is_err());
    }

    fn root_selectors(table: &il::ResourceAccess, counter: &il::ResourceAccess) {
        let source = il::ResourceAccess {
            class: DescriptorRangeType::Cbv,
            kind: K::ConstantBuffer { bytes: 12 },
            binding: B::Constants {
                offset: 32,
                words: 3,
            },
            count: Some(1),
            index_value: None,
            nonuniform: false,
            flags: 0,
            ..table.clone()
        };
        let proof = il::RootIndex {
            offset: 40,
            shift: 16,
            mask: 0xffff,
            add: u32::MAX,
        };
        // Ordering and the optional root proof are independent. A reader
        // that understands only tag 6 must never decode either as ordinary.
        for root_index in [None, Some(proof)] {
            let ordered = il::ResourceAccess {
                class: DescriptorRangeType::Uav,
                kind: K::Texture2d { component: 5 },
                write: true,
                texel_load: true,
                raster_ordered: true,
                root_index,
                ..table.clone()
            };
            let bindings = NativeBindings::Dxil(vec![ordered, source.clone()]);
            let mut w = Writer::default();
            put(&mut w, &bindings);
            assert_eq!((w.buf[0], w.buf[49]), (DXIL_V6, 4));
            assert_eq!(decode(&w.buf).unwrap(), bindings);
            check_ordered_stage(bindings);
            for (at, byte) in [
                (0, DXIL_V5), // downgrade
                (49, 0),      // no remaining ordered member
                (49, 6),      // ordered and globally coherent
                (49, 12),     // reserved bit
                (49 + 54, 4), // ordered CBV
                (50, 41),     // malformed inline proof
            ] {
                let mut bad = w.buf.clone();
                bad[at] = byte;
                assert!(decode(&bad).is_err(), "byte {at}");
            }
            assert!(decode(&w.buf[..w.buf.len() - 1]).is_err());
        }
        for kind in [
            K::Texture1d { component: 9 },
            K::Texture1dArray { component: 9 },
        ] {
            let selected = il::ResourceAccess {
                kind,
                root_index: Some(proof),
                ..table.clone()
            };
            let bindings = NativeBindings::Dxil(vec![selected, source.clone(), counter.clone()]);
            let mut w = Writer::default();
            put(&mut w, &bindings);
            assert_eq!(w.buf[0], DXIL_V5);
            assert_eq!(decode(&w.buf).unwrap(), bindings);
            // Downgrade, unaligned or missing source, invalid shift/mask,
            // invalid absent-proof payload, missing CBV read, bad UAV flags.
            for (at, byte) in [
                (0, DXIL_V4),
                (50, 41),
                (50, 44),
                (54, 32),
                (57, 1),
                (104 + 4, 1),
                (35 + 54, 0),
                (49 + 108, 4),
            ] {
                let mut bad = w.buf.clone();
                bad[at] = byte;
                assert!(decode(&bad).is_err(), "byte {at}");
            }
            assert!(decode(&w.buf[..w.buf.len() - 1]).is_err());
            // Replace the sole proof with the canonical absent encoding.
            w.buf.copy_within(104..117, 50);
            assert!(decode(&w.buf).is_err());
        }
    }

    #[test]
    fn old_singleton_tables_have_no_stability_proof() {
        let mut w = Writer::default();
        w.u8(DXIL_V1).u64(1).u32(0).u32(4).u32(9).u8(11).u32(0);
        location(
            &mut w,
            L::Table {
                offset: 8,
                index: 2,
            },
        );
        w.u8(1);
        let NativeBindings::Dxil(entries) = decode(&w.buf).unwrap() else {
            unreachable!()
        };
        let r = &entries[0];
        assert_eq!((r.space, r.register, r.flags), (4, 9, 3));
        assert_eq!(r.descriptor_range(6).unwrap(), 2..3);
        assert!(!r.counter && !r.globally_coherent && !r.raster_ordered);
        assert!(r.read && !r.write && !r.nonuniform && !r.atomic && r.index_value.is_none());
    }

    #[test]
    fn texture1d_preserves_logical_kinds_and_rejects_invalid_contracts() {
        for (tag, kind) in [
            (1, K::Texture1d { component: 9 }),
            (6, K::Texture1dArray { component: 9 }),
        ] {
            let mut w = Writer::default();
            w.u8(DXIL_V3).u64(1).u32(0).u32(1).u32(3).u8(tag).u32(9);
            location(
                &mut w,
                L::Table {
                    offset: 8,
                    index: 0,
                },
            );
            w.u8(5).u32(1).u32(0).u32(3).u8(0);
            let bindings = decode(&w.buf).unwrap();
            let NativeBindings::Dxil(entries) = &bindings else {
                unreachable!()
            };
            assert_eq!(entries[0].kind, kind);
            let mut out = Writer::default();
            put(&mut out, &bindings);
            assert_eq!(out.buf, w.buf);
            // CBV, unknown component, sampled integer, root address, SRV write,
            // missing read.
            for (at, value) in [(9, 2), (22, 255), (22, 5), (26, 0), (35, 7), (35, 4)] {
                let mut bad = w.buf.clone();
                bad[at] = value;
                assert!(decode(&bad).is_err(), "byte {at}");
            }
            for (component, access) in [(13, 5), (9, 1)] {
                let mut bad = w.buf.clone();
                bad[22] = component;
                bad[35] = access;
                bad[48] = 1; // Comparison requires a sampled float view.
                assert!(decode(&bad).is_err());
            }
            let mut bad = w.buf.clone();
            bad[9] = 1; // UAV
            bad[35] = 67; // Atomic read/write on a float texture.
            assert!(decode(&bad).is_err());
            w.buf[0] = DXIL_V2;
            w.buf.pop();
            assert!(decode(&w.buf).is_err());
        }
    }
}
