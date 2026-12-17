//! Isolated single-dispatch Metal 4 execution. There is intentionally no PSO
//! cache lookup by original shader key or entry name. A candidate with the same
//! entry name must actually execute its own supplied library.

use super::transfer::{barrier, Footprint, Shared};
use super::*;
use crate::metal::{
    binding,
    cmdlist::{CommandAllocator, CommandList},
    descriptor::{heap_kind, resource_heap, sampler_heap, DescriptorHeap},
    device, pipeline,
    queue::{ListType, Queue},
    resource::Resource,
    views,
};
use crate::types::{heap_type, HeapProperties};
use dxil_metal::runtime::{
    DescriptorTableEntry, ARGUMENT_BUFFER_BIND_POINT, DESCRIPTOR_HEAP_BIND_POINT, SAMPLER_HEAP_BIND_POINT,
};
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{ComputeWaveRequirement, ResourceAccess},
    ShaderProducer,
};
use dxil_metal::{DescriptorRangeType as Class, ResourceLocation, ResourceType, RootSignature};
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_metal::*;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

mod native;
mod timing;
pub(crate) use native::registering_native_replay;
pub use timing::{GpuInterval, SampleComparison, TimedReplay};

/// The candidate must use exactly the captured dispatch shape and logical
/// registers. Linear offsets are bytes at buffer(2), keyed by class/space/slot.
#[derive(Clone, Copy, Debug)]
pub enum Layout<'a> {
    Compatible,
    Linear(&'a [ResourceLocation]),
}

fn size([x, y, z]: [u32; 3]) -> MTLSize {
    MTLSize { width: x as usize, height: y as usize, depth: z as usize }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SnapshotSpec {
    pub(super) flags: u32,
    pub(super) non_null: u64,
    pub(super) null: u64,
    pub(super) max_tg_hint: u32,
}

fn pipeline_state(
    s: &Snapshot,
    k: &Kernel,
    spec: Option<SnapshotSpec>,
) -> Result<Retained<pipeline::MtlComputePipeline>, String> {
    let d = device().ok_or("no Metal 4 device")?;
    let data = dispatch2::DispatchData::from_bytes(&k.metallib);
    let lib = d.dev.newLibraryWithData_error(&data).map_err(|e| format!("loading replay metallib: {e}"))?;
    // The Metal validation layer can abort the process on an invalid pipeline
    // descriptor. Check the candidate against its own library first.
    let function = lib
        .newFunctionWithName(&NSString::from_str(&k.entry))
        .ok_or_else(|| format!("missing Metal entry {}", k.entry))?;
    if function.functionType() != MTLFunctionType::Kernel {
        return Err(format!("{} is not a compute kernel", k.entry));
    }
    let mut constants: HashMap<_, _> = k.constants.iter().map(|c| (c.name.as_str(), c.ty)).collect();
    for declared in function.functionConstantsDictionary().allValues().iter() {
        let name = declared.name().to_string();
        match constants.remove(name.as_str()) {
            Some(ty) if ty as usize == declared.r#type().0 => {}
            None if !declared.required() && (k.needs_constants || !k.constants.is_empty()) => {}
            _ => {
                return Err(format!(
                    "missing or mistyped function constant {name} for {}",
                    k.entry
                ))
            }
        }
    }
    if let Some(name) = constants.keys().next() {
        return Err(format!("unknown function constant {name} for {}", k.entry));
    }
    let flags_bytes = spec.map(|sp| sp.flags.to_le_bytes());
    let nn_bytes = spec.map(|sp| sp.non_null.to_le_bytes());
    let null_bytes = spec.map(|sp| sp.null.to_le_bytes());
    let mut overrides: Vec<(&str, MTLDataType, &[u8])> = Vec::new();
    if spec.is_some() {
        use dxil_metal::native_dxil as nd;
        for c in &k.constants {
            if c.name == nd::PF_SPEC_FLAGS_FC_NAME && c.ty == nd::PF_SPEC_FLAGS_MTL_TYPE {
                overrides.push((
                    nd::PF_SPEC_FLAGS_FC_NAME,
                    MTLDataType::UInt,
                    flags_bytes.as_ref().unwrap().as_slice(),
                ));
            } else if c.name == nd::PF_SPEC_NON_NULL_FC_NAME && c.ty == nd::PF_SPEC_MASK_MTL_TYPE {
                overrides.push((
                    nd::PF_SPEC_NON_NULL_FC_NAME,
                    MTLDataType::ULong,
                    nn_bytes.as_ref().unwrap().as_slice(),
                ));
            } else if c.name == nd::PF_SPEC_NULL_FC_NAME && c.ty == nd::PF_SPEC_MASK_MTL_TYPE {
                overrides.push((
                    nd::PF_SPEC_NULL_FC_NAME,
                    MTLDataType::ULong,
                    null_bytes.as_ref().unwrap().as_slice(),
                ));
            }
        }
    }
    let f = pipeline::specialize_constants(
        &lib,
        &k.entry,
        k.needs_constants,
        &k.constants,
        &overrides,
        k.tbuf_masks,
    );
    let desc = MTL4ComputePipelineDescriptor::new();
    desc.setComputeFunctionDescriptor(Some(&f));
    let total = k.threads.iter().product::<u32>() as usize;
    let coalesced = spec.is_some_and(|sp| {
        (sp.flags & dxil_metal::native_dxil::PF_SPEC_COALESCE_TG) != 0
    });
    if s.identity.pin_tg && !coalesced {
        desc.setMaxTotalThreadsPerThreadgroup(total);
        desc.setRequiredThreadsPerThreadgroup(size(k.threads));
        desc.setThreadGroupSizeIsMultipleOfThreadExecutionWidth(total.is_multiple_of(32));
    } else if coalesced {
        let cap = spec.map_or(0, |sp| sp.max_tg_hint as usize);
        if cap >= total && cap < 1024 {
            desc.setMaxTotalThreadsPerThreadgroup(cap);
        }
    }
    if s.identity.immutable {
        pipeline::apply_immutable_pipeline_options(&desc);
        desc.setSupportBinaryLinking(false);
        desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
    }
    pipeline::apply_compute_scheduling_options(&desc, &s.identity.scheduling);
    // The immutable options already include the device's validation request.
    // Override only that field on other descriptors, retaining captured options.
    let validate = d.shader_validation;
    if validate && !s.identity.immutable {
        let options = desc.options().unwrap_or_else(MTL4PipelineOptions::new);
        options.setShaderValidation(MTLShaderValidation::Enabled);
        desc.setOptions(Some(&options));
    }
    let compiler = d
        .dev
        .newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new())
        .map_err(|e| format!("creating replay Metal 4 compiler: {e}"))?;
    let pso = compiler
        .newComputePipelineStateWithDescriptor_compilerTaskOptions_error(&desc, None)
        .map_err(|e| format!("building replay pipeline for {}: {e}", k.entry))?;
    if validate {
        // SAFETY: This is a live MTLComputePipelineState on a Metal 4 device.
        // Query the compiled state. A debug device or descriptor alone is
        // insufficient evidence that this particular library is instrumented.
        if unsafe { pso.shaderValidation() } != MTLShaderValidation::Enabled {
            return Err(format!("shader validation requested but inactive for {}", k.entry));
        }
        eprintln!("dispatch replay: verified Metal shader validation on compute pipeline");
    }
    if total > pso.maxTotalThreadsPerThreadgroup() {
        return Err("candidate cannot run captured threadgroup size".into());
    }
    Ok(pso)
}

struct Image {
    resource: Resource,
    footprint: Footprint,
    upload: Shared,
    readback: Shared,
}

