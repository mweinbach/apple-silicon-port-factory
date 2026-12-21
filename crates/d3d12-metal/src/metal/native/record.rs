//! Capture immutable facts. Never read mutable descriptor memory here.
use super::registry::{BoundHeap, BufferAddress, Registry};
use crate::metal::{
    binding::{self, RootState},
    indirect::RootPatch,
};
use dxil_metal::{
    CompiledShader, DescriptorRangeType as Class, RootDescriptorKind,
    RootParameterLayoutKind as Param, RootSignature, ShaderProducer, ShaderStage,
    native::NativeBindings,
    native_dxbc as legacy,
    native_dxil::{Binding, ResourceAccess, ResourceKind as Kind},
    root_signature::flags,
    runtime::DescriptorTableEntry as Slot,
};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock, RwLock};

fn check_dxil_contracts(shader: &CompiledShader, list: &[ResourceAccess]) -> Result<(), String> {
    static VERIFIED: OnceLock<RwLock<HashSet<(u128, u8)>>> = OnceLock::new();
    let cache_key = (shader.key != 0 && super::compat_relaxed_placements())
        .then_some((shader.key, shader.stage as u8));
    if let Some(k) = cache_key {
        if let Some(set) = VERIFIED.get() {
            if set.read().unwrap().contains(&k) {
                return Ok(());
            }
        }
    }
    if list.iter().any(ResourceAccess::guarded_index) && shader.stage != shader.reflection.stage {
        return Err("indexed SRV stage mismatch".into());
    }
    dxil_metal::native_dxil::indexed::check_entry(shader.stage, &shader.reflection.info, list)
        .map_err(|e| e.to_string())?;
    dxil_metal::native_dxil::packed_filter::check_entry(shader.stage, &shader.reflection, list)
        .map_err(|e| e.to_string())?;
    dxil_metal::native_dxil::heap_lod::check_entry(shader.stage, &shader.reflection, list)
        .map_err(|e| e.to_string())?;
    if dxil_metal::native_dxil::mip::contract(list)
        .map_err(|e| e.to_string())?
        .is_some()
        && shader.stage != ShaderStage::Compute
    {
        return Err("mip projection requires a native compute entry".into());
    }
    if !dxil_metal::native_dxil::inactive::contract(list)
        .map_err(|e| e.to_string())?
        .is_empty()
        && shader.stage != ShaderStage::Compute
    {
        return Err("inactive SRVs require a native compute entry".into());
    }
    if let Some(k) = cache_key {
        VERIFIED
            .get_or_init(|| RwLock::new(HashSet::new()))
            .write()
            .unwrap()
            .insert(k);
    }
    Ok(())
}

pub(super) enum Source {
    Root(BufferAddress),
    Table { heap: BoundHeap, table: u64 },
    Static(Arc<binding::StaticSlot>),
}

pub(in crate::metal) struct Check {
    pub(super) key: u128,
    // Original stage ordinal, including inline constants that need no
    // submission check. Heap sample links use this before and after narrowing.
    pub(super) row: usize,
    pub(super) axis: super::axis::Use,
    pub(super) producer: ShaderProducer,
    pub(super) compat: bool,
    pub(super) stage: ShaderStage,
    pub(super) access: ResourceAccess,
    // A singleton span alone need not identify the runtime index. Record
    // whether it was literal or actually narrowed by the inline word proof.
    pub(super) known_index: bool,
    pub(super) required_slots: u32,
    pub(super) published_samplers: usize,
    pub(super) needs_read_write: bool,
    pub(super) requires_isotropic: bool,
    pub(super) heap_dimensions: bool,
    pub(super) r32: Option<super::r32::Access>,
    // Stages with interlocked or coherent word operations need the complete list
    // to identify the emitted access path for each final buffer view.
    pub(super) atomic_stage: Option<Arc<[ResourceAccess]>>,
    pub(super) source: Source,
}

pub(super) fn read_only_raster_access(a: &ResourceAccess) -> bool {
    matches!(a.class, Class::Cbv | Class::Srv | Class::Sampler)
        && a.kind != Kind::AccelerationStructure
        && !(a.write || a.atomic || a.counter || a.globally_coherent || a.raster_ordered)
}

