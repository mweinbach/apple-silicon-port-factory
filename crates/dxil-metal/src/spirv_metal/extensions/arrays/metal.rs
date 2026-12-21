//! Metal 4 submission support for `descriptor_arrays.v1`. Materialize the
//! latest descriptor writes immediately before submission. Keep the snapshot,
//! any backing heaps and the rest of the stage state alive through completion.

use std::collections::{BTreeMap, BTreeSet};

use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_metal::*;

use super::{invalid, DescriptorArrays, DescriptorCount, Element, Error, Table};

type Buffer = Retained<Obj<dyn MTLBuffer>>;
type Texture = Retained<Obj<dyn MTLTexture>>;
type Sampler = Retained<Obj<dyn MTLSamplerState>>;

/// Keep creation provenance. An existing direct-slot-only sampler cannot
/// be made argument-buffer compatible by copying its resource ID.
pub struct ArraySampler {
    state: Sampler,
    comparison: bool,
}

impl ArraySampler {
    pub fn new(
        device: &Obj<dyn MTLDevice>,
        desc: &MTLSamplerDescriptor,
        comparison: bool,
    ) -> Result<Self, Error> {
        if !desc.supportArgumentBuffers()
            || (!comparison && desc.compareFunction() != MTLCompareFunction::Never)
        {
            return Err(invalid("incompatible argument-buffer sampler descriptor"));
        }
        let state = device
            .newSamplerStateWithDescriptor(desc)
            .ok_or_else(|| invalid("Metal sampler creation failed"))?;
        Ok(Self { state, comparison })
    }
}

#[derive(Clone, Copy)]
pub enum Descriptor<'a> {
    /// The offset includes any dynamic offset. Range is the visible byte count.
    Buffer {
        resource: &'a Buffer,
        offset: usize,
        range: usize,
    },
    Texture(&'a Texture),
    Sampler(&'a ArraySampler),
    Combined(&'a Texture, &'a ArraySampler),
    /// Null descriptors and partially populated tables need another ABI.
    Unbound,
}

pub struct Binding<'a> {
    pub set: u32,
    pub binding: u32,
    /// Declared layout maximum. Supply exactly the allocated elements below.
    pub layout_count: u32,
    pub elements: &'a [Descriptor<'a>],
}

pub struct Snapshot {
    abi: DescriptorArrays,
    allocated: BTreeMap<(u32, u32), (u32, usize)>,
    tables: BTreeMap<u8, Buffer>,
    lengths: BTreeMap<u32, Buffer>,
    counts: BTreeMap<(u32, u32), u32>,
    buffers: Vec<Buffer>,
    textures: Vec<Texture>,
    samplers: Vec<Sampler>,
}

