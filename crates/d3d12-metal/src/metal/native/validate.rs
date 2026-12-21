//! The final slot and its live backing must both satisfy the compiled access.
use super::{
    aliases::{Aliases, Mode, Origin},
    r32,
    read_write::{self, QualifiedUav},
    record::{Check, Source},
    registry::{BufferAddress, Pins, Registry},
    tables::Projection,
    views::View,
    Group, GroupKind, Plan, Step,
};
use crate::{
    format::{self, Num},
    metal::resource::{ViewKey, SWIZZLE_IDENTITY},
    rt::accel,
};
use dxil_metal::{
    native_dxil::{Binding, ResourceKind as Kind, SamplerLod},
    runtime::DescriptorTableEntry as Slot,
    DescriptorRangeType as Class, ShaderStage,
};
use objc2_metal::{MTLReadWriteTextureTier as Tier, MTLTextureType as Texture};

impl Plan {
    pub(super) fn admit_groups<'a>(
        &self,
        live: &'a Registry,
        keep: &mut Pins,
        pages: &mut super::indexed::Cache<'a>,
        cb: &crate::metal::queue::MtlCommandBuffer,
    ) -> Result<(), String> {
        let mut start = 0;
        let mut input_start = 0;
        if let Some(e) = &self.error {
            return Err(e.clone());
        }
        keep.begin_image_list(self.checks_indirect_images && self.steps.iter().any(|s| {
            matches!(s, Step::Group(g) if g.empty.as_ref().is_some_and(|a| a.proof.is_some()))
        }));
        keep.copy_images.extend(self.copy_images.iter().cloned());
        keep.begin_depth_list(self);
        let point = self.render_load_point(cb);
        let mut cut = None;
        let trace_colors = self.steps.iter().any(|s| matches!(s, Step::ColorClear(c) if c.traces_compute()));
        let trace_fragments = self.steps.iter().any(|s| matches!(s, Step::ColorClear(c) if c.traces_fragment()));
        let trace_images = trace_colors
            || self.steps.iter().any(|s| matches!(s, Step::Group(g) if g.handoff.is_some()));
        let trace_samples = self.steps.iter().any(|s| matches!(s, Step::Group(g)
            if g.handoff.as_ref().is_some_and(|a| a.sample_start.is_some() && a.orders_placements())));
        let mut trace_indirect = (self.checks_indirect_images || trace_samples) && self.rays.is_empty();
        for (ordinal, step) in self.steps.iter().enumerate() {
            if point.is_some_and(|p| p.at == ordinal) {
                cut = keep.render_cut();
            }
            let recorded @ &Group {
                direct,
                fragment_reader,
                ref handoff,
                plain_indirect,
                ref tiles,
                ref empty,
                end,
                input_end,
                kind,
                ref tables,
                ref line_heap,
                ref projection,
                ref inactive,
                ref indexed,
                ref draw,
                ref admission_probe,
            } = match step {
                Step::Group(g) => g,
                Step::ColorClear(clear) => {
                    clear.admit(self, live, keep, ordinal)?;
                    continue;
                }
                Step::Access(r) => {
                    r.access(keep)?;
                    keep.fixed_depth(self, ordinal, r);
                    continue;
                }
                Step::Alias(b) => {
                    b.admit(keep)?;
                    continue;
                }
                Step::DepthHandoff(h) => {
                    h.admit(keep)?;
                    continue;
                }
            };
            let group = &self.checks[start..end];
            let inputs = &self.inputs[input_start..input_end];
            // Acceleration structures can reach additional allocations. Keep
            // the conservative rule for those, including inline ray queries.
            let complete = kind != GroupKind::OtherCompute
                && group.iter().all(|c| c.access.kind != Kind::AccelerationStructure);
            if !complete {
                trace_indirect = false;
            }
            keep.depth_group(complete, direct && kind == GroupKind::Compute && inputs.is_empty());
            keep.with_placements(complete, |keep| {
                if let Some(args) = handoff {
                    if !direct {
                        return Err("incomplete direct image dispatch".into());
                    }
                    args.ordinary();
                    // Metal 4 does not retain an argument buffer. This also
                    // covers disabled kernels in ordinary, nonconflicting work.
                    keep.image_arguments.push(args.clone());
                }
                if let Some(args) = tiles {
                    if !plain_indirect || kind != GroupKind::IndirectCompute {
                        return Err("incomplete tiled image dispatch".into());
                    }
                    args.ordinary(inputs, keep)?;
                }
                if let Some(args) = empty {
                    if !plain_indirect || kind != GroupKind::IndirectCompute || tiles.is_some() {
                        return Err("incomplete plain image dispatch".into());
                    }
                    args.ordinary(inputs, keep)?;
                }
                let sampled = handoff.as_ref().is_some_and(|a| a.sample_start.is_some());
                let mut original_sample = if plain_indirect {
                    trace_samples
                } else {
                    sampled && projection.is_some() && inactive.is_none()
                        && indexed.is_none() && line_heap.is_none()
                };
                if trace_images && direct && inputs.is_empty() {
                    keep.begin_images(group, handoff.is_some(), false, sampled);
                    if trace_colors && self.rays.is_empty() {
                        keep.begin_color_reads(ordinal, group, false, false);
                    }
                } else if trace_indirect && plain_indirect && projection.is_none()
                    && inactive.is_none() && indexed.is_none() && line_heap.is_none()
                {
                    keep.begin_images(group, tiles.is_some(), true, false);
                }
                let before_load_cut = point.is_some_and(|p| ordinal < p.at);
                let trace_color_reader = (trace_colors || before_load_cut) && recorded.plain_color_reader(inputs);
                if trace_color_reader {
                    keep.begin_color_reads(ordinal, group, true, before_load_cut);
                }
                let trace_fragment = trace_fragments && fragment_reader;
                if trace_fragment {
                    keep.begin_fragment_reads(ordinal);
                }
                let compat_group = super::compat_relaxed_placements()
                    && !group.is_empty()
                    && group.iter().all(|c| c.compat);
                let skip_alias_spans = compat_group
                    && projection.is_none()
                    && indexed.is_none()
                    && draw.is_none()
                    && tables.as_ref().is_none_or(|t| t.copy.is_none());
                let mut aliases = if skip_alias_spans {
                    let mut a = Aliases::default();
                    a.disable_spans();
                    a
                } else {
                    Aliases::for_group(group)
                };
                // Both dispatch paths record the final tables. The indirect
                // path also contributes the argument and count buffer spans.
                aliases.compute_dispatch = matches!(kind, GroupKind::Compute | GroupKind::IndirectCompute);
                aliases.tables = tables.as_ref().map(|args| {
                    let mut selection = super::tables::Selection::new(kind);
                    selection.copy = args.copy.clone();
                    selection
                });
                if let Some(heap) = line_heap {
                    aliases.line_heap = Some(heap.clone());
                    keep.line_heaps.push(heap.clone());
                }
                if kind == GroupKind::Compute && tables.is_some()
                    && group.iter().any(|c| c.access.globally_coherent && super::array_uav::eligible(c))
                {
                    aliases.shared_arrays = Some(Default::default());
                }
                aliases.indexed_slots = live.indexed_ranges(group, keep)?;
                // Checked dispatch guards refer to the same ordinary root.
                // The indexed directory and any rebased mip below also
                // need the filter words from the selected private pair.
                if let Some(tables) = &mut aliases.tables {
                    tables.select_filters(group, &aliases.indexed_slots, live, keep)?;
                }
                aliases.projection = projection.as_ref().map(super::mip::Selection::new);
                aliases.inactive = inactive.as_deref().map(super::inactive::Selection::new);
                if let (Some(point), Some(cut), Some(first)) = (point, cut, inputs.first()) {
                    self.admit_render_load(keep, point, cut, ordinal, first)
                        .map_err(|e| format!("native descriptor admission: {e}"))?;
                }
                for (i, input) in inputs.iter().enumerate() {
                    input.admit(live, keep, &mut aliases)
                        .map_err(|e| format!("native descriptor admission: {e}"))?;
                    keep.depth_input(self, input_start + i, input);
                }
                if let Some(copy) = tables.as_ref().and_then(|args| args.copy.as_ref()) {
                    copy.check(inputs, keep)?;
                }
                if let Some(args) = empty {
                    keep.stage_shader_accesses(args);
                }
                // When an unguarded `Profile::Compat` compute group runs solely
                // for sibling-view dimension projections, admit only candidate
                // rows here while keeping the full `group` intact so
                // `tables::Selection::publish` still copies every sibling slot
                // if a projection activates.
                let proj_only = compat_group
                    && kind == GroupKind::Compute
                    && handoff.is_none()
                    && tiles.is_none()
                    && empty.is_none()
                    && line_heap.is_none()
                    && projection.is_none()
                    && inactive.is_none()
                    && indexed.is_none()
                    && draw.is_none()
                    && !trace_images
                    && !trace_colors
                    && !trace_fragment
                    && !trace_color_reader
                    && group.iter().all(|c| {
                        !c.access.guarded_index()
                            && !c.access.guarded_heap()
                            && c.access.mip_guard.is_none()
                            && c.access.inactive.is_none()
                            && c.access.kind != Kind::AccelerationStructure
                            && !c.access.raster_ordered
                            && c.access.heap_lod_samplers.is_empty()
                            && !c.heap_dimensions
                            && c.axis == super::axis::Use::Ordinary
                    });
                if proj_only {
                    for (row, check) in group.iter().enumerate() {
                        let a = &check.access;
                        if super::array_uav::fixed(a)
                            || super::cube::sampled(a)
                            || super::cube::array_sampled(a)
                            || super::slice::fixed_read(a)
                            || check.r32.is_some()
                        {
                            check
                                .admit_inner(row, live, keep, &mut aliases, true)
                                .map_err(|e| check.diagnostic(e))?;
                        }
                    }
                } else {
                    // Resolve the actual, narrowed sampler rows under this same
                    // lock before any image (including a private projection).
                    let checks = group.iter().enumerate();
                    let samplers = checks.clone().filter(|(_, c)| c.access.kind == Kind::Sampler);
                    for (row, check) in samplers.chain(checks.filter(|(_, c)| c.access.kind != Kind::Sampler)) {
                        if draw.is_some() && check.access.indexed_draw.is_some() {
                            continue;
                        }
                        if indexed.is_some() && check.access.guarded_index() {
                            continue;
                        }
                        check
                            .admit(row, live, keep, &mut aliases)
                            .map_err(|e| check.diagnostic(e))?;
                    }
                }
                // Resolve directories against the complete ordinary write
                // set. A dense directory adds checked root consumers of its
                // own. A sparse one reads separately published pages.
                if let Some(args) = draw {
                    args.publish(group, live, &mut aliases, keep, pages)?;
                }
                if let Some(args) = indexed {
                    args.publish(group, live, &mut aliases, keep, pages)?;
                }
                aliases
                    .view_lod
                    .check(group, aliases.tables.as_ref(), live, keep)?;
                // Only actual projections/rewrites pin a probed compat pipeline
                // back to `ADMIT_ALWAYS`. Optional descriptor-table `indexed` /
                // `draw` directories are populated whenever admission runs on
                // the probe itself and are safely bypassed on untagged roots.
                let mut used_table_projection = line_heap.is_some();
                let mut used_projection = used_table_projection || handoff.is_some();
                if let Some(args) = tables {
                    let mut selected = aliases.tables.take().ok_or("missing private table selection")?;
                    if let Some(copy) = &args.copy {
                        copy.select(&mut selected, &mut aliases, group, keep)?;
                    }
                    let table_projected = !selected.is_empty();
                    used_table_projection |= table_projected;
                    used_projection |= table_projected;
                    if trace_fragment {
                        keep.check_fragment_tables(&selected);
                    }
                    if (trace_color_reader || (trace_indirect && plain_indirect) || sampled)
                        && group.iter().any(|c| selected.projects(c.access.binding))
                    {
                        original_sample = false;
                        if trace_color_reader {
                            keep.exclude_indirect_color();
                        }
                        if trace_indirect && plain_indirect {
                            keep.exclude_projected_tiles()?;
                        }
                    }
                    selected
                        .publish(args, &self.roots, group, live, keep)
                        .map_err(|e| format!("native descriptor admission: {e}"))?;
                }
                if let Some(args) = projection {
                    let original = aliases.projection.take().ok_or("missing mip selection")?
                        .publish(args, &mut aliases, keep, compat_group)
                        .map_err(|e| match group.iter().find(|c| c.access.mip_guard.is_some()) {
                            Some(check) => check.diagnostic(e),
                            None => format!("native descriptor admission: {e}"),
                        })?;
                    original_sample &= original;
                    used_projection |= !original;
                }
                if let Some(args) = inactive {
                    let original = aliases.inactive.take().ok_or("missing inactive SRV selection")?
                        .publish(args, keep, compat_group)
                        .map_err(|e| format!("native descriptor admission: {e}"))?;
                    used_projection |= !original;
                }
                if !compat_group {
                    aliases.finish_group(group, keep).map_err(|e| match group.first() {
                        Some(check) => format!(
                            "native descriptor admission for group containing {:?} {:032x}: {e}",
                            check.stage, check.key
                        ),
                        None => format!("native descriptor admission: {e}"),
                    })?;
                }
                keep.finish_images(ordinal, handoff.as_ref(), tiles.as_ref(), group, original_sample)?;
                if trace_colors || trace_color_reader || trace_fragment {
                    keep.finish_color_reads();
                }
                if used_table_projection
                    && matches!(kind, GroupKind::Compute | GroupKind::IndirectCompute)
                {
                    super::policy::note_compute_projection();
                }
                if let Some(probe) = admission_probe {
                    super::policy::resolve_probe(probe, used_projection);
                }
                Ok(())
            })?;
            start = end;
            input_start = input_end;
        }
        if start != self.checks.len() || input_start != self.inputs.len() {
            return Err("incomplete native descriptor admission group".into());
        }
        keep.finish_depth_list(self)
    }
}