impl Check {
    pub(super) fn sampler_fact(
        &self,
        live: &Registry,
        slot: Slot,
        address: Option<usize>,
    ) -> Result<super::views::SamplerFact, &'static str> {
        match &self.source {
            Source::Static(saved) if address.is_none() && saved.entry == slot => {
                super::views::sampler_fact(&saved.desc)
            }
            Source::Static(_) => Err("static sampler disagrees with its immutable slot"),
            _ => live.sampler(slot, address),
        }
    }

    /// The ordinary draw path can order attachment writes in the render pass.
    /// Keep UAVs (even load-only), ray traversal and every non-raster stage on
    /// the full dependency path. Inline root constants have no Check.
    pub(in crate::metal) fn read_only_draw(&self) -> bool {
        matches!(self.stage, ShaderStage::Vertex | ShaderStage::Fragment)
            && read_only_raster_access(&self.access)
    }

    pub(super) fn diagnostic(&self, reason: String) -> String {
        format!(
            "native descriptor admission for {:?} {:032x}, {:?}{} space {} {:?} {:?}: {reason}",
            self.stage,
            self.key,
            self.access.class,
            self.access.register,
            self.access.space,
            self.access.kind,
            self.access.binding
        )
    }
}

// Both frontends use the same 24-byte ABI. DXBC records carry no distinct
// query/load bit. Treat a typed read as a possible load.
fn dxbc(b: &legacy::Binding, rows: &[legacy::Binding]) -> Result<ResourceAccess, String> {
    use legacy::{Location as L, Resource as R, Scalar};
    let component = |s| match s {
        Scalar::Int => 4,
        Scalar::Uint => 5,
        Scalar::Float => 9,
    };
    let kind = match b.resource {
        R::ConstantBuffer { vectors } => Kind::ConstantBuffer {
            bytes: vectors
                .checked_mul(16)
                .ok_or("DXBC constant buffer size overflow")?,
        },
        R::RawBuffer => Kind::Raw,
        R::StructuredBuffer { stride } => Kind::Structured { stride },
        R::TypedBuffer(s) => Kind::TypedBuffer {
            component: component(s),
        },
        R::Texture2D(s) => Kind::Texture2d {
            component: component(s),
        },
        R::Texture2DArray(s) => Kind::Texture2dArray {
            component: component(s),
        },
        R::TextureCube(s) => Kind::TextureCube {
            component: component(s),
        },
        R::Sampler => Kind::Sampler,
    };
    let binding = match b.location {
        L::Linear { .. } => return Err("standalone DXBC layout has no D3D root binding".into()),
        L::Table { offset, index } => Binding::Table { offset, index },
        L::StaticSampler { offset, index } => Binding::StaticSampler { offset, index },
        L::RootDescriptor { offset } => Binding::Root { offset },
        L::Constants { offset, words } => Binding::Constants { offset, words },
    };
    // Token registers are fixed. Convert register masks to this stage's
    // ordinals before checking final pairs. Without a mask an old float
    // SRV can use any sampler. No sampler means the row cannot filter.
    let links = b.filter_samplers.map(|mask| {
        rows.iter()
            .enumerate()
            .filter_map(|(i, s)| {
                (s.class == Class::Sampler && mask & (1u16 << s.register) != 0).then_some(i as u32)
            })
            .collect::<Box<[_]>>()
    });
    let sampled = b.class == Class::Srv
        && kind.texture_component() == Some(9)
        && (b.comparison
            || links.as_ref().map_or_else(
                || rows.iter().any(|s| s.class == Class::Sampler),
                |s| !s.is_empty(),
            ));
    // Only linked pairs can consume bias or anisotropy. Submission checks
    // every image using that sampler, including hardware-only siblings.
    let linked = b.class == Class::Sampler
        && rows.iter().any(|t| {
            t.filter_samplers
                .is_some_and(|mask| mask & (1u16 << b.register) != 0)
        });
    Ok(ResourceAccess {
        class: b.class,
        space: 0,
        register: b.register,
        kind,
        binding,
        count: Some(1),
        index_value: None,
        root_index: None,
        mip_guard: None,
        inactive: None,
        guarded_raw: false,
        guarded_texture: false,
        indexed_draw: None,
        nonuniform: false,
        flags: 0,
        read: b.read,
        write: b.write,
        atomic: b.atomic,
        globally_coherent: false,
        raster_ordered: false,
        counter: b.counter,
        sampled,
        texel_load: b.read && !b.comparison,
        comparison: b.comparison,
        zero_bias: false,
        sampler_lod: if linked {
            dxil_metal::native_dxil::SamplerLod::DimensionAware
        } else {
            Default::default()
        },
        instruction_clamp: linked.then_some(false),
        heap_lod_samplers: Box::default(),
        fractional_lod: false,
        cube_samplers: None,
        float16_filter: sampled && links.is_some(),
        packed_samplers: links,
    })
}