impl Image {
    fn restore(image: &ResourceImage) -> Result<Self, String> {
        let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
        let resource =
            Resource::new_committed(&image.desc, &hp, MTLTextureUsage::PixelFormatView, "dispatch replay")
                .map_err(|e| format!("restoring resource: {e:?}"))?;
        let footprint = Footprint::new(&image.desc)?;
        let upload = footprint.upload(&image.before)?;
        let readback = Shared::new(footprint.staging_size)?;
        Ok(Self { resource, footprint, upload, readback })
    }
}

fn sampler_desc(words: [u32; 13]) -> views::SamplerDesc {
    // SamplerDesc is repr(C), exactly thirteen 32-bit integer/float
    // words, the same bit-preserving key used in views::sampler_state.
    unsafe { std::mem::transmute(words) }
}

fn entry(
    d: &Descriptor,
    images: &[Image],
    native_slot: Option<Slot>,
) -> Result<[u8; ENTRY], String> {
    let get = |id: u32| &images[id as usize].resource;
    let e = match d {
        Descriptor::OmittedTextures(_) | Descriptor::UnwrittenTexture | Descriptor::NullTextureSrv(_) => {
            return Err("texture subset requires guarded native replay".into())
        }
        Descriptor::UnwrittenRaw => return Err("unwritten raw slot requires guarded native replay".into()),
        Descriptor::NullTextureUav(_) => return Err("null texture UAV requires guarded native replay".into()),
        // These exact bytes were present in the captured heap. No zero
        // without a known write is turned into a managed null on replay.
        Descriptor::ZeroFixedSrv { .. } | Descriptor::NullOtherSrv(_)
        | Descriptor::NullBufferSrv(_) | Descriptor::NullFixedTextureSrv(_) => return Ok([0; ENTRY]),
        Descriptor::Sampler(words) => {
            return views::sampler_entry_for(&sampler_desc(*words), native_slot.is_some())
        }
        Descriptor::Texture {
            resource,
            view: v,
            metadata,
            ..
        } => {
            let min_lod = if native_slot.is_some_and(|s| s.class == Class::Srv) {
                f32::from_bits(*metadata as u32)
            } else {
                0.0
            };
            let id = get(*resource)
                .texture_view_id_swizzled_min_lod(
                    MTLPixelFormat(v.format),
                    MTLTextureType(v.ty),
                    v.mips,
                    v.slices,
                    v.swizzle,
                    min_lod,
                )
                .ok_or_else(|| format!("cannot recreate texture view {v:?}"))?;
            DescriptorTableEntry { gpu_va: 0, texture_view_id: id, metadata: *metadata }
        }
        Descriptor::Buffer { resource, offset, metadata, texture, .. } => {
            let id = if let Some(t) = texture {
                let v = t.view;
                let d = device().ok_or("no Metal device")?;
                let fmt = MTLPixelFormat(v.format);
                if !crate::metal::resource::is_texture_buffer_format_supported(d, fmt, v.writable) {
                    return Err(format!("unsupported texture-buffer format on replay device: {v:?}"));
                }
                let alignment = d.dev.minimumTextureBufferAlignmentForPixelFormat(fmt).max(1) as u64;
                if !v.offset.is_multiple_of(alignment) {
                    return Err(format!(
                        "buffer view needs {alignment}-byte alignment on replay device: {v:?}"
                    ));
                }
                if native_slot.is_some_and(|s| s.psv_type == 9) {
                    // Snapshot validation proved writable identity R32Uint
                    // and the exact extent including the element bias.
                    get(t.resource)
                        .counter_texture(v.offset, v.elements)
                        .ok_or("cannot recreate atomic counter view")?
                        .0
                } else {
                    get(t.resource)
                        .buffer_texture_view_id_swizzled(fmt, v.offset, v.elements, v.writable, v.swizzle)
                        .ok_or_else(|| format!("cannot recreate buffer view {v:?}"))?
                }
            } else {
                0
            };
            DescriptorTableEntry {
                gpu_va: get(*resource).gpu_va + offset,
                texture_view_id: id,
                metadata: *metadata,
            }
        }
    };
    Ok(e.to_bytes())
}

// Compatible timing reuses the heaps. Restore reference depth mappings
// and sampler words before every reference submission.
enum VariantSlot {
    Srv {
        index: u32,
        recorded: [u8; ENTRY],
        native: views::Encoded,
    },
    Sampler {
        index: u32,
        words: [u32; 13],
        recorded: [u8; ENTRY],
    },
}

impl VariantSlot {
    // Restore both the bytes and the provenance checked at native submission.
    // The previous dispatch has completed before either heap is changed.
    fn restore(&self, heaps: &[DescriptorHeap; 2], use_native: bool) -> Result<(), String> {
        match *self {
            Self::Srv {
                index,
                recorded,
                native,
            } => {
                if use_native {
                    write_native(&heaps[0], index, Class::Srv, native)?;
                } else {
                    write_slot(&heaps[0], index, recorded);
                }
            }
            Self::Sampler {
                index,
                words,
                recorded,
            } => {
                if use_native {
                    native::registered(|| unsafe {
                        sampler_heap::write(slot_address(&heaps[1], index), &sampler_desc(words))
                    })?;
                } else {
                    write_slot(&heaps[1], index, recorded);
                }
            }
        }
        Ok(())
    }
}

fn slot_address(heap: &DescriptorHeap, index: u32) -> usize {
    assert!(index < heap.count);
    heap.cpu_base + index as usize * ENTRY
}

fn write_slot(heap: &DescriptorHeap, index: u32, bytes: [u8; ENTRY]) {
    let dst = slot_address(heap, index);
    // Private heap, populated before submission or between completed runs.
    unsafe { (dst as *mut [u8; ENTRY]).write(bytes) };
    resource_heap::invalidate(dst, ENTRY);
}

fn write_native(heap: &DescriptorHeap, index: u32, class: Class, entry: views::Encoded) -> Result<(), String> {
    // Same private ownership and bounds as write_slot.
    unsafe { resource_heap::write_recreated(slot_address(heap, index), class, entry) }
}

struct Arguments {
    heaps: [DescriptorHeap; 2],
    variant_slots: Vec<VariantSlot>,
    requires_guard: bool,
    requires_indexed: bool,
    axis: Option<(dxil_metal::native_dxil::DispatchUses, [u32; 3], [u32; 3])>,
    root: Shared,
    state: binding::RootState,
    // Inline constants become resident CBVs under the linear ABI.
    _constants: Vec<Shared>,
}

impl Arguments {
    fn table(&self) -> Result<Retained<binding::MtlArgumentTable>, String> {
        let table = binding::new_argument_table("dispatch replay").ok_or("creating argument table")?;
        // All three indices exist. Keep these arguments, allocations and
        // everything reachable through the table alive through GPU feedback.
        unsafe {
            table.setAddress_atIndex(self.heaps[0].gpu_base, DESCRIPTOR_HEAP_BIND_POINT as usize);
            table.setAddress_atIndex(self.heaps[1].gpu_base, SAMPLER_HEAP_BIND_POINT as usize);
            table.setAddress_atIndex(self.root.0.gpuAddress(), ARGUMENT_BUFFER_BIND_POINT as usize);
        }
        Ok(table)
    }

