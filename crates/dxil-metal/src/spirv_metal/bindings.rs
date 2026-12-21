//! Direct Metal slots for one fully specialized entry. The same decisions feed
//! both the MSL writer and the encoder-facing reflection.

pub(super) mod layout;

use std::collections::{BTreeMap, BTreeSet};

pub use naga::valid::GlobalUse as ResourceAccess;
use naga::{back::msl, valid::FunctionInfo, AddressSpace, ImageClass, StorageAccess, TypeInner};

use super::unsupported;
use crate::{Error, ResourceLocation, ResourceType, ShaderStage, StageInfo, VertexAttribute};

/// These namespaces are independent, even for the same index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MetalSlot {
    Buffer(u8),
    Texture(u8),
    Sampler(u8),
}

impl MetalSlot {
    pub fn index(self) -> u8 {
        match self {
            Self::Buffer(i) | Self::Texture(i) | Self::Sampler(i) => i,
        }
    }

    pub fn namespace(self) -> &'static str {
        match self {
            Self::Buffer(_) => "buffer",
            Self::Texture(_) => "texture",
            Self::Sampler(_) => "sampler",
        }
    }

    fn at(self, index: u8) -> Self {
        match self {
            Self::Buffer(_) => Self::Buffer(index),
            Self::Texture(_) => Self::Texture(index),
            Self::Sampler(_) => Self::Sampler(index),
        }
    }

    fn limit(self, limits: MetalLimits) -> u8 {
        match self {
            Self::Buffer(_) => limits.buffers,
            Self::Texture(_) => limits.textures,
            Self::Sampler(_) => limits.samplers,
        }
    }

    fn target(self, mutable: bool) -> msl::BindTarget {
        let mut target = msl::BindTarget {
            mutable,
            ..Default::default()
        };
        match self {
            Self::Buffer(i) => target.buffer = Some(i),
            Self::Texture(i) => target.texture = Some(i),
            Self::Sampler(i) => target.sampler = Some(msl::BindSamplerTarget::Resource(i)),
        }
        target
    }
}

/// Upper bounds on direct slot counts and the workgroup product. Lower these
/// for the destination device. The actual pipeline can impose a smaller group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MetalLimits {
    pub buffers: u8,
    pub textures: u8,
    pub samplers: u8,
    pub threads_per_group: u32,
}

impl Default for MetalLimits {
    fn default() -> Self {
        Self {
            buffers: 31,
            textures: 128,
            samplers: 16,
            threads_per_group: 1024,
        }
    }
}