fn visible(stage: ShaderStage, visibility: u32, flags: u32) -> bool {
    let v = match stage {
        ShaderStage::Compute
        | ShaderStage::RayGeneration
        | ShaderStage::Miss
        | ShaderStage::AnyHit
        | ShaderStage::ClosestHit
        | ShaderStage::Intersection
        | ShaderStage::Callable => 0,
        ShaderStage::Vertex => 1,
        ShaderStage::Hull => 2,
        ShaderStage::Domain => 3,
        ShaderStage::Geometry => 4,
        ShaderStage::Fragment => 5,
        ShaderStage::Amplification => 6,
        ShaderStage::Mesh => 7,
        _ => return false,
    };
    let deny = match v {
        0 => 0,
        6 | 7 => 1 << (v + 2),
        _ => 1 << v,
    };
    (visibility == 0 || visibility == v) && flags & deny == 0
}

fn root_class(kind: RootDescriptorKind) -> Class {
    match kind {
        RootDescriptorKind::Cbv => Class::Cbv,
        RootDescriptorKind::Srv => Class::Srv,
        RootDescriptorKind::Uav => Class::Uav,
    }
}

struct Arguments<'a> {
    rs: &'a RootSignature,
    root: &'a RootState,
    heaps: [BoundHeap; 2],
}