impl Check {
    pub(super) fn admit(
        &self,
        row: usize,
        live: &Registry,
        keep: &mut Pins,
        aliases: &mut Aliases,
    ) -> Result<(), String> {
        self.admit_inner(row, live, keep, aliases, false)
    }

    fn admit_inner(
        &self,
        row: usize,
        live: &Registry,
        keep: &mut Pins,
        aliases: &mut Aliases,
        proj_only: bool,
    ) -> Result<(), String> {
        match self.source {
            Source::Root(address) => self.root(address, live, keep, aliases),
            Source::Static(ref saved) => {
                self.descriptor(row, saved.entry, self.access.binding, None, live, keep, aliases, proj_only)
            }
            Source::Table { heap, table } => {
                for (index, address, slot) in
                    live.slots(heap, table, &self.access, self.required_slots, keep)?
                {
                    // Copy precisely the slot being checked, including its
                    // metadata. A qualified line below replaces only the ID.
                    if matches!(self.access.binding, Binding::Heap { .. })
                        && self.access.class != Class::Sampler
                    {
                        if let Some(h) = &aliases.line_heap {
                            h.write(index, slot)?;
                        }
                    }
                    let result = if self.access.counter {
                        let gpu = table
                            .checked_add(u64::from(index) * size_of::<Slot>() as u64)
                            .ok_or("counter slot address overflow")?;
                        self.counter(gpu, address, slot, live, keep, aliases)
                    } else {
                        // Two overlapping DXIL selections can reach one field.
                        // Compare the actual argument, including its element.
                        let binding = match self.access.binding {
                            Binding::Table { offset, .. } => Binding::Table { offset, index },
                            Binding::Heap { .. } => Binding::Heap { index },
                            _ => return Err("invalid table binding".into()),
                        };
                        self.descriptor(row, slot, binding, Some(address), live, keep, aliases, proj_only)
                    };
                    result.map_err(|e| {
                        let heap = heap.base;
                        format!("heap {heap:#x} table {table:#x} slot {index}: {e}")
                    })?;
                }
                Ok(())
            }
        }
    }

