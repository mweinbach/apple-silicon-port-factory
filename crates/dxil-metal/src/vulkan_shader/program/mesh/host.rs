//! Build the exact Metal 4 PSO from the supplied library. No source compiler,
//! converter, replacement stages or archive fallback participate in replay.

use super::super::metal4;
use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::ptr::NonNull;

type Device = ProtocolObject<dyn MTLDevice>;
type Library = ProtocolObject<dyn MTLLibrary>;

fn size([x, y, z]: [u32; 3]) -> MTLSize {
    MTLSize {
        width: x as usize,
        height: y as usize,
        depth: z as usize,
    }
}

pub struct BufferSlice<'a> {
    pub buffer: &'a ProtocolObject<dyn MTLBuffer>,
    pub offset: usize,
    pub length: usize,
}

pub struct Pipeline {
    state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    interface: Interface,
    object: MTLSize,
    mesh: MTLSize,
}

pub fn link(
    device: &Device,
    library: &Library,
    functions: &[Function],
    interface: &serde_json::Value,
) -> Result<()> {
    pipeline(device, library, functions, interface).map(drop)
}

pub fn pipeline(
    device: &Device,
    library: &Library,
    functions: &[Function],
    interface: &serde_json::Value,
) -> Result<Pipeline> {
    let interface = Interface::read(interface, functions)?;
    super::super::check_functions(library, functions)?;
    if interface.requires_mesh || interface.requires_object {
        return Err(unsupported(
            "partial mesh export needs a matching object or mesh stage",
        ));
    }
    if crate::pso_cache::is_archive_only_mode() {
        return Err(unsupported(
            "mesh program linking requires device PSO creation",
        ));
    }
    if device.registryID() != library.device().registryID()
        || !device.supportsFamily(MTLGPUFamily::Apple7)
        || !device.supportsFamily(MTLGPUFamily::Metal4)
    {
        return Err(unsupported(
            "mesh library requires its Apple family 7+ Metal 4 device",
        ));
    }
    let desc = MTL4MeshRenderPipelineDescriptor::new();
    desc.setRasterizationEnabled(interface.rasterization);
    // SAFETY: the canonical v1 contract always uses one sample.
    unsafe { desc.setRasterSampleCount(interface.sample_count as usize) };
    if interface.rasterization {
        // SAFETY: color attachment zero is always in the descriptor array.
        unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) }
            .setPixelFormat(MTLPixelFormat::RGBA8Unorm);
    }
    let mut object = size([1; 3]);
    let mut mesh = size([1; 3]);
    let max = device.maxThreadsPerThreadgroup();
    for (f, stage) in functions.iter().zip(&interface.stages) {
        let function = metal4::function(library, &f.name);
        if f.kind == FunctionKind::Fragment {
            desc.setFragmentFunctionDescriptor(Some(&function));
            continue;
        }
        let group = stage
            .threads
            .ok_or_else(|| invalid("missing mesh workgroup"))?;
        let total = check_group(group, MAX_GROUP)? as usize;
        let shape = size(group);
        if shape.width > max.width
            || shape.height > max.height
            || shape.depth > max.depth
            || stage.shared_bytes as usize > device.maxThreadgroupMemoryLength()
        {
            return Err(unsupported("mesh workgroup exceeds device limits"));
        }
        if f.kind == FunctionKind::Object {
            object = shape;
            let bytes = stage
                .payload
                .as_ref()
                .map(|p| p.allocation_bytes)
                .unwrap_or(stage.object_grid_scratch_bytes);
            desc.setObjectFunctionDescriptor(Some(&function));
            desc.setPayloadMemoryLength(bytes as usize);
            desc.setMaxTotalThreadgroupsPerMeshGrid(MAX_GRID as usize);
            desc.setMaxTotalThreadsPerObjectThreadgroup(total);
            desc.setRequiredThreadsPerObjectThreadgroup(shape);
        } else {
            mesh = shape;
            desc.setMeshFunctionDescriptor(Some(&function));
            desc.setMaxTotalThreadsPerMeshThreadgroup(total);
            desc.setRequiredThreadsPerMeshThreadgroup(shape);
        }
    }
    let state = metal4::Compiler::new(device)?.render(&desc)?;
    for stage in &interface.stages {
        if let Some(bound) = stage.child_grid_upper_bound {
            if check_child_grid(bound)? as usize > state.maxTotalThreadgroupsPerMeshGrid() {
                return Err(unsupported(
                    "linked object dispatch limit below source bound",
                ));
            }
        }
        let (width, max_threads) = match stage.model()? {
            Model::TaskEXT => (
                state.objectThreadExecutionWidth(),
                state.maxTotalThreadsPerObjectThreadgroup(),
            ),
            Model::MeshEXT => (
                state.meshThreadExecutionWidth(),
                state.maxTotalThreadsPerMeshThreadgroup(),
            ),
            _ => continue,
        };
        let threads = stage
            .threads
            .ok_or_else(|| invalid("missing linked workgroup"))?;
        if stage
            .required_simd_width
            .is_some_and(|n| width != n as usize)
            || check_group(threads, MAX_GROUP)? as usize > max_threads
        {
            return Err(unsupported(
                "linked SIMD width or threadgroup limit differs from mesh contract",
            ));
        }
    }
    Ok(Pipeline {
        state,
        interface,
        object,
        mesh,
    })
}

