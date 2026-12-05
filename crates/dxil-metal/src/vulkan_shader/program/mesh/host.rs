//! Build the exact Metal 4 PSO from the supplied library. No source compiler,
//! converter, replacement stages or archive fallback participate in replay.

use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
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
        let function = MTL4LibraryFunctionDescriptor::new();
        function.setName(Some(&NSString::from_str(&f.name)));
        function.setLibrary(Some(library));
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
    let compiler = device
        .newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new())
        .map_err(|e| Failure::Compiler(format!("Metal 4 compiler: {e}")))?;
    let state = compiler
        .newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(&desc, None)
        .map_err(|e| Failure::Compiler(format!("link mesh pipeline: {e}")))?;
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

impl Pipeline {
    pub fn interface(&self) -> &Interface {
        &self.interface
    }

    /// Bind discrete buffers by Vulkan (set, binding) and issue one direct
    /// draw. All ranges and the entire grid are checked before encoding.
    ///
    /// # Safety
    /// Keep resources live and synchronized until GPU completion. Supply a
    /// compatible render pass and raster state. As in Vulkan, the caller must
    /// establish dynamic access bounds, output counts, uniformity and absence
    /// of races/aliasing. See docs/design/VULKAN_MESH.md.
    pub unsafe fn draw(
        &self,
        encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
        grid: [u32; 3],
        bindings: &BTreeMap<(u32, u32), BufferSlice<'_>>,
    ) -> Result<()> {
        self.interface.check_grid(grid)?;
        if grid.contains(&0) {
            return Ok(());
        }
        let device = self.state.device().registryID();
        if encoder.device().registryID() != device {
            return Err(invalid("wrong mesh encoder device"));
        }
        let mut sizes = vec![];
        for stage in &self.interface.stages {
            let mut lengths = vec![];
            for b in &stage.buffers {
                let slice = bindings.get(&(b.set, b.binding)).ok_or_else(|| {
                    invalid(format!("missing set {} binding {}", b.set, b.binding))
                })?;
                if slice.buffer.device().registryID() != device
                    || b.metal_slot >= 31
                    || !slice
                        .offset
                        .is_multiple_of(BUFFER_OFFSET_ALIGNMENT as usize)
                    || slice
                        .offset
                        .checked_add(slice.length)
                        .is_none_or(|end| end > slice.buffer.length())
                {
                    return Err(invalid("mesh buffer device, slot, offset or range"));
                }
                lengths.push(slice.length as u64);
            }
            if stage.sizes_buffer.is_some_and(|n| n >= 31) {
                return Err(invalid("size table slot"));
            }
            sizes.push(stage.size_words(&lengths)?);
        }
        encoder.setRenderPipelineState(&self.state);
        for (stage, words) in self.interface.stages.iter().zip(sizes) {
            let model = stage.model()?;
            for (slot, &length) in stage.object_threadgroup_lengths.iter().enumerate() {
                // SAFETY: validated object-only slots, lengths and total.
                unsafe { encoder.setObjectThreadgroupMemoryLength_atIndex(length as usize, slot) };
            }
            for b in &stage.buffers {
                let slice = &bindings[&(b.set, b.binding)];
                let slot = b.metal_slot as usize;
                // SAFETY: checked slots and extents above. The caller owns
                // synchronization, contents and lifetime through completion.
                unsafe {
                    match model {
                        Model::TaskEXT => encoder.setObjectBuffer_offset_atIndex(
                            Some(slice.buffer),
                            slice.offset,
                            slot,
                        ),
                        Model::MeshEXT => encoder.setMeshBuffer_offset_atIndex(
                            Some(slice.buffer),
                            slice.offset,
                            slot,
                        ),
                        _ => encoder.setFragmentBuffer_offset_atIndex(
                            Some(slice.buffer),
                            slice.offset,
                            slot,
                        ),
                    }
                }
            }
            if let Some(slot) = stage.sizes_buffer {
                let bytes = NonNull::from(words.as_slice()).cast();
                let len = words.len() * 4;
                // SAFETY: setBytes copies this live table. The slot is checked.
                unsafe {
                    match model {
                        Model::TaskEXT => {
                            encoder.setObjectBytes_length_atIndex(bytes, len, slot as usize)
                        }
                        Model::MeshEXT => {
                            encoder.setMeshBytes_length_atIndex(bytes, len, slot as usize)
                        }
                        _ => encoder.setFragmentBytes_length_atIndex(bytes, len, slot as usize),
                    }
                }
            }
        }
        encoder.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
            size(grid),
            self.object,
            self.mesh,
        );
        Ok(())
    }
}