impl Snapshot {
    /// Apply legal late descriptor writes without changing recorded table
    /// addresses. Validate every replacement before overwriting any table.
    ///
    /// # Safety
    /// No pending GPU use or concurrent CPU access is permitted. Reestablish
    /// residency for the updated resources before submitting recorded work.
    pub unsafe fn refresh(
        &mut self,
        device: &Obj<dyn MTLDevice>,
        bindings: &[Binding<'_>],
    ) -> Result<(), Error> {
        let mut replacement = self.abi.snapshot(device, bindings)?;
        if self.allocated != replacement.allocated
            || self
                .tables
                .values()
                .any(|b| b.device().registryID() != device.registryID())
        {
            return Err(invalid(
                "descriptor allocation or device changed after binding",
            ));
        }
        let copies = self
            .tables
            .iter()
            .map(|(slot, b)| (b, &replacement.tables[slot]))
            .chain(
                self.lengths
                    .iter()
                    .map(|(word, b)| (b, &replacement.lengths[word])),
            );
        for (bound, next) in copies {
            // Both allocations use the same ABI and element count and the
            // replacement was freshly allocated by snapshot().
            unsafe {
                std::ptr::copy_nonoverlapping(
                    next.contents().as_ptr().cast::<u8>(),
                    bound.contents().as_ptr().cast::<u8>(),
                    bound.length(),
                );
            }
        }
        std::mem::swap(&mut self.tables, &mut replacement.tables);
        std::mem::swap(&mut self.lengths, &mut replacement.lengths);
        *self = replacement;
        Ok(())
    }

    /// Fill just the indirect fields of the stage's sizes buffer. Allocate
    /// BindingPlan::sizes_word_count words. Set ordinary byte lengths at
    /// their own reflected indices. Addresses remain stable across refresh.
    pub fn write_sizes(&self, words: &mut [u32]) -> Result<(), Error> {
        if self
            .lengths
            .keys()
            .any(|&i| words.len().saturating_sub(i as usize) < 2)
        {
            return Err(invalid("short stage sizes buffer"));
        }
        for (&i, buf) in &self.lengths {
            let addr = buf.gpuAddress();
            words[i as usize] = addr as u32;
            words[i as usize + 1] = (addr >> 32) as u32;
        }
        Ok(())
    }

    /// Validate a known selector. For shader-computed indices the submitting
    /// renderer must establish the same range for every possible access.
    pub fn check_index(&self, set: u32, binding: u32, index: u32) -> Result<(), Error> {
        if self.counts.get(&(set, binding)).is_some_and(|&n| index < n) {
            Ok(())
        } else {
            Err(invalid(format!(
                "index {index} outside set {set} binding {binding}"
            )))
        }
    }

    /// Include indirect targets as well as the tables. Commit the residency
    /// set and use it on the command buffer before executing the stage.
    pub fn add_residency(&self, set: &Obj<dyn MTLResidencySet>) {
        for b in self
            .tables
            .values()
            .chain(self.lengths.values())
            .chain(&self.buffers)
        {
            set.addAllocation(Obj::from_ref(&**b));
        }
        for t in &self.textures {
            // Views share a root allocation. A buffer texture also needs
            // the backing buffer resident for the lifetime of the view.
            let mut root = t.clone();
            while let Some(parent) = root.parentTexture() {
                root = parent;
            }
            if let Some(b) = root.buffer() {
                set.addAllocation(Obj::from_ref(&*b));
            } else {
                set.addAllocation(Obj::from_ref(&*root));
            }
        }
    }

    /// Iterate `(metal_buffer_slot, table_buffer)` for Metal 3 encoders that
    /// bind argument-buffer `MTLBuffer`s directly instead of an
    /// `MTL4ArgumentTable`.
    pub fn table_buffers(&self) -> impl Iterator<Item = (u8, &Buffer)> {
        self.tables.iter().map(|(&slot, buffer)| (slot, buffer))
    }

    /// # Safety
    /// Use an argument table on the same device with space for the reflected
    /// slots. Bind the other resources independently. Synchronize all accesses,
    /// establish selector bounds and retain this snapshot through completion.
    pub unsafe fn bind(&self, table: &Obj<dyn MTL4ArgumentTable>) {
        for (&slot, buffer) in &self.tables {
            unsafe { table.setAddress_atIndex(buffer.gpuAddress(), slot.into()) };
        }
    }
}

fn resource_id(id: MTLResourceID) -> u64 {
    // Apple's MTLResourceID is a single opaque uint64_t. Preserve all bits.
    unsafe { std::mem::transmute::<MTLResourceID, u64>(id) }
}

fn shared<T: Copy>(device: &Obj<dyn MTLDevice>, words: &[T]) -> Result<Buffer, Error> {
    let bytes = std::mem::size_of_val(words);
    let buf = device
        .newBufferWithLength_options(bytes, MTLResourceOptions::StorageModeShared)
        .ok_or_else(|| invalid("Metal table allocation failed"))?;
    // The newly allocated shared buffer owns exactly these bytes, with no GPU users.
    unsafe {
        std::ptr::copy_nonoverlapping(words.as_ptr(), buf.contents().as_ptr().cast(), words.len())
    };
    Ok(buf)
}

fn texture_shape(
    texture: &Obj<dyn MTLTexture>,
    dimension: &str,
    arrayed: bool,
    multi: bool,
) -> bool {
    use MTLTextureType as T;
    let ty = match (dimension, arrayed, multi) {
        ("D1", false, false) => T::Type1D,
        ("D1", true, false) => T::Type1DArray,
        ("D2", false, false) => T::Type2D,
        ("D2", true, false) => T::Type2DArray,
        ("D2", false, true) => T::Type2DMultisample,
        ("D2", true, true) => T::Type2DMultisampleArray,
        ("D3", false, false) => T::Type3D,
        ("Cube", false, false) => T::TypeCube,
        ("Cube", true, false) => T::TypeCubeArray,
        _ => return false,
    };
    texture.textureType() == ty && !texture.isFramebufferOnly()
}

fn sample_matches(texture: &Obj<dyn MTLTexture>, sample: &str) -> bool {
    use MTLPixelFormat as F;
    // This helper accepts the view classes it can verify. A renderer can
    // encode other compatible formats using the same published table ABI.
    match texture.pixelFormat() {
        F::R8Unorm
        | F::RG8Unorm
        | F::RGBA8Unorm
        | F::RGBA8Unorm_sRGB
        | F::BGRA8Unorm
        | F::BGRA8Unorm_sRGB
        | F::R16Float
        | F::RG16Float
        | F::RGBA16Float
        | F::R32Float
        | F::RG32Float
        | F::RGBA32Float => sample == "Float",
        F::R8Uint | F::R16Uint | F::R32Uint | F::RG32Uint | F::RGBA8Uint | F::RGBA32Uint => {
            sample == "Uint"
        }
        F::R8Sint | F::R16Sint | F::R32Sint | F::RG32Sint | F::RGBA8Sint | F::RGBA32Sint => {
            sample == "Sint"
        }
        F::Depth16Unorm | F::Depth32Float => sample == "Depth",
        _ => false,
    }
}

fn storage_format(format: &str) -> Option<MTLPixelFormat> {
    use MTLPixelFormat as F;
    Some(match format {
        "R32Uint" => F::R32Uint,
        "R32Sint" => F::R32Sint,
        "R32Float" => F::R32Float,
        "Rg32Uint" => F::RG32Uint,
        "Rg32Sint" => F::RG32Sint,
        "Rg32Float" => F::RG32Float,
        "Rgba8Unorm" => F::RGBA8Unorm,
        "Rgba8Uint" => F::RGBA8Uint,
        "Rgba8Sint" => F::RGBA8Sint,
        "Rgba16Float" => F::RGBA16Float,
        "Rgba32Float" => F::RGBA32Float,
        "Rgba32Uint" => F::RGBA32Uint,
        "Rgba32Sint" => F::RGBA32Sint,
        _ => return None,
    })
}

impl DescriptorArrays {
    /// Resolve a dense array for every active source binding. Fail before
    /// touching the encoder if any layout, count, view or range is unusable.
    pub fn snapshot(
        &self,
        device: &Obj<dyn MTLDevice>,
        bindings: &[Binding<'_>],
    ) -> Result<Snapshot, Error> {
        self.snapshot_with_partially_bound(device, bindings, |_, _| false)
    }

    /// Resolve every active source binding, permitting [`Descriptor::Unbound`]
    /// entries on `(set, binding)` pairs where `allow_unbound` returns `true`
    /// (`VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT`). Unbound slots receive a
    /// zero GPU address / resource ID (and zero runtime length); per Vulkan,
    /// shaders must not dynamically access an unbound slot.
    pub fn snapshot_with_partially_bound(
        &self,
        device: &Obj<dyn MTLDevice>,
        bindings: &[Binding<'_>],
        allow_unbound: impl Fn(u32, u32) -> bool,
    ) -> Result<Snapshot, Error> {
        self.check_tables()?;
        if device.argumentBuffersSupport() != MTLArgumentBuffersTier::Tier2 {
            return Err(invalid("Metal argument buffers tier 2 required"));
        }
        let mut sources = BTreeMap::new();
        for b in bindings {
            if sources.insert((b.set, b.binding), b).is_some() {
                return Err(invalid("duplicate source binding"));
            }
        }
        let mut result = Snapshot {
            abi: self.clone(),
            allocated: sources
                .iter()
                .map(|(&key, b)| (key, (b.layout_count, b.elements.len())))
                .collect(),
            tables: BTreeMap::new(),
            lengths: BTreeMap::new(),
            counts: BTreeMap::new(),
            buffers: Vec::new(),
            textures: Vec::new(),
            samplers: Vec::new(),
        };
        let mut unique_samplers = BTreeSet::new();
        for t in &self.tables {
            let key = (t.set, t.binding);
            let b = sources
                .get(&key)
                .ok_or_else(|| invalid(format!("missing table at {key:?}")))?;
            let allocated = u32::try_from(b.elements.len()).map_err(invalid)?;
            let visible = match t.count {
                DescriptorCount::Fixed(n) => n.get(),
                DescriptorCount::Runtime => allocated,
            };
            if visible == 0 || visible > allocated || allocated > b.layout_count || t.buffer >= 31 {
                return Err(invalid(format!(
                    "incompatible table count or slot at {key:?}"
                )));
            }
            if result
                .counts
                .insert(key, visible)
                .is_some_and(|n| n != visible)
            {
                return Err(invalid("inconsistent combined descriptor count"));
            }
            let partial = allow_unbound(t.set, t.binding);
            let mut words = Vec::with_capacity(visible as usize);
            let mut sizes = Vec::new();
            for (index, &entry) in b.elements[..visible as usize].iter().enumerate() {
                if partial && matches!(entry, Descriptor::Unbound) {
                    words.push(0);
                    if t.lengths.is_some() {
                        sizes.push(0);
                    }
                    continue;
                }
                let word = result
                    .element(device, t, entry, &mut unique_samplers)
                    .map_err(|e| invalid(format!("{key:?}[{index}]: {e}")))?;
                if word == 0 {
                    return Err(invalid("null GPU address or resource ID"));
                }
                words.push(word);
                if let Some(a) = t.lengths {
                    let Descriptor::Buffer { range, .. } = entry else {
                        return Err(invalid("expected buffer range"));
                    };
                    let n = u32::try_from(range)
                        .map_err(invalid)?
                        .checked_sub(a.offset)
                        .ok_or_else(|| invalid("range ends before runtime member"))?
                        / a.stride;
                    if n == 0 {
                        return Err(invalid("at least one complete runtime element is required"));
                    }
                    // Vulkan ArrayLength counts whole strides. Ignore trailing
                    // bytes even when a tightly packed last value would fit.
                    sizes.push(a.offset + n * a.stride);
                }
            }
            if let Some(a) = t.lengths {
                result.lengths.insert(a.size_word, shared(device, &sizes)?);
            }
            if result
                .tables
                .insert(t.buffer, shared(device, &words)?)
                .is_some()
            {
                return Err(invalid("duplicate Metal table slot"));
            }
        }
        if result.counts.len() != sources.len() {
            return Err(invalid("unexpected source table"));
        }
        if unique_samplers.len() > device.maxArgumentBufferSamplerCount() {
            return Err(invalid("argument-buffer sampler limit"));
        }
        Ok(result)
    }
}

impl Snapshot {
    fn element(
        &mut self,
        device: &Obj<dyn MTLDevice>,
        t: &Table,
        entry: Descriptor<'_>,
        unique: &mut BTreeSet<u64>,
    ) -> Result<u64, Error> {
        if t.combined != matches!(entry, Descriptor::Combined(..)) {
            return Err(invalid("wrong combined descriptor kind"));
        }
        let registry = device.registryID();
        match (&t.element, entry) {
            (
                Element::Uniform {
                    min_bytes,
                    alignment,
                }
                | Element::Storage {
                    min_bytes,
                    alignment,
                },
                Descriptor::Buffer {
                    resource,
                    offset,
                    range,
                },
            ) => {
                let addr = resource
                    .gpuAddress()
                    .checked_add(offset as u64)
                    .ok_or_else(|| invalid("GPU address overflow"))?;
                if resource.device().registryID() != registry
                    || resource.gpuAddress() == 0
                    || !alignment.is_power_of_two()
                    || !addr.is_multiple_of(*alignment as u64)
                    || (range as u64) < *min_bytes
                    || offset
                        .checked_add(range)
                        .is_none_or(|end| end > resource.length())
                {
                    return Err(invalid("invalid buffer device, alignment or visible range"));
                }
                self.buffers.push(resource.clone());
                Ok(addr)
            }
            (
                Element::Texture {
                    dimension,
                    arrayed,
                    sample,
                    multisampled,
                },
                Descriptor::Texture(tex) | Descriptor::Combined(tex, _),
            ) => {
                if tex.device().registryID() != registry
                    || !texture_shape(tex, dimension, *arrayed, *multisampled)
                    || !tex.usage().contains(MTLTextureUsage::ShaderRead)
                    || !sample_matches(tex, sample)
                {
                    return Err(invalid("incompatible Metal texture view"));
                }
                self.textures.push(tex.clone());
                Ok(resource_id(tex.gpuResourceID()))
            }
            (
                Element::StorageTexture {
                    dimension,
                    arrayed,
                    format,
                    read,
                    write,
                },
                Descriptor::Texture(tex),
            ) => {
                if tex.device().registryID() != registry
                    || !texture_shape(tex, dimension, *arrayed, false)
                    || storage_format(format) != Some(tex.pixelFormat())
                    || (*read && !tex.usage().contains(MTLTextureUsage::ShaderRead))
                    || (*write && !tex.usage().contains(MTLTextureUsage::ShaderWrite))
                    || !(*read || *write)
                {
                    return Err(invalid("incompatible Metal storage texture view"));
                }
                self.textures.push(tex.clone());
                Ok(resource_id(tex.gpuResourceID()))
            }
            (
                Element::Sampler { comparison },
                Descriptor::Sampler(s) | Descriptor::Combined(_, s),
            ) => {
                if s.state.device().registryID() != registry || *comparison != s.comparison {
                    return Err(invalid("incompatible Metal sampler"));
                }
                let id = resource_id(s.state.gpuResourceID());
                unique.insert(id);
                self.samplers.push(s.state.clone());
                Ok(id)
            }
            _ => Err(invalid("unbound or incompatible descriptor")),
        }
    }
}