/// Checked argument tables for one direct draw.
pub struct Bound<'a> {
    pipeline: &'a Pipeline,
    grid: [u32; 3],
    tables: Vec<(MTLRenderStages, Retained<ProtocolObject<dyn MTL4ArgumentTable>>)>,
    buffers: Vec<&'a ProtocolObject<dyn MTLBuffer>>,
    /// Runtime array lengths of every stage, each at a 16-byte boundary.
    sizes: Option<Retained<ProtocolObject<dyn MTLBuffer>>>,
}

impl Pipeline {
    pub fn interface(&self) -> &Interface {
        &self.interface
    }

    /// Bind discrete buffers by Vulkan (set, binding). All ranges and the
    /// entire grid are checked here, before any encoding.
    pub fn bind<'a>(
        &'a self,
        grid: [u32; 3],
        bindings: &BTreeMap<(u32, u32), BufferSlice<'a>>,
    ) -> Result<Bound<'a>> {
        self.interface.check_grid(grid)?;
        let mut bound = Bound {
            pipeline: self,
            grid,
            tables: vec![],
            buffers: vec![],
            sizes: None,
        };
        if grid.contains(&0) {
            return Ok(bound);
        }
        let device = self.state.device();
        let id = device.registryID();
        let mut words: Vec<u32> = vec![];
        let mut size_slots = vec![];
        for stage in &self.interface.stages {
            let count = stage
                .buffers
                .iter()
                .map(|b| b.metal_slot + 1)
                .chain(stage.sizes_buffer.map(|n| n + 1))
                .max()
                .unwrap_or(0);
            if count > 31 {
                return Err(invalid("mesh buffer slot"));
            }
            let table = metal4::table(&device, count as usize, 0, 0)?;
            let mut lengths = vec![];
            for b in &stage.buffers {
                let slice = bindings.get(&(b.set, b.binding)).ok_or_else(|| {
                    invalid(format!("missing set {} binding {}", b.set, b.binding))
                })?;
                if slice.buffer.device().registryID() != id
                    || !slice
                        .offset
                        .is_multiple_of(BUFFER_OFFSET_ALIGNMENT as usize)
                    || slice
                        .offset
                        .checked_add(slice.length)
                        .is_none_or(|end| end > slice.buffer.length())
                {
                    return Err(invalid("mesh buffer device, offset or range"));
                }
                lengths.push(slice.length as u64);
                bound.buffers.push(slice.buffer);
                // SAFETY: the table covers every slot and the range was checked.
                unsafe {
                    table.setAddress_atIndex(
                        slice.buffer.gpuAddress() + slice.offset as u64,
                        b.metal_slot as usize,
                    );
                }
            }
            let sizes = stage.size_words(&lengths)?;
            if let Some(slot) = stage.sizes_buffer {
                words.resize(words.len().next_multiple_of(4), 0);
                size_slots.push((bound.tables.len(), slot as usize, words.len() * 4));
                words.extend(sizes);
            }
            let stages = match stage.model()? {
                Model::TaskEXT => MTLRenderStages::Object,
                Model::MeshEXT => MTLRenderStages::Mesh,
                _ => MTLRenderStages::Fragment,
            };
            bound.tables.push((stages, table));
        }
        if !words.is_empty() {
            // SAFETY: Metal copies exactly the live words.
            let sizes = unsafe {
                device.newBufferWithBytes_length_options(
                    NonNull::from(words.as_slice()).cast(),
                    words.len() * 4,
                    MTLResourceOptions::StorageModeShared,
                )
            }
            .ok_or_else(|| unsupported("mesh size table"))?;
            for (i, slot, offset) in size_slots {
                // SAFETY: the slot and offset were derived from this table and buffer.
                unsafe {
                    bound.tables[i]
                        .1
                        .setAddress_atIndex(sizes.gpuAddress() + offset as u64, slot);
                }
            }
            bound.sizes = Some(sizes);
        }
        Ok(bound)
    }
}

impl Bound<'_> {
    /// Metal 4 has no implicit residency. Add every allocation this draw reads.
    pub fn add_residency(&self, set: &ProtocolObject<dyn MTLResidencySet>) {
        for b in &self.buffers {
            set.addAllocation(ProtocolObject::from_ref(*b));
        }
        if let Some(b) = &self.sizes {
            set.addAllocation(ProtocolObject::from_ref(&**b));
        }
    }

    /// Issue one direct draw.
    ///
    /// # Safety
    /// Keep this binding and its resources live, resident and synchronized
    /// until GPU completion. Supply a compatible render pass and raster state.
    /// As in Vulkan, the caller must establish dynamic access bounds, output
    /// counts, uniformity and absence of races/aliasing. See
    /// docs/design/VULKAN_MESH.md.
    pub unsafe fn draw(&self, encoder: &ProtocolObject<dyn MTL4RenderCommandEncoder>) -> Result<()> {
        let p = self.pipeline;
        if self.grid.contains(&0) {
            return Ok(());
        }
        let id = p.state.device().registryID();
        if encoder.commandBuffer().is_none_or(|cb| cb.device().registryID() != id) {
            return Err(invalid("wrong mesh encoder device"));
        }
        encoder.setRenderPipelineState(&p.state);
        for stage in &p.interface.stages {
            for (slot, &length) in stage.object_threadgroup_lengths.iter().enumerate() {
                // SAFETY: validated object-only slots, lengths and total.
                unsafe { encoder.setObjectThreadgroupMemoryLength_atIndex(length as usize, slot) };
            }
        }
        for (stages, table) in &self.tables {
            encoder.setArgumentTable_atStages(table, *stages);
        }
        encoder.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
            size(self.grid),
            p.object,
            p.mesh,
        );
        Ok(())
    }
}