impl Arguments<'_> {
    /// Only the recorded inline argument bytes are immutable. Leave every
    /// selected descriptor in its original live heap until submission.
    fn select(
        &self,
        stage: ShaderStage,
        a: &ResourceAccess,
        list: &[ResourceAccess],
        changes: &[RootPatch],
    ) -> Result<ResourceAccess, String> {
        let Some(proof) = a.root_index else {
            return Ok(a.clone());
        };
        if !proof.has_source(list) {
            return Err("missing inline CBV read for native descriptor index".into());
        }
        let layout = self.rs.layout();
        // source() also checks every inline CBV's register, space, word
        // count and byte offset against this very same global signature.
        let (param, word) = layout
            .parameters
            .iter()
            .enumerate()
            .find_map(|(i, p)| {
                let Param::Constants {
                    num_32bit_values, ..
                } = p.kind
                else {
                    return None;
                };
                let delta = proof.offset.checked_sub(p.offset)?;
                let word = delta / 4;
                (visible(stage, p.visibility, layout.flags)
                    && delta % 4 == 0
                    && word < num_32bit_values)
                    .then_some((i, word))
            })
            .ok_or("missing visible inline root word for native descriptor index")?;
        if changes.iter().any(|p| {
            p.param as usize == param
                && word.checked_sub(p.dest_dword).is_some_and(|d| d < p.dwords)
        }) {
            // No assumption about GPU-written arguments. Validate the
            // original full span, declining when no finite span is known.
            return Ok(a.clone());
        }
        if !self
            .root
            .written
            .as_ref()
            .is_some_and(|w| w.contains(param, word))
        {
            return Err(format!(
                "uninitialized native descriptor index at root parameter {param} word {word}"
            ));
        }
        let at = proof.offset as usize;
        let bytes = self
            .root
            .argument_image()
            .and_then(|b| b.get(at..at + 4))
            .ok_or("native descriptor index outside root image")?;
        a.select_root_word(proof.offset, u32::from_le_bytes(bytes.try_into().unwrap()))
            .map_err(|e| e.to_string())
    }

    fn source(
        &self,
        stage: ShaderStage,
        a: &ResourceAccess,
        selected: &ResourceAccess,
    ) -> Result<Option<Source>, String> {
        if a.globally_coherent
            && (stage != ShaderStage::Compute
                || a.class != Class::Uav
                || crate::metal::device().is_none_or(|dev| dev.apple_gpu_family < 6))
        {
            return Err("device-coherent UAVs require native compute on Apple silicon".into());
        }
        if a.counter
            && (!matches!(
                stage,
                ShaderStage::Compute | ShaderStage::Vertex | ShaderStage::Fragment
            ) || !matches!(a.binding, Binding::Table { .. } | Binding::Heap { .. }))
        {
            return Err("native counter requires a compute, vertex or fragment UAV slot".into());
        }
        if a.raster_ordered && (stage != ShaderStage::Fragment || a.class != Class::Uav || a.atomic)
        {
            return Err("invalid raster-ordered fragment binding".into());
        }
        let layout = self.rs.layout();
        // Match the original base against one logical range. For an
        // unbounded table require coverage through the selected register.
        // Only the checked compute directory can defer the entire extent
        // to a live, pinned heap. Its sentinel register stays unchanged.
        let count = match (a.count, selected.count) {
            (None, Some(1)) => selected
                .register
                .checked_sub(a.register)
                .and_then(|d| d.checked_add(1)),
            (count, _) => count,
        }
        .filter(|&n| n != 0)
        .ok_or("empty or unbounded native descriptor selection has no provable stable extent");
        let value = |off| {
            self.root
                .argument_u64(off)
                .ok_or("root pointer outside the bound image")
        };
        let sampler = a.class == Class::Sampler;
        let heap = self.heaps[usize::from(sampler)];
        let matches = |reg, space| reg == a.register && space == a.space;
        let visible = |v| visible(stage, v, layout.flags);
        if !visible(0) || layout.flags & flags::LOCAL_ROOT_SIGNATURE != 0 {
            return Err("root signature is local or denies this stage".into());
        }
        if (a.class == Class::Cbv) != matches!(a.kind, Kind::ConstantBuffer { .. })
            || sampler != (a.kind == Kind::Sampler)
            || (a.zero_bias || a.instruction_clamp.is_some() || a.sampler_lod != Default::default()) && !sampler
            || a.comparison
                && !sampler
                && (a.class != Class::Srv || a.kind.texture_component() != Some(9))
            || a.write && a.class != Class::Uav
            || a.atomic && !a.write
        {
            return Err("inconsistent native descriptor class or access flags".into());
        }
        let offset = match a.binding {
            Binding::Heap { .. } => {
                if !a.guarded_heap() {
                    count?;
                }
                let flag = if sampler {
                    flags::SAMPLER_HEAP_DIRECTLY_INDEXED
                } else {
                    flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
                };
                if layout.flags & flag == 0 || !matches(u32::MAX, u32::MAX) {
                    return Err("invalid direct heap binding".into());
                }
                return Ok(Some(Source::Table { heap, table: heap.base }));
            }
            Binding::StaticSampler { offset, index } => {
                let s = self
                    .rs
                    .desc()
                    .static_samplers
                    .get(index as usize)
                    .ok_or("static sampler index outside root signature")?;
                if !sampler
                    || count? != 1
                    || layout.static_samplers.is_none_or(|t| t.offset != offset)
                    || !matches(s.shader_register, s.register_space)
                    || !visible(s.visibility)
                    || s.flags != 0
                    || [s.address_u, s.address_v, s.address_w].contains(&4) && s.border_color > 2
                {
                    return Err("static sampler disagrees with the root signature".into());
                }
                let slot = binding::static_sampler_slot(self.rs.hash(), value(offset)?, index)
                    .ok_or("missing immutable sampler table or mismatched address")?;
                return Ok(Some(Source::Static(slot)));
            }
            Binding::Constants { offset, .. }
            | Binding::Root { offset }
            | Binding::Table { offset, .. } => offset,
        };
        let count = count?;
        let p = layout
            .parameters
            .iter()
            .find(|p| p.offset == offset && visible(p.visibility))
            .ok_or("missing visible parameter at the recorded root byte offset")?;
        match (&p.kind, a.binding) {
            (
                Param::Constants {
                    shader_register,
                    register_space,
                    num_32bit_values,
                },
                Binding::Constants { words, .. },
            ) if a.class == Class::Cbv
                && count == 1
                && words == *num_32bit_values
                && matches(*shader_register, *register_space) =>
            {
                Ok(None)
            }
            (
                Param::Descriptor {
                    kind,
                    shader_register,
                    register_space,
                },
                Binding::Root { .. },
            ) if count == 1
                && root_class(*kind) == a.class
                && matches(*shader_register, *register_space) =>
            {
                Ok(Some(Source::Root(BufferAddress::capture(value(offset)?))))
            }
            (Param::DescriptorTable { sampler: s, ranges }, Binding::Table { index, .. })
                if *s == sampler
                    && ranges.iter().any(|r| {
                        let Some(delta) = a.register.checked_sub(r.base_shader_register) else {
                            return false;
                        };
                        r.range_type == a.class
                            && r.register_space == a.space
                            && r.descriptor_offset.checked_add(delta) == Some(index)
                            && delta
                                .checked_add(count)
                                .is_some_and(|end| r.num_descriptors.is_none_or(|n| end <= n))
                    }) =>
            {
                Ok(Some(Source::Table {
                    heap,
                    table: value(offset)?,
                }))
            }
            _ => Err("binding does not match the actual root parameter or range".into()),
        }
    }
}