    fn counter(
        &self,
        address: u64,
        cpu: usize,
        slot: Slot,
        live: &Registry,
        keep: &mut Pins,
        aliases: &mut Aliases,
    ) -> Result<(), String> {
        let exact = live.written_view(Some(cpu), &self.access, slot, &aliases.indexed_slots)?;
        let word = live.counter(&self.access, slot, exact, keep)?;
        let bytes = u64::from(slot.metadata as u32);
        let mode = self.buffer_mode(self.words(Some(&slot)), 0, self.access.binding)?;
        aliases.buffer(slot.gpu_va, slot.gpu_va + bytes, mode);
        aliases.buffer(word, word + 4, Mode::Counter(address));
        Ok(())
    }

    fn words(&self, slot: Option<&Slot>) -> bool {
        if self.producer == dxil_metal::ShaderProducer::NativeDxbc
            && !matches!(self.access.kind, Kind::Raw | Kind::Structured { .. })
        {
            return false;
        }
        self.atomic_stage
            .as_ref()
            .is_some_and(|stage| self.access.uses_atomic_buffer_words(stage, slot))
    }

    // Raw words have one access mode for this entire stage. Interlocked
    // buffer operations can promote even an ordinary SRV load to atomic.
    pub(super) fn raw_read_mode(&self) -> Mode {
        if self.words(None) {
            Mode::AtomicRead
        } else {
            Mode::Read
        }
    }