impl MetalLimits {
    pub(super) fn check(self, stage: ShaderStage, size: [u32; 3]) -> Result<(), Error> {
        let max = Self::default();
        if self.buffers > max.buffers
            || self.textures > max.textures
            || self.samplers > max.samplers
            || self.threads_per_group > max.threads_per_group
        {
            return Err(Error::InvalidInput(format!(
                "Metal limits {self:?} exceed {max:?}"
            )));
        }
        if matches!(
            stage,
            ShaderStage::Compute | ShaderStage::Amplification | ShaderStage::Mesh
        ) {
            let count = size.into_iter().try_fold(1u32, u32::checked_mul);
            if !matches!(count, Some(n) if n > 0 && n <= self.threads_per_group) {
                return Err(unsupported(format!(
                    "workgroup {size:?} exceeds or violates thread limit {}",
                    self.threads_per_group
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingOptions {
    /// Optional overrides keyed by (descriptor set or WGSL group, binding).
    /// Entries must refer to active resources and match the resource namespace.
    pub slots: BTreeMap<(u32, u32), MetalSlot>,
    /// Sampler slots for the active sampler halves of combined SPIR-V descriptors.
    /// For an array this is the Metal buffer slot of its sampler table.
    /// Use `slots` for their textures. Both maps use the original set and binding.
    pub combined_samplers: BTreeMap<(u32, u32), u8>,
    pub push_constant_buffer: u8,
    pub sizes_buffer: u8,
}

impl Default for BindingOptions {
    fn default() -> Self {
        Self {
            slots: BTreeMap::new(),
            combined_samplers: BTreeMap::new(),
            push_constant_buffer: 30,
            sizes_buffer: 29,
        }
    }
}

/// Both halves map to the source binding. Only the sampler uses a new
/// internal binding, so Naga can validate and assign them independently.
#[derive(Default)]
pub(crate) struct SplitBindings(pub BTreeMap<naga::ResourceBinding, naga::ResourceBinding>);

impl SplitBindings {
    pub fn original(&self, rb: naga::ResourceBinding) -> naga::ResourceBinding {
        self.0.get(&rb).copied().unwrap_or(rb)
    }

    pub fn is_combined(&self, rb: naga::ResourceBinding) -> bool {
        self.0.contains_key(&rb)
    }

    pub fn remap(
        &self,
        options: &BindingOptions,
        module: &naga::Module,
    ) -> Result<BindingOptions, Error> {
        let mut result = options.clone();
        for &(group, binding) in options.slots.keys() {
            let rb = naga::ResourceBinding { group, binding };
            if self.original(rb) != rb {
                return Err(Error::InvalidInput(format!(
                    "no source binding at set {group} binding {binding}"
                )));
            }
        }
        for ((group, binding), slot) in std::mem::take(&mut result.combined_samplers) {
            let rb = naga::ResourceBinding { group, binding };
            let sampler = self
                .0
                .iter()
                .find_map(|(&key, &src)| (src == rb && key != rb).then_some(key))
                .ok_or_else(|| {
                    Error::InvalidInput(format!(
                        "no combined sampler at set {group} binding {binding}"
                    ))
                })?;
            let array = module.global_variables.iter().any(|(_, var)| {
                var.binding == Some(sampler)
                    && matches!(module.types[var.ty].inner, TypeInner::BindingArray { .. })
            });
            let slot = if array {
                MetalSlot::Buffer(slot)
            } else {
                MetalSlot::Sampler(slot)
            };
            result.slots.insert((sampler.group, sampler.binding), slot);
        }
        Ok(result)
    }
}

impl BindingOptions {
    // Before per-entry layout, the public wrappers numbered each namespace
    // across the whole module. Keep the gaps left by other entries. Feed the
    // resulting active slots through the same collision and limit checks.
    pub(super) fn legacy(module: &naga::Module, info: &FunctionInfo) -> Self {
        let mut all = BTreeMap::new();
        let mut options = Self::default();
        let (mut buffers, mut textures, mut samplers) = (0u8, 0u8, 0u8);
        let next = |index: &mut u8| {
            let value = *index;
            *index = index.saturating_add(1);
            value
        };
        for (h, var) in module.global_variables.iter() {
            let Some(rb) = var.binding else { continue };
            let key = (rb.group, rb.binding);
            let slot = all.entry(key).or_insert_with(|| match var.space {
                _ if matches!(module.types[var.ty].inner, TypeInner::BindingArray { .. }) => {
                    MetalSlot::Buffer(next(&mut buffers))
                }
                AddressSpace::Handle
                    if matches!(module.types[var.ty].inner, TypeInner::Sampler { .. }) =>
                {
                    MetalSlot::Sampler(next(&mut samplers))
                }
                AddressSpace::Handle => MetalSlot::Texture(next(&mut textures)),
                _ => MetalSlot::Buffer(next(&mut buffers)),
            });
            if !info[h].is_empty() {
                options.slots.insert(key, *slot);
            }
        }
        options
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PushConstants {
    pub buffer: u8,
    pub size: u32,
    pub alignment: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeArray {
    /// For an ordinary buffer write its visible byte length as a u32 at
    /// this word index. For a descriptor array write an aligned 64-bit
    /// pointer to per-descriptor lengths here (Snapshot::write_sizes).
    /// Supply at least one complete element in each visible buffer.
    pub size_index: u32,
    pub offset: u32,
    pub stride: u32,
}

/// A dynamic Metal threadgroup argument. Call setThreadgroupMemoryLength
/// with this padded byte length and index before dispatching the entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadgroupMemory {
    pub name: String,
    pub index: u8,
    pub length: u32,
}

/// Shader declaration after specialization and any storage texture narrowing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetalBindingType {
    Buffer,
    Texture {
        dimension: naga::ImageDimension,
        arrayed: bool,
        class: ImageClass,
    },
    Sampler {
        comparison: bool,
    },
}

impl MetalBindingType {
    fn first_slot(self) -> MetalSlot {
        match self {
            Self::Buffer => MetalSlot::Buffer(0),
            Self::Texture { .. } => MetalSlot::Texture(0),
            Self::Sampler { .. } => MetalSlot::Sampler(0),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetalBinding {
    /// Logical set, binding, minimum byte size and name. Direct bindings have
    /// no argument-buffer offset, represented by u32::MAX.
    pub source: ResourceLocation,
    /// This resource is one half of a Vulkan combined image sampler.
    pub combined: bool,
    /// An indirect table occupies a buffer slot. Type, access, alignment and
    /// minimum byte size then describe each element. See descriptor_arrays.v1.
    pub descriptor_array: Option<super::extensions::arrays::DescriptorCount>,
    /// The source leaves the storage view format to descriptor binding.
    /// In that case `ty` carries only the scalar class and access. Its
    /// internal Naga format is not a required pixel format.
    pub formatless: bool,
    pub slot: MetalSlot,
    pub ty: MetalBindingType,
    /// Conservative transitive access. For buffers ATOMIC indicates a used
    /// allocation whose type contains atomics, even if only other fields run.
    pub access: ResourceAccess,
    /// Alignment of the shader type in bytes. Also respect the device's offset alignment.
    pub alignment: u32,
    pub runtime_array: Option<RuntimeArray>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BindingPlan {
    pub resources: Vec<MetalBinding>,
    pub threadgroup_memory: Vec<ThreadgroupMemory>,
    pub push_constants: Option<PushConstants>,
    pub sizes_buffer: Option<u8>,
    /// Allocate this many u32 words at `sizes_buffer`. Legacy layouts can
    /// include padding for runtime arrays belonging to other entries.
    pub sizes_word_count: u32,
}

// Naga marks image atomics with ATOMIC and buffer atomics with READ/WRITE.
// Types are topologically ordered, so avoid walking shared subtypes repeatedly.
fn atomic_types(module: &naga::Module) -> Vec<bool> {
    let mut atomic = Vec::with_capacity(module.types.len());
    for (_, ty) in module.types.iter() {
        let contains = match &ty.inner {
            TypeInner::Atomic(_) => true,
            TypeInner::Array { base, .. } | TypeInner::BindingArray { base, .. } => {
                atomic[base.index()]
            }
            TypeInner::Struct { members, .. } => members.iter().any(|m| atomic[m.ty.index()]),
            _ => false,
        };
        atomic.push(contains);
    }
    atomic
}

impl BindingPlan {
    pub(crate) fn for_entry(
        module: &naga::Module,
        info: &FunctionInfo,
        options: &BindingOptions,
        limits: MetalLimits,
        allow_arrays: bool,
    ) -> Result<Self, Error> {
        let mut layouts = naga::proc::Layouter::default();
        layouts
            .update(module.to_ctx())
            .map_err(|e| Error::InvalidInput(format!("buffer layout: {e}")))?;
        layout::check(module, info, &layouts)?;
        let mut plan = Self::default();
        let atomic = atomic_types(module);
        let mut used = BTreeSet::new();
        let mut remaining = options.slots.clone();
        let reserve = |used: &mut BTreeSet<MetalSlot>, slot: MetalSlot| -> Result<(), Error> {
            if slot.index() >= slot.limit(limits) {
                return Err(Error::InvalidInput(format!(
                    "Metal slot {slot:?} exceeds limits {limits:?}"
                )));
            }
            if !used.insert(slot) {
                return Err(Error::InvalidInput(format!(
                    "Metal slot collision at {slot:?}"
                )));
            }
            Ok(())
        };
        // Reserve explicit slots before filling any holes. Naga lays out the
        // size words in global declaration order, independent of Metal slots.
        let mut next_size = 0;
        let mut shared_bytes = 0;
        for (handle, var) in module.global_variables.iter() {
            let mut access = info[handle];
            let inner = &module.types[var.ty].inner;
            if access.is_empty() {
                // The MSL writer lays out the table across all retained globals.
                if inner.needs_host_buffer_byte_size(&module.types) {
                    if matches!(inner, TypeInner::BindingArray { .. }) {
                        return Err(unsupported("descriptor array in runtime size table"));
                    }
                    next_size += 1;
                }
                continue;
            }
            let layout = layouts[var.ty];
            if var.space == AddressSpace::WorkGroup {
                // Naga emits one unnumbered threadgroup reference per used
                // workgroup global, in this order. Metal numbers these in a
                // separate table and requires a multiple of 16 bytes per slot.
                if plan.threadgroup_memory.len() >= 31 {
                    return Err(unsupported(
                        "more than 31 Metal threadgroup memory arguments",
                    ));
                }
                let length = layout
                    .size
                    .checked_next_multiple_of(16)
                    .filter(|&n| n != 0 && n <= 32 * 1024 - shared_bytes)
                    .ok_or_else(|| {
                        unsupported(format!(
                            "threadgroup memory for {:?} is empty or exceeds the 32 KiB total",
                            var.name
                        ))
                    })?;
                shared_bytes += length;
                let index = plan.threadgroup_memory.len() as u8;
                plan.threadgroup_memory.push(ThreadgroupMemory {
                    name: var
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("threadgroup{index}")),
                    index,
                    length,
                });
                continue;
            }
            if var.space == AddressSpace::Immediate {
                let buffer = options.push_constant_buffer;
                reserve(&mut used, MetalSlot::Buffer(buffer))?;
                plan.push_constants = Some(PushConstants {
                    buffer,
                    size: layout.size,
                    alignment: layout.alignment * 1,
                });
                continue;
            }
            if !matches!(
                var.space,
                AddressSpace::Uniform | AddressSpace::Storage { .. } | AddressSpace::Handle
            ) {
                continue;
            }
            let rb = var.binding.ok_or_else(|| {
                Error::InvalidInput(format!("missing binding for {:?}", var.name))
            })?;
            if var.space == AddressSpace::Handle
                && var
                    .memory_decorations
                    .contains(naga::MemoryDecorations::COHERENT)
            {
                return Err(unsupported(format!(
                    "coherent image at set {} binding {}",
                    rb.group, rb.binding
                )));
            }
            let (element, descriptor_array) = match *inner {
                TypeInner::BindingArray { base, size } if allow_arrays => {
                    (
                        base,
                        Some(super::extensions::arrays::DescriptorCount::from_ir(size)?),
                    )
                }
                _ => (var.ty, None),
            };
            let inner = &module.types[element].inner;
            let layout = layouts[element];
            let (class, ty) = classify(var.space, inner).map_err(|reason| {
                unsupported(format!("set {} binding {}: {reason}", rb.group, rb.binding))
            })?;
            let kind = if descriptor_array.is_some() {
                MetalSlot::Buffer(0)
            } else {
                ty.first_slot()
            };
            let slot = match remaining.remove(&(rb.group, rb.binding)) {
                Some(slot) => {
                    if slot.namespace() != kind.namespace() {
                        return Err(Error::InvalidInput(format!(
                            "set {} binding {} needs a Metal {}, got {slot:?}",
                            rb.group,
                            rb.binding,
                            kind.namespace()
                        )));
                    }
                    reserve(&mut used, slot)?;
                    slot
                }
                None => kind,
            };
            let runtime_array = if inner.needs_host_buffer_byte_size(&module.types) {
                let (offset, ty) = match inner {
                    TypeInner::Struct { members, .. } => {
                        let m = members
                            .last()
                            .ok_or_else(|| unsupported("empty runtime array block"))?;
                        (m.offset, &module.types[m.ty].inner)
                    }
                    ty => (0, ty),
                };
                let TypeInner::Array {
                    stride,
                    size: naga::ArraySize::Dynamic,
                    ..
                } = ty
                else {
                    return Err(unsupported("unsupported runtime array layout"));
                };
                let array = RuntimeArray {
                    size_index: next_size,
                    offset,
                    stride: *stride,
                };
                next_size += 1;
                Some(array)
            } else {
                None
            };
            let buffer = matches!(ty, MetalBindingType::Buffer);
            if access.contains(ResourceAccess::ATOMIC) {
                access |= ResourceAccess::READ | ResourceAccess::WRITE;
            } else if buffer && atomic[var.ty.index()] {
                access |= ResourceAccess::ATOMIC;
            }
            plan.resources.push(MetalBinding {
                combined: false,
                descriptor_array,
                formatless: false,
                source: ResourceLocation {
                    resource_type: class,
                    space: rb.group,
                    slot: rb.binding,
                    top_level_offset: u32::MAX,
                    size_bytes: if buffer { layout.size.into() } else { 0 },
                    name: var
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("set{}_binding{}", rb.group, rb.binding)),
                },
                slot,
                ty,
                access,
                alignment: if buffer { layout.alignment * 1 } else { 1 },
                runtime_array,
            });
        }
        if let Some(((group, binding), _)) = remaining.first_key_value() {
            return Err(Error::InvalidInput(format!(
                "no active resource at set {group} binding {binding}"
            )));
        }
        if plan.resources.iter().any(|r| r.runtime_array.is_some()) {
            reserve(&mut used, MetalSlot::Buffer(options.sizes_buffer))?;
            plan.sizes_buffer = Some(options.sizes_buffer);
            plan.sizes_word_count = next_size;
        }
        for resource in &mut plan.resources {
            let src = &resource.source;
            if options.slots.contains_key(&(src.space, src.slot)) {
                continue;
            }
            let kind = resource.slot;
            let slot = (0..kind.limit(limits))
                .map(|i| kind.at(i))
                .find(|s| !used.contains(s))
                .ok_or_else(|| {
                    unsupported(format!(
                        "no free Metal {} slot for set {} binding {}",
                        kind.namespace(),
                        src.space,
                        src.slot
                    ))
                })?;
            used.insert(slot);
            resource.slot = slot;
        }
        Ok(plan)
    }

    pub(crate) fn naga_resources(&self) -> msl::EntryPointResources {
        let resources = self
            .resources
            .iter()
            .map(|r| {
                let source = naga::ResourceBinding {
                    group: r.source.space,
                    binding: r.source.slot,
                };
                (
                    source,
                    r.slot.target(r.source.resource_type == ResourceType::Uav),
                )
            })
            .collect();
        msl::EntryPointResources {
            resources,
            immediates_buffer: self.push_constants.map(|p| p.buffer),
            sizes_buffer: self.sizes_buffer,
        }
    }
}

pub(super) fn classify(
    space: AddressSpace,
    inner: &TypeInner,
) -> Result<(ResourceType, MetalBindingType), &'static str> {
    use ResourceType::*;
    if matches!(inner, TypeInner::BindingArray { .. }) {
        return Err("descriptor arrays require an argument-buffer layout");
    }
    let storage = |a: StorageAccess| {
        if a.intersects(StorageAccess::STORE | StorageAccess::ATOMIC) {
            Uav
        } else {
            Srv
        }
    };
    match (space, inner) {
        (AddressSpace::Uniform, _) => Ok((Cbv, MetalBindingType::Buffer)),
        (AddressSpace::Storage { access }, _) => Ok((storage(access), MetalBindingType::Buffer)),
        (AddressSpace::Handle, &TypeInner::Sampler { comparison }) => {
            Ok((Sampler, MetalBindingType::Sampler { comparison }))
        }
        (
            AddressSpace::Handle,
            &TypeInner::Image {
                dim,
                arrayed,
                class,
            },
        ) => {
            let resource = match class {
                ImageClass::External => {
                    return Err("external textures require a multi-plane binding layout")
                }
                ImageClass::Storage { access, .. } => storage(access),
                ImageClass::Depth { .. } | ImageClass::Sampled { .. } => Srv,
            };
            Ok((
                resource,
                MetalBindingType::Texture {
                    dimension: dim,
                    arrayed,
                    class,
                },
            ))
        }
        _ => Err("unsupported direct Metal resource type"),
    }
}

fn locations<'a>(
    module: &'a naga::Module,
    ty: naga::Handle<naga::Type>,
    binding: Option<&'a naga::Binding>,
    name: Option<&'a str>,
    mut visit: impl FnMut(u32, &naga::TypeInner, Option<&str>) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut one =
        |ty: naga::Handle<naga::Type>, binding: Option<&naga::Binding>, name: Option<&str>| {
            if let Some(naga::Binding::Location { location, .. }) = binding {
                visit(*location, &module.types[ty].inner, name)?;
            }
            Ok(())
        };
    match &module.types[ty].inner {
        TypeInner::Struct { members, .. } => {
            for m in members {
                one(m.ty, m.binding.as_ref(), m.name.as_deref())?;
            }
        }
        _ => one(ty, binding, name)?,
    }
    Ok(())
}

pub(super) fn stage_info(module: &naga::Module, info: &FunctionInfo) -> Result<StageInfo, Error> {
    let ep = &module.entry_points[0];
    Ok(match ep.stage {
        naga::ShaderStage::Compute | naga::ShaderStage::Task | naga::ShaderStage::Mesh => {
            for a in &ep.function.arguments {
                locations(
                    module,
                    a.ty,
                    a.binding.as_ref(),
                    a.name.as_deref(),
                    |location, _, _| {
                        Err(Error::InvalidInput(format!("compute interface validation failed for '{}': location {location} is a graphics input", ep.name)))
                    },
                )?;
            }
            StageInfo::Compute {
                threadgroup_size: ep.workgroup_size,
            }
        }
        naga::ShaderStage::Vertex => {
            let mut inputs = Vec::new();
            for a in &ep.function.arguments {
                locations(
                    module,
                    a.ty,
                    a.binding.as_ref(),
                    a.name.as_deref(),
                    |location, _, name| {
                        if location >= 31 {
                            return Err(unsupported(format!(
                                "vertex attribute location {location} exceeds Metal slots"
                            )));
                        }
                        inputs.push(VertexAttribute {
                            name: name
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("ATTR{location}")),
                            attribute_index: location as u8,
                        });
                        Ok(())
                    },
                )?;
            }
            StageInfo::Vertex {
                instance_id_index: -1,
                vertex_id_index: -1,
                vertex_output_size_in_bytes: 0,
                needs_draw_params: false,
                inputs,
            }
        }
        naga::ShaderStage::Fragment => {
            let mut colors = 0u8;
            let mut integers = 0u8;
            if let Some(result) = &ep.function.result {
                locations(
                    module,
                    result.ty,
                    result.binding.as_ref(),
                    None,
                    |location, ty, _| {
                        if location >= 8 {
                            return Err(unsupported(format!("fragment output location {location} exceeds Metal color attachments")));
                        }
                        colors |= 1 << location;
                        if matches!(
                            ty.scalar_kind(),
                            Some(naga::ScalarKind::Uint | naga::ScalarKind::Sint)
                        ) {
                            integers |= 1 << location;
                        }
                        Ok(())
                    },
                )?;
            }
            StageInfo::Fragment {
                num_render_targets: colors.count_ones() as i32,
                rt_index_int: integers,
                discards: info.may_kill,
            }
        }
        other => return Err(unsupported(format!("shader stage {other:?}"))),
    })
}