/// The indirect expander copies the recorded root image, then overwrites these
/// dwords on the GPU. A CPU mirror of the argument buffer can already be stale.
fn patches(rs: &RootSignature, patches: &[RootPatch]) -> Result<(), String> {
    for patch in patches {
        let p = rs
            .layout()
            .parameters
            .get(patch.param as usize)
            .ok_or("native indirect root patch outside signature")?;
        let Param::Constants {
            num_32bit_values, ..
        } = p.kind
        else {
            return Err(format!(
                "native indirect GPU-written root address at parameter {} cannot be validated",
                patch.param
            ));
        };
        if patch.dwords == 0
            || patch
                .dest_dword
                .checked_add(patch.dwords)
                .is_none_or(|n| n > num_32bit_values)
        {
            return Err("native indirect constant patch outside parameter".into());
        }
    }
    Ok(())
}

#[inline]
fn needs_compat_projection_check(shader: &CompiledShader, a: &ResourceAccess) -> bool {
    super::array_uav::fixed(a)
        || super::cube::sampled(a)
        || super::cube::array_sampled(a)
        || super::slice::fixed_read(a)
        || !a.heap_lod_samplers.is_empty()
        || super::r32::access(shader, a).is_some()
}

pub(in crate::metal) fn record_with<'a>(
    out: &mut Vec<Check>,
    root: &RootState,
    heaps: [BoundHeap; 2],
    rs: &RootSignature,
    shaders: impl IntoIterator<Item = &'a CompiledShader>,
    changes: &[RootPatch],
    compat_projection_only: bool,
) -> Result<(), String> {
    patches(rs, changes)?;
    let args = Arguments { rs, root, heaps };
    let mut published_samplers = None;
    let bound = root.rs.as_ref().is_some_and(|r| r.hash() == rs.hash());
    if !changes.is_empty() && !bound {
        return Err("native indirect patches require the pipeline root signature".into());
    }
    for shader in shaders {
        // Older libraries do not pair individual samplers with textures.
        // Check the whole stage. Native DXBC only samples 2D, arrays and cubes.
        let requires_isotropic = matches!(&shader.native_bindings, Some(NativeBindings::Dxil(rows))
            if rows.iter().any(ResourceAccess::samples_line_or_volume));
        let mut limits = matches!(&shader.native_bindings, Some(NativeBindings::Dxil(rows))
            if shader.stage == ShaderStage::Fragment && rows.iter().any(|a| a.raster_ordered))
        .then(super::ordered::Limits::default);
        let compat = compat_projection_only || super::policy::is_compat_native_shader(shader);
        let has_limits = limits.is_some();
        if let Some(NativeBindings::Dxil(list)) = &shader.native_bindings {
            out.reserve(list.len());
        }
        let mut add = |row: usize,
                       original: &ResourceAccess,
                       list: &[ResourceAccess],
                       needs_read_write: bool,
                       atomic_stage: Option<Arc<[ResourceAccess]>>|
         -> Result<(), String> {
            if !bound {
                return Err(
                    "native shader requires its pipeline root signature to be bound".into(),
                );
            }
            if compat
                && super::compat_relaxed_placements()
                && original.index_value.is_some()
                && !original.guarded_index()
                && !original.guarded_heap()
                && matches!(original.binding, Binding::Table { .. })
                && matches!(original.kind, Kind::Raw | Kind::Texture2d { .. })
            {
                // `Profile::Compat` reads dynamically indexed descriptor tables
                // directly without a `PFIndexedDispatch` directory; do not
                // enumerate sparse holes across the whole table on submission.
                return Ok(());
            }
            let access = args
                .select(shader.stage, original, list, changes)
                .map_err(|e| {
                    format!(
                        "native {:?} {:032x} {original:?}: {e}",
                        shader.stage, shader.key
                    )
                })?;
            let source = args.source(shader.stage, original, &access).map_err(|e| {
                format!(
                    "native {:?} {:032x} {access:?}: {e}",
                    shader.stage, shader.key
                )
            })?;
            if let Some(source) = source {
                let required_slots = match &mut limits {
                    Some(limits) => limits.account(list, original, &access)?,
                    None => 0,
                };
                out.push(Check {
                    key: shader.key,
                    row,
                    axis: super::axis::Use::Ordinary,
                    published_samplers: if access.kind == Kind::Sampler {
                        *published_samplers
                            .get_or_insert_with(super::registry::published_sampler_count)
                    } else {
                        0
                    },
                    producer: shader.producer,
                    compat,
                    stage: shader.stage,
                    known_index: original.index_value.is_none()
                        || original.root_index.is_some() && access.root_index.is_none(),
                    heap_dimensions: super::view_lod::heap_dimensions(shader, &access),
                    access,
                    required_slots,
                    needs_read_write,
                    requires_isotropic,
                    r32: super::r32::access(shader, original),
                    atomic_stage,
                    source,
                });
            }
            Ok(())
        };
        match (shader.producer, &shader.native_bindings) {
            (ShaderProducer::NativeDxil, Some(NativeBindings::Dxil(list))) => {
                let pure_proj = compat_projection_only
                    && compat
                    && super::compat_relaxed_placements()
                    && shader.stage == ShaderStage::Compute
                    && changes.is_empty()
                    && !has_limits
                    && !list.iter().any(|a| {
                        a.guarded_index()
                            || a.guarded_heap()
                            || a.mip_guard.is_some()
                            || a.inactive.is_some()
                            || a.kind == Kind::AccelerationStructure
                            || a.raster_ordered
                            || !a.heap_lod_samplers.is_empty()
                            || super::view_lod::heap_dimensions(shader, a)
                    });
                if pure_proj {
                    // Keep every row recorded so `tables::Selection::publish`
                    // still copies all sibling slots when a projection activates;
                    // `Plan::admit_groups` only admits projection-candidate rows.
                    let mut atomic: Option<Arc<[ResourceAccess]>> = None;
                    for (row, a) in list.iter().enumerate() {
                        let need_atomic = (a.atomic || a.globally_coherent)
                            && needs_compat_projection_check(shader, a);
                        if need_atomic && atomic.is_none() {
                            atomic = Some(Arc::from(list.as_slice()));
                        }
                        add(
                            row,
                            a,
                            list,
                            a.needs_texture_read_write(list),
                            if need_atomic { atomic.clone() } else { None },
                        )?;
                    }
                } else {
                    check_dxil_contracts(shader, list)?;
                    let atomic = list
                        .iter()
                        .any(|a| a.atomic || a.globally_coherent)
                        .then(|| Arc::from(list.as_slice()));
                    for (row, a) in list.iter().enumerate() {
                        add(row, a, list, a.needs_texture_read_write(list), atomic.clone())?;
                    }
                }
            }
            (ShaderProducer::NativeDxbc, Some(NativeBindings::Dxbc(list))) => {
                legacy::check_filter_links(list).map_err(|e| e.to_string())?;
                let converted: Vec<ResourceAccess> = list
                    .iter()
                    .map(|b| dxbc(b, list))
                    .collect::<Result<_, _>>()?;
                let atomic = converted
                    .iter()
                    .any(|a| a.atomic)
                    .then(|| Arc::from(converted.as_slice()));
                for (row, (b, a)) in list.iter().zip(&converted).enumerate() {
                    add(row, a, &converted, b.read && b.write, atomic.clone())?;
                }
            }
            _ => {
                return Err(format!(
                    "native stage group has missing or inconsistent binding metadata for {:?} {:032x} ({:?})",
                    shader.stage, shader.key, shader.producer
                ));
            }
        }
        if let Some(limits) = limits {
            let device = crate::metal::device().ok_or("no Metal device for ordered arguments")?;
            limits.check(device.apple_gpu_family)?;
        }
    }
    Ok(())
}