    fn buffer_mode(&self, words: bool, texture: u64, binding: Binding) -> Result<Mode, String> {
        if self.access.globally_coherent {
            if !words || texture != 0 {
                return Err("unproved device-coherent buffer word access".into());
            }
            return Ok(Mode::CoherentWords);
        }
        if self.access.raster_ordered {
            if words || texture != 0 {
                return Err("ordered buffers require plain device word accesses".into());
            }
            return Ok(Mode::Ordered(binding));
        }
        if self.access.atomic && !words {
            return Err("unproved device word access for buffer atomic".into());
        }
        Ok(match (self.access.class == Class::Uav, words) {
            (false, false) => Mode::Read,
            (false, true) => Mode::AtomicRead,
            (true, false) if texture != 0 => Mode::TextureUav(texture, self.stage),
            (true, false)
                if matches!(self.access.kind, Kind::Raw | Kind::Structured { .. })
                    && self.access.read
                    && !self.access.write
                    && !self.access.counter =>
            {
                Mode::ReadUav
            }
            (true, false) => Mode::Uav,
            (true, true) => Mode::AtomicUav,
        })
    }

    fn root(
        &self,
        address: BufferAddress,
        live: &Registry,
        keep: &mut Pins,
        aliases: &mut Aliases,
    ) -> Result<(), String> {
        let va = address.va();
        // Root addresses have no descriptor length. Prove the first complete
        // element and conservatively include the whole tail in alias checks.
        let bytes = match self.access.kind {
            Kind::AccelerationStructure if self.access.class == Class::Srv => {
                return tlas(address, live, keep, aliases)
            }
            Kind::ConstantBuffer { bytes } if bytes <= 65536 => bytes,
            Kind::Raw => 4,
            Kind::Structured { stride } if stride % 4 == 0 && stride <= 2048 => stride,
            _ => return Err("unsupported native root descriptor kind or size".into()),
        };
        if va == 0 || va % 4 != 0 {
            return Err(format!("null or misaligned root address {va:#x}"));
        }
        let allocation_end = live.buffer_end(address, bytes.into(), Some(self.access.class), keep)?;
        let end = if self.access.class == Class::Cbv {
            va + u64::from(bytes)
        } else {
            allocation_end
        };
        aliases.buffer(
            va,
            end,
            self.buffer_mode(self.words(None), 0, self.access.binding)?,
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn descriptor(
        &self,
        row: usize,
        slot: Slot,
        binding: Binding,
        address: Option<usize>,
        live: &Registry,
        keep: &mut Pins,
        aliases: &mut Aliases,
        proj_only: bool,
    ) -> Result<(), String> {
        let a = &self.access;
        let origin = Origin::descriptor(row, binding);
        let exact = live.written_view(address, a, slot, &aliases.indexed_slots)?;
        // Only the private copy can omit a proven unused entry. A larger
        // grid or indirect command still needs an actual compatible write.
        use super::axis::Use;
        if self.axis != Use::Ordinary {
            let hole = slot == Slot::NULL && !live.managed_texture_null(address, a)?;
            if self.axis == Use::Unused && (hole || slot.gpu_va != 0) {
                return self.exclude(slot, address, exact, live, keep, aliases);
            }
            if hole {
                return Err("reachable dispatch image needs a compatible explicit null SRV write".into());
            }
        }
        // A buffer's low metadata word is its byte count, never a texture LOD.
        if a.class == Class::Srv && a.kind.texture_component().is_some() && slot.gpu_va != 0 {
            return Err("required texture SRV contains a buffer address".into());
        }
        let filter_slot = if let Some(tables) = &aliases.tables {
            tables.filter_slot(binding, slot)?
        } else {
            slot
        };
        if f32::from_bits(slot.metadata as u32) != 0. {
            let legacy = aliases.tables.as_ref().and_then(|t| t.sample_pair);
            if !a.heap_lod_samplers.is_empty()
                || legacy.is_some_and(|p| p.applies(self, binding))
                || self.heap_dimensions
            {
                return super::view_lod::admit(self, slot, filter_slot, exact, live, keep, aliases, origin);
            }
        }
        if a.kind == Kind::Sampler {
            let original = slot;
            let slot = filter_slot;
            let shared = a.instruction_clamp == Some(true) && slot.metadata >> 32 == 0;
            if !shared {
                a.check_descriptor(&slot).map_err(|e| e.to_string())?;
            }
            let fact = self.sampler_fact(live, original, address)?;
            if fact.comparison != a.comparison {
                return Err("sampler comparison mode disagrees with the shader".into());
            }
            fact.check_lod(a, self.stage, self.producer, slot.metadata)?;
            aliases
                .packed_filter
                .sampler(self, fact, slot, original != slot)?;
            if shared {
                a.check_shared_sampler(&slot, fact.limits)
                    .map_err(|e| e.to_string())?;
            }
            if fact.anisotropic
                && self.requires_isotropic
                && a.sampler_lod != SamplerLod::DimensionAware
            {
                return Err("cannot prove isotropic filtering for a sampled 1D or 3D view".into());
            }
            live.check_sampler_id(slot.gpu_va, self.published_samplers)?;
            if let Some(p) = &mut aliases.projection {
                p.sampler(binding, fact.projectable);
            }
            return Ok(());
        }
        // A real structured view can cover a whole number of its own elements
        // without covering a whole number of the shader's. Defer the slot
        // check until we know its actual stride and can require exclusion.
        let check_stride = slot != Slot::NULL && matches!(a.kind, Kind::Structured { .. })
            && exact.is_some() && a.inactive.is_some() && aliases.inactive.is_some();
        // A raw declaration normally forbids any image ID. Only the exact
        // typed publication below can prove the same bounded word accesses
        // with the original slot, including its typed ID for other readers.
        let typed_raw = a.kind == Kind::Raw
            && slot.texture_view_id != 0
            && exact.is_some()
            && super::typed_buffer::raw_reader(self.producer, self.stage, a, self.raw_read_mode());
        // Non-null texture atomics require the stronger check_atomic_texture
        // below. It includes the compiler's normal slot checks.
        if !proj_only
            && !typed_raw
            && !check_stride
            && (slot == Slot::NULL || !a.atomic || a.kind.texture_component().is_none())
        {
            a.check_descriptor(&filter_slot)
                .map_err(|e| e.to_string())?;
        }
        if slot == Slot::NULL {
            if !proj_only && aliases.tables.as_ref().is_some_and(|t| t.array_uav(self)) {
                live.check_array_null(address, self)?;
            }
            return Ok(());
        }
        if proj_only {
            let Some(generation) = exact else {
                return Ok(());
            };
            if slot.texture_view_id == 0 || aliases.tables.is_none() {
                return Ok(());
            }
            let (resource, view) = live.view_for_projection(a.class, slot, generation)?;
            let owner = std::sync::Arc::as_ptr(resource) as usize;
            if let (
                Some(tables),
                View::Texture {
                    ty,
                    dxgi,
                    depth: false,
                    plane_source: None,
                    readable: true,
                    projection_swizzle: Some(swizzle),
                    whole_2d,
                    mips,
                    slices,
                    ..
                },
            ) = (&mut aliases.tables, view)
            {
                if self.r32 == Some(r32::Access::Load) {
                    tables.uint_loads.push(generation);
                }
                let projection = match *ty {
                    Texture::TypeCubeArray => super::cube::projection(self).filter(|p| *p == Projection::Cube),
                    Texture::TypeCube => super::cube::projection(self).filter(|p| *p == Projection::CubeArray),
                    Texture::Type2DArray if slices.1 == 1
                        && super::slice::compatible(self, *dxgi) == Some(Projection::Image) => Some(Projection::Image),
                    Texture::Type2D if super::slice::compatible(self, *dxgi) == Some(Projection::Array) => Some(Projection::Array),
                    Texture::Type2D if tables.array_uav(self) => Some(Projection::ArrayUav),
                    Texture::Type2D if *dxgi == 42 && *whole_2d && *swizzle == SWIZZLE_IDENTITY
                        && self.r32 == Some(r32::Access::Sample) => Some(Projection::Float(generation)),
                    _ => None,
                };
                if let Some(projection) = projection {
                    resource.pin(keep)?;
                    if projection != Projection::ArrayUav {
                        let effective = if matches!(projection, Projection::Float(_)) { 41 } else { *dxgi };
                        format(self, a.kind.texture_component().unwrap(), effective, false, false)?;
                    }
                    let id = keep.retype(
                        owner,
                        slot.texture_view_id,
                        ViewKey {
                            format: format::info(*dxgi).mtl.0,
                            ty: ty.0,
                            mips: *mips,
                            slices: *slices,
                            swizzle: *swizzle,
                            min_lod_bits: slot.metadata as u32,
                        },
                        projection,
                    )?;
                    tables.insert(binding, projection, id)?;
                    if projection != Projection::ArrayUav {
                        aliases.texture_from(owner, *mips, *slices, Mode::Read, origin);
                    }
                }
            }
            return Ok(());
        }
        match a.kind {
            Kind::AccelerationStructure => return tlas(slot.gpu_va.into(), live, keep, aliases),
            Kind::ConstantBuffer { .. } => {
                if slot.metadata > 65536 {
                    return Err("CBV exceeds 64 KiB".into());
                }
                live.buffer(slot.gpu_va, slot.metadata, keep)?;
                keep.image_cbv(self, slot, || live.written_cbv(address, slot) == Ok(true));
                if let Some(p) = &mut aliases.inactive {
                    p.cbv(a, binding, slot.gpu_va, slot.metadata, || {
                        live.written_cbv(address, slot)
                    })?;
                }
                aliases.buffer(slot.gpu_va, slot.gpu_va + slot.metadata, Mode::Read);
                return Ok(());
            }
            _ => {}
        }
        let stride_hint = match (self.compat && exact.is_none() && a.class == Class::Srv, a.kind) {
            (true, Kind::Structured { stride }) if stride != 0 && stride != 4 => Some(stride),
            _ => None,
        };
        let (resource, view, source) = live.view_with_stride(a.class, slot, exact, stride_hint, keep)?;
        if exact.is_some() {
            keep.depth_view(self, resource, view, source);
            keep.image_view(self, resource, view, source);
            keep.color_view(self, resource, view);
        }
        let owner = std::sync::Arc::as_ptr(resource) as usize;
        if !self.compat {
            if let View::Texture { dxgi, mips, half_metadata, .. } = *view {
                aliases
                    .packed_filter
                    .policy(self)?
                    .check_view(dxgi, filter_slot, mips.1, half_metadata)?;
            }
        }
        if aliases.line_heap.is_some()
            && exact.is_some()
            && super::line::project(self, slot, owner, view, keep, aliases, origin)?
        {
            return Ok(());
        }
        let mut projected_uav = None;
        if let (
            Some(generation),
            Some(tables),
            View::Texture {
                ty,
                dxgi,
                depth: false,
                plane_source: None,
                readable: true,
                projection_swizzle: Some(swizzle),
                whole_2d,
                mips,
                slices,
                ..
            },
        ) = (exact, &mut aliases.tables, view)
        {
            if self.r32 == Some(r32::Access::Load) {
                tables.uint_loads.push(generation);
            }
            let projection = match *ty {
                Texture::TypeCubeArray => super::cube::projection(self).filter(|p| *p == Projection::Cube),
                Texture::TypeCube => super::cube::projection(self).filter(|p| *p == Projection::CubeArray),
                Texture::Type2DArray if slices.1 == 1
                    && super::slice::compatible(self, *dxgi) == Some(Projection::Image) => Some(Projection::Image),
                Texture::Type2D if super::slice::compatible(self, *dxgi) == Some(Projection::Array) => Some(Projection::Array),
                Texture::Type2D if tables.array_uav(self) => Some(Projection::ArrayUav),
                Texture::Type2D if *dxgi == 42 && *whole_2d && *swizzle == SWIZZLE_IDENTITY
                    && self.r32 == Some(r32::Access::Sample) => Some(Projection::Float(generation)),
                _ => None,
            };
            if let Some(projection) = projection {
                if projection != Projection::ArrayUav {
                    let effective = if matches!(projection, Projection::Float(_)) { 41 } else { *dxgi };
                    format(self, a.kind.texture_component().unwrap(), effective, false, false)?;
                }
                let id = keep.retype(
                    owner,
                    slot.texture_view_id,
                    ViewKey {
                        format: format::info(*dxgi).mtl.0,
                        ty: ty.0,
                        mips: *mips,
                        slices: *slices,
                        swizzle: *swizzle,
                        min_lod_bits: slot.metadata as u32,
                    },
                    projection,
                )?;
                tables.insert(binding, projection, id)?;
                if projection == Projection::ArrayUav {
                    // Only the dimension has changed. Apply normal UAV format,
                    // device, coherence and overlap checks to the actual ID.
                    projected_uav = Some(id);
                } else {
                    aliases.texture_from(owner, *mips, *slices, Mode::Read, origin);
                    return Ok(());
                }
            }
        }
        let words = self.words(Some(&slot));
        let mut qualified_buffer = false;
        let bytes = match (a.kind, view) {
            (Kind::Raw, View::Raw) if !typed_raw => u64::from(slot.metadata as u32),
            (Kind::Raw, View::Typed { dxgi: 38, bytes, qualified_source: Some(id) })
                if typed_raw && *id == source.texture_view_id =>
            {
                aliases.raw_vertex = Some((self.key, a.register, a.space));
                *bytes
            }
            (Kind::Structured { stride }, View::Structured(s))
                if stride == *s || aliases.inactive.as_mut()
                    .is_some_and(|p| p.request(a.inactive, exact.is_some())) =>
            {
                if check_stride {
                    let mut physical = a.clone();
                    physical.kind = Kind::Structured { stride: *s };
                    physical.check_descriptor(&slot).map_err(|e| e.to_string())?;
                }
                u64::from(slot.metadata as u32)
            }
            (Kind::TypedBuffer { component }, View::Typed { dxgi, bytes, qualified_source }) => {
                if words
                    && (!matches!((component, *dxgi), (5, 42) | (4, 43))
                        || *bytes != u64::from(slot.metadata as u32)
                        || slot.gpu_va % 4 != 0)
                {
                    return Err(
                        "atomic buffer words require an exact writable R32 integer UAV".into(),
                    );
                }
                let rw = self.needs_read_write && slot.texture_view_id != 0 && !words;
                qualified_buffer = rw
                    && aliases.compute_dispatch
                    && exact.is_some()
                    && *dxgi == 17
                    && *qualified_source == Some(source.texture_view_id)
                    && super::typed_buffer::fixed(a);
                format(self, component, *dxgi, rw, qualified_buffer)?;
                *bytes
            }
            (
                kind,
                View::Texture {
                    ty,
                    dxgi,
                    depth,
                    plane_source,
                    projection_swizzle,
                    ordinary_depth,
                    readable,
                    whole_2d,
                    qualified_uav,
                    mips,
                    slices,
                    atomic,
                    ..
                },
            ) if matches!(
                (kind, *ty),
                (Kind::Texture1d { .. }, Texture::Type1D)
                    | (Kind::Texture1dArray { .. }, Texture::Type1DArray)
                    | (Kind::Texture2d { .. }, Texture::Type2D)
                    | (Kind::Texture2dArray { .. }, Texture::Type2DArray)
                    | (Kind::Texture3d { .. }, Texture::Type3D)
                    | (Kind::TextureCube { .. }, Texture::TypeCube)
                    | (Kind::TextureCubeArray { .. }, Texture::TypeCubeArray)
            ) || projected_uav.is_some() || (!*depth && plane_source.is_none()
                && matches!((kind, *ty),
                    (Kind::Texture2d { .. }, Texture::Type2DArray)
                    | (Kind::Texture2dArray { .. }, Texture::Type2D))
                && aliases.inactive.as_mut().is_some_and(|p| p.request(a.inactive, exact.is_some()))) =>
            {
                if let Some(id) = plane_source {
                    // source is the implicit ID of the actual retained view
                    // copied to the final pool slot. Keep both planes under
                    // the same owner for ordinary read/write alias checks.
                    if *id != source.texture_view_id {
                        return Err(
                            "D32S8 pool slot does not contain the checked Metal view".into()
                        );
                    }
                    // The depth view supplies (D, 0, 0, 1) to ordinary reads.
                    // Comparison instructions use its red depth value directly.
                    // Stencil remains an integer load through a separate view.
                    let supported = match (*dxgi, kind.texture_component()) {
                        (21, Some(9)) => !a.comparison || a.sampled,
                        (22, Some(5)) => !a.comparison && !a.sampled && a.texel_load,
                        _ => false,
                    };
                    if !matches!(
                        self.producer,
                        dxil_metal::ShaderProducer::NativeDxil
                            | dxil_metal::ShaderProducer::NativeDxbc
                    )
                        || !matches!(self.stage, ShaderStage::Compute | ShaderStage::Vertex | ShaderStage::Fragment)
                        || a.class != Class::Srv
                        || !a.read
                        || a.write
                        || a.atomic
                        || a.globally_coherent
                        || a.raster_ordered
                        || a.counter
                        || !supported
                    {
                        return Err("D32S8 requires a native compute, vertex or fragment float depth read, depth comparison or unsigned stencil load".into());
                    }
                    aliases.texture_from(owner, *mips, *slices, Mode::Read, origin);
                    return Ok(());
                }
                if a.comparison && !*depth {
                    return Err("comparison sampling requires a D32 or D16 depth view".into());
                }
                if *depth
                    && !a.comparison
                    && !(*ordinary_depth
                        && a.class == Class::Srv
                        && matches!(kind, Kind::Texture2d { component: 9 }))
                {
                    return Err(
                        "ordinary depth access requires a 2D float SRV with single-channel defaults"
                            .into(),
                    );
                }
                if a.atomic {
                    let t = atomic
                        .as_ref()
                        .ok_or("no ShaderAtomic allocation provenance")?;
                    a.check_atomic_texture(&source, &t.view, t.usage)
                        .map_err(|e| e.to_string())?;
                }

                // The original published view must match the retained source.
                // For a projection, retype also verified its actual sibling.
                // Use the final ID for aliases in either case.
                let array = matches!(kind, Kind::Texture2dArray { .. });
                let exact_shape = if array {
                    (*ty == Texture::Type2DArray || projected_uav.is_some())
                        && exact.is_some()
                        && *projection_swizzle == Some(SWIZZLE_IDENTITY)
                        && aliases.tables.as_ref().is_some_and(|t| t.array_uav(self))
                } else {
                    *ty != Texture::Type2DArray
                };
                let exact_rw = exact_shape
                    && *qualified_uav == Some(QualifiedUav::ReadWrite(source.texture_view_id));
                // Only the final tracked write can identify this interpretation.
                // Recheck the actual source of the published pool ID too.
                let unorm_store = exact.is_some()
                    && projected_uav.is_none()
                    && *qualified_uav == Some(QualifiedUav::UnormStore(source.texture_view_id))
                    && read_write::unorm_store(self.producer, self.stage, self.needs_read_write, a);
                let texture_id = projected_uav.unwrap_or(slot.texture_view_id);
                let mode = if array && self.needs_read_write && exact_rw {
                    let shared = aliases.shared_arrays.get_or_insert_with(Default::default);
                    if !shared.note(self, texture_id, exact) {
                        return Err(format!("incompatible overlapping texture mip {} array accesses", mips.0));
                    }
                    Mode::ArrayReadWrite(texture_id)
                } else if a.globally_coherent {
                    if !self.needs_read_write {
                        return Err("unproved device-coherent texture access".into());
                    }
                    // The live atomic check above also applies to coherent
                    // views. Don't mix atomic and ordinary accesses even
                    // through the same coherent texture ID.
                    if a.atomic {
                        Mode::CoherentAtomicTexture(texture_id)
                    } else {
                        Mode::CoherentTexture(texture_id)
                    }
                } else if a.raster_ordered {
                    Mode::Ordered(binding)
                } else if a.atomic {
                    Mode::AtomicTexture(texture_id)
                } else if unorm_store {
                    aliases.unorm_store(binding)
                } else if self.needs_read_write && exact_rw {
                    Mode::ReadWriteTexture(binding)
                } else if a.class == Class::Uav {
                    Mode::TextureUav(texture_id, self.stage)
                } else {
                    Mode::Read
                };
                if let Some(shared) = &mut aliases.shared_arrays {
                    if matches!(mode, Mode::TextureUav(..) | Mode::CoherentTexture(_)) {
                        shared.note(self, texture_id, exact.filter(|_| projection_swizzle.is_some()));
                    }
                }
                let mut origin = origin;
                if let Some(copy) = aliases.tables.as_ref().and_then(|t| t.copy.as_ref()) {
                    if mode == Mode::Read && exact.is_some()
                        && *ty == Texture::Type2D && *dxgi == 41 && !*depth && *readable
                        && *mips == (0, 1) && *slices == (0, 1)
                        && *projection_swizzle == Some(SWIZZLE_IDENTITY)
                        && copy.matches(self, resource, source)
                    {
                        origin = origin.copy_candidate();
                    }
                }
                match &mut aliases.projection {
                    Some(p) if a.mip_guard.is_some() && mode == Mode::Read && !*depth => {
                        p.view(
                            owner,
                            slot.texture_view_id,
                            filter_slot.metadata,
                            *mips,
                            *slices,
                        )?;
                    }
                    _ => aliases.texture_from(owner, *mips, *slices, mode, origin),
                }

                if a.raster_ordered && !readable {
                    return Err("raster-ordered read_write texture lacks ShaderRead usage".into());
                }
                if unorm_store {
                    return check_support(self, *dxgi, false, false);
                }
                return format(
                    self,
                    kind.texture_component().unwrap(),
                    *dxgi,
                    self.needs_read_write,
                    if a.raster_ordered { *whole_2d } else { exact_rw },
                );
            }
            _ => return Err(format!("incompatible live view {view:?}")),
        };
        live.view_buffer(resource, exact, slot.gpu_va, bytes, a.class)?;
        let mode = if qualified_buffer {
            // Even two slots containing the same ID cannot alias this
            // argument. Compare the whole view in buffer address space.
            Mode::ReadWriteTexture(binding)
        } else {
            self.buffer_mode(words, slot.texture_view_id, binding)?
        };
        aliases.buffer(slot.gpu_va, slot.gpu_va + bytes, mode);
        Ok(())
    }
}

fn tlas(address: BufferAddress, live: &Registry, keep: &mut Pins, aliases: &mut Aliases) -> Result<(), String> {
    let va = address.va();
    // A null AS is a defined miss.
    if va == 0 {
        return Ok(());
    }
    let Some((true, instances, _)) = accel::entry_info(va) else {
        return Err(format!(
            "no live top-level acceleration structure at {va:#x}"
        ));
    };
    if va % 256 != 0 {
        return Err("misaligned acceleration structure".into());
    }
    // The AS registry retires the private Metal objects on all queue
    // timelines when their D3D result buffers die. Keep the public header
    // and per-instance contributions resident on this timeline too.
    let bytes = accel::result_size(instances);
    live.buffer(address, bytes, keep)?;
    aliases.buffer(va, va + bytes, Mode::Read);
    Ok(())
}

pub(in crate::metal) fn check_component(component: u32, dxgi: u32) -> Result<(), String> {
    let info = format::info(dxgi);
    let compatible = match component {
        4 => info.num == Num::Sint,
        5 => info.num == Num::Uint,
        9 => matches!(info.num, Num::Float | Num::Unorm | Num::Snorm | Num::Srgb),
        13 => info.num == Num::Snorm,
        14 => matches!(info.num, Num::Unorm | Num::Srgb),
        _ => false,
    };
    if !compatible {
        return Err(format!(
            "incompatible numeric format {} for component {component}",
            info.name
        ));
    }
    Ok(())
}

pub(super) fn format(
    check: &Check,
    component: u32,
    dxgi: u32,
    rw: bool,
    qualified_view: bool,
) -> Result<(), String> {
    check_component(component, dxgi)?;
    check_support(check, dxgi, rw, qualified_view)
}

fn check_support(
    check: &Check,
    dxgi: u32,
    rw: bool,
    qualified_view: bool,
) -> Result<(), String> {
    let a = &check.access;
    let info = format::info(dxgi);
    let (support, extra) = format::support(dxgi);
    let mut can_load = extra & format::support2::UAV_TYPED_LOAD != 0;
    if rw {
        let tier = read_write::tier();
        if a.raster_ordered {
            can_load |= super::ordered::admit(check, dxgi, qualified_view, tier)?;
        } else if matches!(a.kind, Kind::TypedBuffer { component: 5 }) && dxgi == 17 {
            if !qualified_view {
                return Err("RG32Uint read_write buffer requires one tracked, exact, fixed read/write UAV in a compute dispatch".into());
            }
            read_write::require_device(check, info.name, tier)?;
            can_load = true;
        } else if matches!(a.kind, Kind::Texture2d { .. } | Kind::Texture2dArray { .. } | Kind::Texture3d { .. }) {
            can_load |= super::read_write::admit(check, dxgi, qualified_view, tier)?;
        }
        if !can_load
            || !(tier == Tier::Tier2 || tier == Tier::Tier1 && matches!(dxgi, 41..=43))
        {
            return Err(format!(
                "Metal cannot bind {} for read_write on {tier:?}",
                info.name
            ));
        }
    }
    if a.class == Class::Uav
        && (support & format::support1::TYPED_UNORDERED_ACCESS_VIEW == 0
            || a.texel_load && !can_load
            || a.write && extra & format::support2::UAV_TYPED_STORE == 0)
    {
        return Err(format!("unsupported typed UAV access to {}", info.name));
    }
    Ok(())
}