    fn record_native(
        &mut self,
        list: &mut CommandList,
        rs: &RootSignature,
        shader: &CompiledShader,
        table: &binding::MtlArgumentTable,
        spec_flags: u32,
    ) -> Result<(), String> {
        list.set_descriptor_heaps(self.heaps[0].gpu_base, self.heaps[1].gpu_base);
        std::mem::swap(&mut list.compute_root, &mut self.state);
        let original = self.root.0.gpuAddress();
        let result = list
            .record_native_bindings(crate::metal::native::GroupKind::Compute, rs, [shader], &[])
            .and_then(|()| match &self.axis {
                Some((proof, threads, groups)) => list.native_dispatch_uses(proof, *threads, Some(*groups)),
                None => Ok(()),
            })
            .and_then(|()| list.native_dispatch_root_with_spec(original, self.requires_indexed, spec_flags));
        std::mem::swap(&mut list.compute_root, &mut self.state);
        let root = result?;
        unsafe { table.setAddress_atIndex(root, ARGUMENT_BUFFER_BIND_POINT as usize) };
        Ok(())
    }
}

fn heaps(count: [u32; 2], native: bool) -> Result<[DescriptorHeap; 2], String> {
    let [n, m] = count.map(|n| n.max(1));
    if native {
        Ok([
            resource_heap::new(n, true, "replay resources")?,
            sampler_heap::new(m, true, "replay samplers")?,
        ])
    } else {
        Ok([
            DescriptorHeap::new(heap_kind::CBV_SRV_UAV, n, true, "replay resources")?,
            DescriptorHeap::new(heap_kind::SAMPLER, m, true, "replay samplers")?,
        ])
    }
}

fn compatible(
    s: &Snapshot,
    images: &[Image],
    slots: &[Slot],
    rs: &Arc<RootSignature>,
    shader: Option<&CompiledShader>,
) -> Result<Arguments, String> {
    let requires_guard = s.requires_guarded_replay();
    if requires_guard && shader.is_none() {
        return Err("this snapshot requires guarded native replay".into());
    }
    let mut count = [0; 2];
    for (slot, b) in slots.iter().zip(&s.bindings) {
        if let Binding::Table { index, descriptor } = b {
            // Even a wholly omitted table must have its original physical
            // extent. The last retained descriptor need not be near its end.
            let span = descriptor.texture_subset_span().unwrap_or(1);
            let n = &mut count[(slot.class == Class::Sampler) as usize];
            *n = (*n).max(index.checked_add(span).ok_or("replay heap extent overflow")?);
        }
    }
    let heaps = heaps(count, shader.is_some())?;
    let axis = match shader {
        Some(shader) if axis::needed(s, slots) => {
            let proof = crate::metal::native::axis::checked(&s.dxil, rs, shader)?
                .ok_or("missing matching native dispatch proof")?;
            Some((proof, s.kernel.threads, s.groups))
        }
        _ => None,
    };
    let mut variant_slots = vec![];
    let mut state = binding::RootState::default();
    if let Some(shader) = shader {
        let Some(NativeBindings::Dxil(access)) = &shader.native_bindings else {
            return Err("missing native replay bindings".into());
        };
        native::samplers(s, rs, slots, access)?;
    }
    state.set_root_signature_for(rs.clone(), shader.is_some())?;
    for (i, p) in rs.layout().parameters.iter().enumerate() {
        if matches!(p.kind, dxil_metal::RootParameterLayoutKind::Constants { .. }) {
            let values = s.root[p.offset as usize..(p.offset + p.size) as usize]
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect::<Vec<_>>();
            state.set_constants(i as u32, 0, &values)?;
        }
    }
    for (&slot, b) in slots.iter().zip(&s.bindings) {
        match (slot.source, b) {
            (Source::Root(i), Binding::Root { resource, offset }) => {
                state.set_descriptor(i as u32, images[*resource as usize].resource.gpu_va + offset)?;
            }
            (Source::Table { parameter, offset }, Binding::Table { index, descriptor }) => {
                let heap = &heaps[(slot.class == Class::Sampler) as usize];
                if shader.is_none() {
                    write_slot(heap, *index, entry(descriptor, images, None)?);
                } else if matches!(
                    descriptor,
                    Descriptor::UnwrittenRaw | Descriptor::UnwrittenTexture | Descriptor::OmittedTextures(_)
                        | Descriptor::ZeroFixedSrv { .. }
                ) {
                    // Preserve the hole in the fresh managed heap. Still set
                    // the table base below, even for a wholly empty range.
                } else if let Descriptor::NullBufferSrv(words)
                | Descriptor::NullOtherSrv(words)
                | Descriptor::NullTextureSrv(words)
                | Descriptor::NullFixedTextureSrv(words) = descriptor
                {
                    let desc = std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
                    // The validated slot is private. A byte copy here would
                    // lose the distinction between a null SRV and a hole.
                    unsafe { resource_heap::write_srv(slot_address(heap, *index), None, Some(&desc))? };
                } else if let Descriptor::NullTextureUav(words) = descriptor {
                    let desc = std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
                    // Retain positive creation and the exact numeric and shape
                    // evidence for the same submission check as a live heap.
                    unsafe { resource_heap::write_uav(slot_address(heap, *index), None, None, Some(&desc))? };
                } else if let Descriptor::Sampler(words) = descriptor {
                    // Validation proved the descriptor class. Keep this
                    // exact sampler even when Metal interns its ID.
                    let desc = sampler_desc(*words);
                    unsafe { sampler_heap::write(slot_address(heap, *index), &desc)? };
                    let recorded = views::sampler_entry_for(&desc, false)?;
                    if views::sampler_entry_for(&desc, true)? != recorded {
                        variant_slots.push(VariantSlot::Sampler {
                            index: *index,
                            words: *words,
                            recorded,
                        });
                    }
                } else {
                    let recorded = entry(descriptor, images, Some(slot))?;
                    let depth = native::single_depth(slot, descriptor);
                    let mut expected = match &depth {
                        Some(d) => entry(d, images, Some(slot))?,
                        None => recorded,
                    };
                    if let Descriptor::Texture { view, metadata, .. } = descriptor {
                        let bits = views::packed_metadata(MTLPixelFormat(view.format), MTLTextureType(view.ty), view.swizzle,
                            slot.class == Class::Srv);
                        if bits != 0 {
                            if metadata >> 32 != 0 {
                                return Err("unexpected captured packed texture metadata".into());
                            }
                            expected[16..].copy_from_slice(&(metadata | bits).to_le_bytes());
                        }
                    }
                    let native = native::recreate(s, rs, slot, descriptor, images, expected)
                        .map_err(|e| format!("{slot:?}: {e}"))?;
                    write_native(heap, *index, slot.class, native)?;
                    if native.bytes != recorded {
                        variant_slots.push(VariantSlot::Srv {
                            index: *index,
                            recorded,
                            native,
                        });
                    }
                }
                state
                    .set_table(parameter as u32, heap.gpu_base + u64::from(index - offset) * ENTRY as u64)?;
            }
            (Source::Constants(_) | Source::StaticSampler(_), Binding::Embedded) => {}
            _ => return Err("inconsistent relocation".into()),
        }
    }
    // The exact root image seen by record_native_bindings is uploaded.
    let root = Shared::upload(state.argument_image().ok_or("missing relocated root image")?)?;
    Ok(Arguments {
        heaps, variant_slots, requires_guard, requires_indexed: s.requires_indexed_replay(),
        axis, root, state, _constants: vec![],
    })
}

fn linear_offsets(slots: &[Slot], locations: &[ResourceLocation]) -> Result<Vec<usize>, String> {
    let mut offsets = HashMap::new();
    let mut occupied = HashSet::new();
    for r in locations {
        let class = match r.resource_type {
            ResourceType::Srv => Class::Srv,
            ResourceType::Uav => Class::Uav,
            ResourceType::Cbv => Class::Cbv,
            ResourceType::Sampler => Class::Sampler,
            _ => return Err(format!("unsupported linear resource {r:?}")),
        };
        let off = r.top_level_offset as usize;
        // MSC can reflect an entire descriptor array in one location. Expand
        // that exact extent and also accept individually reflected elements.
        let bytes = r.size_bytes as usize;
        if !off.is_multiple_of(ENTRY)
            || !(ENTRY..=MAX_SLOTS * ENTRY).contains(&bytes)
            || !bytes.is_multiple_of(ENTRY)
        {
            return Err(format!("invalid linear extent {r:?}"));
        }
        for n in 0..bytes / ENTRY {
            let reg = r.slot.checked_add(n as u32).ok_or("linear register overflow")?;
            let pos = off + n * ENTRY;
            if pos / ENTRY >= MAX_SLOTS
                || !occupied.insert(pos)
                || offsets.insert((class, r.space, reg), pos).is_some()
            {
                return Err(format!("oversized or duplicate linear mapping {r:?}"));
            }
        }
    }
    let result = slots
        .iter()
        .map(|s| {
            offsets
                .remove(&(s.class, s.space, s.register))
                .ok_or_else(|| format!("missing linear mapping for {s:?}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !offsets.is_empty() {
        return Err("linear mapping requires uncaptured resources".into());
    }
    for (i, s) in slots.iter().enumerate() {
        if s.register != s.first_register && result[i] != result[i - 1] + ENTRY {
            return Err(format!("noncontiguous linear mapping for PSV array {s:?}"));
        }
    }
    Ok(result)
}

fn linear(
    s: &Snapshot,
    images: &[Image],
    slots: &[Slot],
    rs: &RootSignature,
    locations: &[ResourceLocation],
) -> Result<Arguments, String> {
    s.require_ordinary()?;
    let offsets = linear_offsets(slots, locations)?;
    let mut flat = vec![0; offsets.iter().max().ok_or("empty linear layout")? + ENTRY];
    let mut constants = Vec::new();
    for ((slot, b), off) in slots.iter().zip(&s.bindings).zip(offsets) {
        let bytes = match (slot.source, b) {
            (Source::Table { .. }, Binding::Table { descriptor, .. }) => {
                entry(descriptor, images, None)?
            }
            (Source::Root(_), Binding::Root { resource, offset }) => {
                let r = &images[*resource as usize].resource;
                DescriptorTableEntry::buffer(r.gpu_va + offset, r.desc.Width - offset).to_bytes()
            }
            (Source::StaticSampler(i), Binding::Embedded) => views::sampler_entry_for(
                &binding::static_sampler_desc(&rs.desc().static_samplers[i]),
                false,
            )?,
            (Source::Constants(i), Binding::Embedded) => {
                let p = &rs.layout().parameters[i];
                let buf = Shared::upload(&s.root[p.offset as usize..(p.offset + p.size) as usize])?;
                let va = buf.0.gpuAddress();
                constants.push(buf);
                DescriptorTableEntry::buffer(va, u64::from(p.size)).to_bytes()
            }
            _ => return Err("inconsistent linear relocation".into()),
        };
        flat[off..off + ENTRY].copy_from_slice(&bytes);
    }
    Ok(Arguments {
        heaps: heaps([1, 1], false)?,
        variant_slots: vec![],
        requires_guard: false,
        requires_indexed: false,
        axis: None,
        state: binding::RootState::default(),
        root: Shared::upload(&flat)?,
        _constants: constants,
    })
}

/// Run exactly the supplied library. Rebuild all resource IDs, GPU addresses
/// and residency, restore the original preimages, wait for successful GPU
/// feedback and return complete postimages in snapshot resource order.
pub fn execute(s: &Snapshot, k: &Kernel, layout: Layout<'_>) -> Result<Vec<Vec<u8>>, String> {
    s.require_ordinary()?;
    if s.validated_exclusion()? && (k != &s.kernel || !matches!(layout, Layout::Compatible)) {
        return Err("conditional snapshot requires its recorded kernel or checked native admission".into());
    }
    run(s, k, layout, None)
}

/// Run a strict native DXIL candidate with its original binding requirements.
/// Keep the requirements through the last check against the destination PSO
/// and the actual relocated descriptors, including on cache hits.
pub fn execute_native(s: &Snapshot, shader: &CompiledShader) -> Result<Vec<Vec<u8>>, String> {
    s.validate()?;
    let k = native_kernel(s, shader)?;
    native::registered(|| run(s, &k, Layout::Compatible, Some(shader)))
}

fn native_kernel(s: &Snapshot, shader: &CompiledShader) -> Result<Kernel, String> {
    let (ShaderProducer::NativeDxil, Some(NativeBindings::Dxil(access))) =
        (shader.producer, &shader.native_bindings)
    else {
        return Err("expected a native DXIL candidate with persisted binding requirements".into());
    };
    native::coverage(s, shader, access)?;
    Kernel::from_shader(shader, (0, 0))
}

fn hw_min_lod_covers(mips: (u32, u32), min_lod: f32) -> bool {
    crate::metal::resource::hw_min_lod_covers_with(
        device().is_some_and(|d| d.supports_texture_view_min_lod()),
        mips,
        min_lod,
    )
}

/// Derive the conservative `pf_spec_flags` specialization bitmask for a fixed
/// snapshot and native DXIL shader. Returns `None` when the shader does not
/// declare `pf_spec_flags`, and clears any bit that cannot be proven from the
/// captured descriptors and placements.
pub(super) fn snapshot_spec_flags(
    s: &Snapshot,
    slots: &[Slot],
    rs: &RootSignature,
    shader: &CompiledShader,
) -> Option<SnapshotSpec> {
    use dxil_metal::{native_dxil as nd, runtime as rt};
    const ALL_NO_INACTIVE: u32 = nd::PF_SPEC_NO_INACTIVE
        | nd::PF_SPEC_NO_INACTIVE_0
        | nd::PF_SPEC_NO_INACTIVE_1
        | nd::PF_SPEC_NO_INACTIVE_2
        | nd::PF_SPEC_NO_INACTIVE_3;
    let uses_fc = shader
        .reflection
        .function_constants
        .iter()
        .any(|c| {
            (c.name == nd::PF_SPEC_FLAGS_FC_NAME && c.ty == nd::PF_SPEC_FLAGS_MTL_TYPE)
                || (c.name == nd::PF_SPEC_NON_NULL_FC_NAME && c.ty == nd::PF_SPEC_MASK_MTL_TYPE)
                || (c.name == nd::PF_SPEC_NULL_FC_NAME && c.ty == nd::PF_SPEC_MASK_MTL_TYPE)
        });
    let tg_mode = nd::TgCoalesce::from_reflection_json(&shader.reflection.json);
    let want_coalesce = tg_mode != nd::TgCoalesce::None
        && !s.requires_guarded_replay()
        && crate::metal::native::spec::tg_coalesce_enabled()
        && crate::metal::native::spec::choose_coalesced_tg(tg_mode, s.kernel.threads, s.groups, 1024)
            .is_some();
    if !uses_fc && !want_coalesce {
        return None;
    }
    let Some(NativeBindings::Dxil(access)) = &shader.native_bindings else {
        return Some(SnapshotSpec::default());
    };
    if s.requires_guarded_replay() || slots.len() != s.bindings.len() {
        return Some(SnapshotSpec::default());
    }
    let mut flags = nd::PF_SPEC_ALL_NON_NULL
        | nd::PF_SPEC_ZERO_BIAS
        | nd::PF_SPEC_ZERO_MIN_LOD
        | nd::PF_SPEC_NO_PACKED_FILTER
        | nd::PF_SPEC_NO_MIP_PROJECT
        | ALL_NO_INACTIVE
        | nd::PF_SPEC_ORDINARY_SAMPLER
        | nd::PF_SPEC_CBV_IN_BOUNDS
        | nd::PF_SPEC_SRV_NON_NULL
        | nd::PF_SPEC_WHOLE_RECORDS
        | nd::PF_SPEC_UAV_NON_NULL
        | nd::PF_SPEC_UNCHECKED_BUFFERS
        | nd::PF_SPEC_NATIVE_TYPED_BUFFERS;
    let mut non_null_mask = 0u64;
    let mut null_mask = 0u64;
    let mut uav_resources = HashSet::new();
    let mut uav_tex_ranges: Vec<(u32, (u32, u32), (u32, u32))> = Vec::new();
    let mut uav_placements = Vec::new();
    for (&slot, b) in slots.iter().zip(&s.bindings) {
        if slot.class == Class::Uav {
            let rid = match b {
                Binding::Root { resource, .. } => Some(*resource),
                Binding::Table {
                    descriptor: Descriptor::Texture { resource, view, .. },
                    ..
                } => {
                    uav_tex_ranges.push((*resource, view.mips, view.slices));
                    Some(*resource)
                }
                Binding::Table {
                    descriptor: Descriptor::Buffer { resource, .. },
                    ..
                } => Some(*resource),
                _ => None,
            };
            if let Some(rid) = rid {
                uav_resources.insert(rid);
                if let Some(p) = s.resources.get(rid as usize).and_then(|r| r.placement) {
                    uav_placements.push(p);
                }
            }
        }
    }
    let overlaps_uav = |rid: u32| -> bool {
        if uav_resources.contains(&rid) {
            return true;
        }
        if let Some(p) = s.resources.get(rid as usize).and_then(|r| r.placement) {
            return uav_placements
                .iter()
                .any(|u| u.heap == p.heap && p.start < u.end && u.start < p.end);
        }
        false
    };
    let mut cbv_required: HashMap<(u32, u32), u32> = HashMap::new();
    let mut srv_inactive_group: HashMap<(u32, u32), u32> = HashMap::new();
    let mut structured_strides: HashMap<(Class, u32, u32), Vec<u32>> = HashMap::new();
    let mut typed_buffers: HashSet<(Class, u32, u32)> = HashSet::new();
    let mut singleton_bits: HashMap<(Class, u32, u32), u64> = HashMap::new();
    let mut has_inactive = false;
    let mut has_guarded_index = false;
    let mut mip_guarded = HashSet::new();
    for (idx, a) in access.iter().enumerate() {
        if a.guarded_index() {
            has_guarded_index = true;
        }
        if idx < 64
            && a.count == Some(1)
            && a.index_value.is_none()
            && !a.guarded_index()
            && !a.guarded_heap()
            && matches!(a.binding, nd::Binding::Table { .. } | nd::Binding::Root { .. })
        {
            *singleton_bits.entry((a.class, a.space, a.register)).or_insert(0) |= 1u64 << idx;
        }
        if matches!(a.kind, nd::ResourceKind::TypedBuffer { .. }) {
            if a.count == Some(1)
                && a.index_value.is_none()
                && !a.guarded_index()
                && !a.guarded_heap()
                && matches!(a.binding, nd::Binding::Table { .. })
            {
                typed_buffers.insert((a.class, a.space, a.register));
            } else {
                flags &= !nd::PF_SPEC_NATIVE_TYPED_BUFFERS;
            }
        }
        if let Some(g) = a.inactive {
            has_inactive = true;
            if a.class == Class::Srv && a.count == Some(1) {
                srv_inactive_group.insert((a.space, a.register), g.group);
            }
        }
        if a.mip_guard.is_some() {
            mip_guarded.insert((a.space, a.register));
        }
        if a.count == Some(1)
            && matches!(a.binding, nd::Binding::Table { .. } | nd::Binding::Root { .. })
        {
            if let nd::ResourceKind::Structured { stride } = a.kind {
                if stride == 0 {
                    flags &= !nd::PF_SPEC_WHOLE_RECORDS;
                } else {
                    structured_strides
                        .entry((a.class, a.space, a.register))
                        .or_default()
                        .push(stride);
                }
            }
        }
        if a.class == Class::Cbv
            && a.count == Some(1)
            && matches!(a.binding, nd::Binding::Table { .. } | nd::Binding::Root { .. })
        {
            if let nd::ResourceKind::ConstantBuffer { bytes } = a.kind {
                cbv_required
                    .entry((a.space, a.register))
                    .and_modify(|e| *e = (*e).max(bytes))
                    .or_insert(bytes);
            } else {
                flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
            }
        }
    }
    let mut excluded_groups = 0u32;
    if has_inactive {
        match s.validate_metadata() {
            Ok((pending, _)) => {
                excluded_groups = pending.as_ref().map_or(0, inactive::Pending::excluded_groups);
                if excluded_groups != 0 {
                    flags &= !nd::PF_SPEC_NO_INACTIVE;
                    for g in 0..4 {
                        if excluded_groups & (1u32 << g) != 0 {
                            if let Some(bit) = nd::pf_spec_no_inactive_bit(g) {
                                flags &= !bit;
                            }
                            if let Some(bit) = nd::pf_spec_excluded_bit(g) {
                                flags |= bit;
                            }
                        }
                    }
                }
            }
            Err(_) => {
                flags &= !(ALL_NO_INACTIVE | nd::PF_SPEC_ALL_NON_NULL | nd::PF_SPEC_SRV_NON_NULL);
            }
        }
    }
    let is_excluded_srv = |slot: Slot| -> bool {
        slot.class == Class::Srv
            && srv_inactive_group
                .get(&(slot.space, slot.register))
                .is_some_and(|&g| g < 32 && excluded_groups & (1u32 << g) != 0)
    };
    let check_sampler = |d: &views::SamplerDesc, flags: &mut u32| {
        if d.mip_lod_bias.to_bits() != 0 {
            *flags &= !nd::PF_SPEC_ZERO_BIAS;
        }
        let (_, limits) = nd::sampler::native_border_words(
            d.filter,
            d.max_anisotropy,
            d.min_lod,
            d.max_lod,
            d.address,
            d.border,
        );
        if limits != 0 {
            *flags &= !nd::PF_SPEC_ORDINARY_SAMPLER;
        }
    };
    let mut cbv_seen = HashSet::new();
    let mut mip_seen = HashSet::new();
    let mut structured_seen = HashSet::new();
    let mut typed_seen = HashSet::new();
    let slot_bits = |slot: Slot| -> u64 {
        // Each `Slot` represents one concrete `(class, space, register)` even
        // when `slot.count > 1` (the enclosing descriptor range's size).
        // `singleton_bits` already restricts entries to unguarded `count == Some(1)`
        // static accesses.
        singleton_bits
            .get(&(slot.class, slot.space, slot.register))
            .copied()
            .unwrap_or(0)
    };
    let mut mip_overlap = false;
    for (&slot, b) in slots.iter().zip(&s.bindings) {
        let bits = slot_bits(slot);
        match (slot.source, b) {
            (Source::StaticSampler(i), Binding::Embedded) => {
                if let Some(ss) = rs.desc().static_samplers.get(i) {
                    check_sampler(&binding::static_sampler_desc(ss), &mut flags);
                } else {
                    flags &= !(nd::PF_SPEC_ZERO_BIAS | nd::PF_SPEC_ORDINARY_SAMPLER);
                }
            }
            (Source::Root(_), Binding::Root { resource, offset }) => {
                let width = s.resources.get(*resource as usize).map_or(0, |r| r.desc.Width);
                if width == 0 {
                    match slot.class {
                        Class::Cbv => flags &= !nd::PF_SPEC_CBV_IN_BOUNDS,
                        Class::Srv => flags &= !(nd::PF_SPEC_SRV_NON_NULL | nd::PF_SPEC_WHOLE_RECORDS),
                        Class::Uav => flags &= !(nd::PF_SPEC_UAV_NON_NULL | nd::PF_SPEC_WHOLE_RECORDS),
                        Class::Sampler => {}
                    }
                } else {
                    non_null_mask |= bits;
                }
                if slot.class == Class::Cbv {
                    cbv_seen.insert((slot.space, slot.register));
                    if *offset % 16 != 0 {
                        flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
                    }
                    if let Some(&req) = cbv_required.get(&(slot.space, slot.register)) {
                        if width.saturating_sub(*offset) < u64::from(req) {
                            flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
                        }
                    }
                }
                if let Some(strides) = structured_strides.get(&(slot.class, slot.space, slot.register)) {
                    structured_seen.insert((slot.class, slot.space, slot.register));
                    for &stride in strides {
                        let align = u64::from(nd::pf_spec_structured_align(stride));
                        if *offset % align != 0 {
                            flags &= !nd::PF_SPEC_WHOLE_RECORDS;
                        }
                    }
                }
            }
            (Source::Table { .. }, Binding::Table { descriptor, .. }) => match descriptor {
                Descriptor::Texture { resource, view, metadata, .. } => {
                    let min_bits = *metadata as u32;
                    if min_bits != 0
                        && !(slot.class == Class::Srv
                            && hw_min_lod_covers(view.mips, f32::from_bits(min_bits)))
                    {
                        flags &= !nd::PF_SPEC_ZERO_MIN_LOD;
                    }
                    if (*metadata >> 32) != 0
                        || views::packed_metadata(
                            MTLPixelFormat(view.format),
                            MTLTextureType(view.ty),
                            view.swizzle,
                            slot.class == Class::Srv,
                        ) != 0
                    {
                        flags &= !nd::PF_SPEC_NO_PACKED_FILTER;
                    }
                    let excluded = is_excluded_srv(slot);
                    if excluded {
                        null_mask |= bits;
                    } else if slot.class == Class::Srv
                        && has_inactive
                        && overlaps_uav(*resource)
                        && !srv_inactive_group.contains_key(&(slot.space, slot.register))
                    {
                        // Leave non_null_mask unset on unguarded overlap.
                    } else {
                        non_null_mask |= bits;
                    }
                    if slot.class == Class::Srv {
                        if mip_guarded.contains(&(slot.space, slot.register)) {
                            mip_seen.insert((slot.space, slot.register));
                            if overlaps_uav(*resource) {
                                // `mip::publish` populates a valid non-null sibling view for every
                                // bit in `allowed`, so `PF_SPEC_ALL_NON_NULL` remains sound.
                                flags &= !nd::PF_SPEC_NO_MIP_PROJECT;
                                let intersects = |a: (u32, u32), b: (u32, u32)| {
                                    a.0 < b.0.saturating_add(b.1) && b.0 < a.0.saturating_add(a.1)
                                };
                                if uav_tex_ranges.iter().any(|&(ur, um, us)| {
                                    ur == *resource
                                        && intersects(um, view.mips)
                                        && intersects(us, view.slices)
                                }) {
                                    mip_overlap = true;
                                }
                            }
                        }
                        if has_inactive && overlaps_uav(*resource) {
                            if let Some(&g) = srv_inactive_group.get(&(slot.space, slot.register)) {
                                flags &= !nd::PF_SPEC_NO_INACTIVE;
                                if let Some(bit) = nd::pf_spec_no_inactive_bit(g) {
                                    flags &= !bit;
                                }
                            } else {
                                flags &= !(ALL_NO_INACTIVE | nd::PF_SPEC_ALL_NON_NULL);
                            }
                        }
                    }
                }
                Descriptor::Buffer { resource, offset, metadata, texture, .. } => {
                    let excluded = is_excluded_srv(slot);
                    let width = s.resources.get(*resource as usize).map_or(0, |r| r.desc.Width);
                    if excluded {
                        null_mask |= bits;
                    } else if width > 0
                        && !(slot.class == Class::Srv
                            && has_inactive
                            && overlaps_uav(*resource)
                            && !srv_inactive_group.contains_key(&(slot.space, slot.register)))
                    {
                        non_null_mask |= bits;
                    }
                    if typed_buffers.contains(&(slot.class, slot.space, slot.register)) {
                        typed_seen.insert((slot.class, slot.space, slot.register));
                        let is_typed = (*metadata >> rt::TYPED_BUFFER_OFFSET) != 0;
                        let fmt_tag = (*metadata >> rt::SW_FORMAT_OFFSET) & rt::SW_FORMAT_MASK;
                        if excluded || width == 0 || !is_typed || fmt_tag != 0 || texture.is_none() {
                            flags &= !nd::PF_SPEC_NATIVE_TYPED_BUFFERS;
                        }
                    }
                    if width == 0 && !excluded {
                        match slot.class {
                            Class::Cbv => flags &= !nd::PF_SPEC_CBV_IN_BOUNDS,
                            Class::Srv => flags &= !(nd::PF_SPEC_SRV_NON_NULL | nd::PF_SPEC_WHOLE_RECORDS),
                            Class::Uav => flags &= !(nd::PF_SPEC_UAV_NON_NULL | nd::PF_SPEC_WHOLE_RECORDS),
                            Class::Sampler => {}
                        }
                    }
                    if slot.class == Class::Cbv {
                        cbv_seen.insert((slot.space, slot.register));
                        if *offset % 16 != 0 {
                            flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
                        }
                        if let Some(&req) = cbv_required.get(&(slot.space, slot.register)) {
                            let view_bytes = u64::from(*metadata as u32);
                            if view_bytes < u64::from(req)
                                || width.saturating_sub(*offset) < u64::from(req)
                            {
                                flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
                            }
                        }
                    } else if slot.class == Class::Srv && has_inactive && overlaps_uav(*resource) {
                        if let Some(&g) = srv_inactive_group.get(&(slot.space, slot.register)) {
                            flags &= !nd::PF_SPEC_NO_INACTIVE;
                            if let Some(bit) = nd::pf_spec_no_inactive_bit(g) {
                                flags &= !bit;
                            }
                        } else {
                            flags &= !(ALL_NO_INACTIVE | nd::PF_SPEC_SRV_NON_NULL);
                        }
                    }
                    if let Some(strides) = structured_strides.get(&(slot.class, slot.space, slot.register)) {
                        structured_seen.insert((slot.class, slot.space, slot.register));
                        if !excluded {
                            let view_bytes = u64::from(*metadata as u32);
                            for &stride in strides {
                                let align = u64::from(nd::pf_spec_structured_align(stride));
                                if *offset % align != 0 || view_bytes % u64::from(stride) != 0 {
                                    flags &= !nd::PF_SPEC_WHOLE_RECORDS;
                                }
                            }
                        }
                    }
                }
                Descriptor::Sampler(words) => check_sampler(&sampler_desc(*words), &mut flags),
                other => match slot.class {
                    Class::Cbv => flags &= !nd::PF_SPEC_CBV_IN_BOUNDS,
                    Class::Srv => {
                        if is_excluded_srv(slot) {
                            // Excluded SRVs are redirected to zeroed PFInactive::unused
                            // when pf_exclude{g} is active, and guarded by !pf_exclude{g}.
                            if let Some(&g) = srv_inactive_group.get(&(slot.space, slot.register)) {
                                flags &= !nd::PF_SPEC_NO_INACTIVE;
                                if let Some(bit) = nd::pf_spec_no_inactive_bit(g) {
                                    flags &= !bit;
                                }
                            }
                            structured_seen.insert((slot.class, slot.space, slot.register));
                            typed_seen.insert((slot.class, slot.space, slot.register));
                            null_mask |= bits;
                        } else {
                            match other {
                                Descriptor::NullFixedTextureSrv(_)
                                | Descriptor::NullTextureSrv(_)
                                | Descriptor::NullOtherSrv(_) => {
                                    flags &= !nd::PF_SPEC_ALL_NON_NULL;
                                    null_mask |= bits;
                                    if mip_guarded.contains(&(slot.space, slot.register)) {
                                        mip_seen.insert((slot.space, slot.register));
                                    }
                                }
                                Descriptor::UnwrittenTexture | Descriptor::OmittedTextures(_) => {
                                    flags &= !nd::PF_SPEC_ALL_NON_NULL;
                                    if mip_guarded.contains(&(slot.space, slot.register)) {
                                        flags &= !nd::PF_SPEC_NO_MIP_PROJECT;
                                    }
                                }
                                Descriptor::NullBufferSrv(_) => {
                                    flags &= !(nd::PF_SPEC_SRV_NON_NULL
                                        | nd::PF_SPEC_WHOLE_RECORDS
                                        | nd::PF_SPEC_NATIVE_TYPED_BUFFERS);
                                    null_mask |= bits;
                                }
                                _ => {
                                    flags &= !(nd::PF_SPEC_ALL_NON_NULL
                                        | nd::PF_SPEC_SRV_NON_NULL
                                        | nd::PF_SPEC_WHOLE_RECORDS
                                        | nd::PF_SPEC_NATIVE_TYPED_BUFFERS
                                        | ALL_NO_INACTIVE
                                        | nd::PF_SPEC_NO_MIP_PROJECT);
                                }
                            }
                        }
                    }
                    Class::Uav => match other {
                        Descriptor::NullTextureUav(_) => {
                            flags &= !nd::PF_SPEC_ALL_NON_NULL;
                            null_mask |= bits;
                        }
                        _ => {
                            flags &= !(nd::PF_SPEC_ALL_NON_NULL
                                | nd::PF_SPEC_UAV_NON_NULL
                                | nd::PF_SPEC_WHOLE_RECORDS
                                | nd::PF_SPEC_NATIVE_TYPED_BUFFERS);
                        }
                    },
                    Class::Sampler => flags &= !(nd::PF_SPEC_ZERO_BIAS | nd::PF_SPEC_ORDINARY_SAMPLER),
                },
            },
            (Source::Constants(_), Binding::Embedded) => {}
            _ => {
                flags = 0;
                non_null_mask = 0;
                null_mask = 0;
                mip_overlap = false;
            }
        }
    }
    if cbv_required.keys().any(|k| !cbv_seen.contains(k)) {
        flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
    }
    if mip_guarded.iter().any(|k| !mip_seen.contains(k)) {
        flags &= !(nd::PF_SPEC_NO_MIP_PROJECT | nd::PF_SPEC_ALL_NON_NULL);
        mip_overlap = false;
    }
    if structured_strides.keys().any(|k| !structured_seen.contains(k)) {
        flags &= !nd::PF_SPEC_WHOLE_RECORDS;
    }
    if typed_buffers.iter().any(|k| !typed_seen.contains(k)) {
        flags &= !nd::PF_SPEC_NATIVE_TYPED_BUFFERS;
    }
    let no_inactive_needed = !has_inactive || (flags & nd::PF_SPEC_NO_INACTIVE) != 0;
    let no_mip_needed = mip_guarded.is_empty() || (flags & nd::PF_SPEC_NO_MIP_PROJECT) != 0;
    if !has_guarded_index && no_inactive_needed && no_mip_needed {
        flags |= nd::PF_SPEC_DIRECT_ROOT;
    } else if !has_guarded_index && mip_overlap && !no_mip_needed {
        flags |= nd::PF_SPEC_MIP_PROJECTED;
    }
    non_null_mask &= !null_mask;
    let max_tg_hint = if want_coalesce {
        flags |= nd::PF_SPEC_COALESCE_TG;
        let orig_total = s.kernel.threads.iter().copied().try_fold(1u32, u32::checked_mul).unwrap_or(0);
        tg_mode.max_threads(orig_total)
    } else {
        0
    };
    Some(SnapshotSpec {
        flags,
        non_null: non_null_mask,
        null: null_mask,
        max_tg_hint,
    })
}

/// True when a snapshot replay of `shader` must execute `record_native` + `admit`
/// under the active [`crate::metal::native::AdmissionMode`].
pub(super) fn snapshot_needs_admission(
    s: &Snapshot,
    slots: &[Slot],
    shader: &CompiledShader,
    has_axis_guard: bool,
    spec_flags: u32,
) -> bool {
    use crate::metal::native::policy;
    let mode = policy::AdmissionMode::active();
    let needs_projection = match &shader.native_bindings {
        Some(NativeBindings::Dxil(access)) if slots.len() == s.bindings.len() => {
            slots.iter().zip(&s.bindings).any(|(&slot, b)| {
                let matches_slot = |a: &dxil_metal::native_dxil::ResourceAccess| {
                    a.class == slot.class
                        && a.space == slot.space
                        && slot.register >= a.register
                        && a.count.is_none_or(|c| slot.register < a.register.saturating_add(c))
                };
                match b {
                    Binding::Table { descriptor: Descriptor::Texture { view, .. }, .. } => {
                        access.iter().any(|a| {
                            matches_slot(a)
                                && match policy::expected_mtl_texture_type(a.kind) {
                                    Some(exp) => MTLTextureType(view.ty) != exp,
                                    None => !matches!(
                                        a.kind,
                                        dxil_metal::native_dxil::ResourceKind::TypedBuffer { .. }
                                    ),
                                }
                        })
                    }
                    Binding::Table {
                        descriptor: Descriptor::NullTextureUav(_),
                        ..
                    } => access.iter().any(|a| matches_slot(a) && policy::is_array_uav_access(a)),
                    Binding::Table {
                        descriptor:
                            Descriptor::UnwrittenTexture
                            | Descriptor::UnwrittenRaw
                            | Descriptor::OmittedTextures(_)
                            | Descriptor::NullOtherSrv(_),
                        ..
                    } => true,
                    Binding::Table { descriptor: Descriptor::Buffer { .. }, .. } => access
                        .iter()
                        .any(|a| matches_slot(a) && policy::expected_mtl_texture_type(a.kind).is_some()),
                    _ => false,
                }
            })
        }
        _ => true,
    };
    policy::snapshot_needs_admission(mode, shader, has_axis_guard, spec_flags, needs_projection)
}

fn checked_pipeline(
    s: &Snapshot,
    k: &Kernel,
    native: bool,
    spec: Option<SnapshotSpec>,
) -> Result<Retained<pipeline::MtlComputePipeline>, String> {
    k.validate()?;
    if k.threads != s.kernel.threads {
        return Err("candidate threadgroup differs from capture".into());
    }
    let pso = pipeline_state(s, k, spec)?;
    if native {
        ComputeWaveRequirement::from_dxil(&s.dxil)
            .and_then(|req| req.check(pso.threadExecutionWidth()))
            .map_err(|e| e.to_string())?;
    }
    Ok(pso)
}

fn run(
    s: &Snapshot,
    k: &Kernel,
    layout: Layout<'_>,
    shader: Option<&CompiledShader>,
) -> Result<Vec<Vec<u8>>, String> {
    let rs = RootSignature::new_deferred(plan::signature(&s.root_signature)?);
    let slots = s.slots()?;
    let spec = shader.and_then(|sh| snapshot_spec_flags(s, &slots, &rs, sh));
    let pso = checked_pipeline(s, k, shader.is_some(), spec)?;
    let coalesce = shader.and_then(|sh| {
        let flags = spec.map_or(0, |sp| sp.flags);
        if (flags & dxil_metal::native_dxil::PF_SPEC_COALESCE_TG) == 0 {
            return None;
        }
        let mode = dxil_metal::native_dxil::TgCoalesce::from_reflection_json(&sh.reflection.json);
        crate::metal::native::spec::choose_coalesced_tg(
            mode,
            k.threads,
            s.groups,
            pso.maxTotalThreadsPerThreadgroup(),
        )
    });
    let images = s.resources.iter().map(Image::restore).collect::<Result<Vec<_>, _>>()?;
    let mut args = match layout {
        Layout::Compatible => compatible(s, &images, &slots, &rs, shader)?,
        Layout::Linear(locations) => linear(s, &images, &slots, &rs, locations)?,
    };
    let table = args.table()?;
    let kind = ListType::Compute;
    let q = Queue::new(kind, "dispatch replay").ok_or("creating replay queue")?;
    let alloc = CommandAllocator::new(kind).ok_or("creating command allocator")?;
    let mut list = CommandList::new(kind).ok_or("creating replay list")?;
    list.begin(&alloc)?;
    if let Some(shader) = shader {
        let spec_flags = spec.map_or(0, |sp| sp.flags);
        let has_guard = args.requires_guard || args.requires_indexed || args.axis.is_some();
        if snapshot_needs_admission(s, &slots, shader, has_guard, spec_flags) {
            if let Err(err) = args.record_native(&mut list, &rs, shader, &table, spec_flags) {
                list.close()?;
                return Err(err);
            }
        }
    }
    let Some(e) = list.cb.computeCommandEncoder() else {
        list.close()?;
        return Err("creating compute encoder".into());
    };
    for i in &images {
        i.footprint.copy(&e, &i.resource.backing, &i.upload, true);
    }
    barrier(&e, MTLStages::Blit, MTLStages::Dispatch);
    e.setArgumentTable(Some(&table));
    e.setComputePipelineState(&pso);
    if let Some(c) = coalesce {
        if c.exact_groups {
            e.dispatchThreadgroups_threadsPerThreadgroup(size(c.grid), size(c.phys_tg));
        } else {
            e.dispatchThreads_threadsPerThreadgroup(size(c.grid), size(c.phys_tg));
        }
    } else {
        e.dispatchThreadgroups_threadsPerThreadgroup(size(s.groups), size(k.threads));
    }
    barrier(&e, MTLStages::Dispatch, MTLStages::Blit);
    for i in &images {
        i.footprint.copy(&e, &i.resource.backing, &i.readback, false);
    }
    e.endEncoding();
    list.close()?;
    let rx = capture::replay_feedback(&list.cb);
    q.try_submit(&[&list.cb])?;
    q.wait_idle();
    // Only the commit handler may still own a sender. A missing callback
    // disconnects the channel instead of fabricating a successful readback.
    capture::clear_recording(&list.cb);
    rx.recv().map_err(|_| "Metal did not return replay feedback")??;
    if let Some(error) = q.take_submission_error() {
        return Err(error);
    }
    // All uploads, argument images, views and readbacks remained alive through
    // feedback. Nothing can submit these private command buffers again.
    Ok(images.iter().map(|i| unsafe { i.footprint.download(&i.readback) }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_single_depth_relocation_changes_only_the_native_channel_map() {
        let slot = Slot {
            class: Class::Srv,
            space: 0,
            register: 0,
            first_register: 0,
            count: 1,
            psv_type: 3,
            psv_kind: 2,
            source: Source::Table { parameter: 0, offset: 0 },
        };
        let original = ViewKey {
            format: MTLPixelFormat::Depth32Float.0,
            ty: MTLTextureType::Type2D.0,
            mips: (1, 2),
            slices: (0, 1),
            swizzle: crate::metal::resource::SWIZZLE_IDENTITY,
            min_lod_bits: 0,
        };
        let mapped = ViewKey { swizzle: views::DEPTH_SRV_SWIZZLE, ..original };
        let origin = |fmt, dim, map| Some(ViewDesc::Explicit([fmt, dim, map, 0, 1, 2, 0, 0, 0, 0]));
        let identity = origin(41, 4, 0x1688);
        let srv = |view, origin| Descriptor::Texture { resource: 3, view, metadata: 0, origin };
        assert_eq!(native::single_depth(slot, &srv(original, identity)), Some(srv(mapped, identity)));
        let short = ViewKey { format: MTLPixelFormat::Depth16Unorm.0, ..original };
        let r16 = origin(56, 4, 0x1688);
        assert_eq!(
            native::single_depth(slot, &srv(short, r16)),
            Some(srv(ViewKey { swizzle: views::DEPTH_SRV_SWIZZLE, ..short }, r16)),
        );
        let packed = ViewKey { format: MTLPixelFormat::Depth32Float_Stencil8.0, ..original };
        let array = ViewKey { ty: MTLTextureType::Type2DArray.0, slices: (2, 1), ..packed };
        let plane = origin(21, 4, 0x1688);
        let layer = Some(ViewDesc::Explicit([21, 5, 0x1688, 0, 1, 2, 2, 1, 0, 0]));
        for (view, desc) in [(packed, plane), (array, layer)] {
            assert_eq!(
                native::single_depth(slot, &srv(view, desc)),
                Some(srv(ViewKey { swizzle: views::DEPTH_SRV_SWIZZLE, ..view }, desc)),
            );
        }
        for other in [
            srv(packed, layer),
            srv(array, plane),
            srv(packed, origin(22, 4, 0x1688)),
            srv(packed, origin(21, 4, 0x1681)),
            srv(original, r16),
            srv(short, identity),
            srv(original, None),
            srv(original, Some(ViewDesc::Default)),
            srv(original, origin(39, 4, 0x1688)),
            srv(original, origin(41, 5, 0x1688)),
            srv(original, origin(41, 4, 0x1681)),
            srv(mapped, identity),
            srv(ViewKey { format: MTLPixelFormat::R32Float.0, ..original }, identity),
            srv(packed, identity),
            srv(ViewKey { ty: MTLTextureType::Type2DArray.0, ..original }, identity),
        ] {
            assert_eq!(native::single_depth(slot, &other), None, "{other:?}");
        }
    }

    #[test]
    fn linear_arrays_require_complete_contiguous_locations() {
        let slots = [4, 5].map(|register| Slot {
            class: Class::Srv,
            space: 2,
            register,
            first_register: 4,
            count: 2,
            psv_type: 3,
            psv_kind: 7,
            source: Source::Table { parameter: 1, offset: register - 4 },
        });
        let location = |slot, top_level_offset, size_bytes| ResourceLocation {
            resource_type: ResourceType::Srv,
            space: 2,
            slot,
            top_level_offset,
            size_bytes,
            name: String::new(),
        };
        assert_eq!(linear_offsets(&slots, &[location(4, 24, 48)]).unwrap(), [24, 48]);
        assert_eq!(linear_offsets(&slots, &[location(5, 48, 24), location(4, 24, 24)]).unwrap(), [24, 48]);
        for invalid in [
            vec![location(4, 24, 24)],
            vec![location(4, 24, 47)],
            vec![location(4, 24, 72)],
            vec![location(4, 24, 0), location(5, 48, 24)],
            vec![location(4, 24, 8), location(5, 48, 24)],
            vec![location(4, 24, 24), location(5, 24, 24)],
            vec![location(4, 24, 24), location(5, 72, 24)],
            vec![location(4, 8, 48)],
            vec![location(u32::MAX, 0, 48)],
        ] {
            assert!(linear_offsets(&slots, &invalid).is_err(), "{invalid:?}");
        }
    }
}
