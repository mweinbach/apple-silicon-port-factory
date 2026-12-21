//! Build real Metal 4 pipelines solely from the supplied library.
use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_foundation::NSString;
use objc2_metal::*;

pub struct Pipelines {
    interface: Interface,
    compute: Retained<Obj<dyn MTLComputePipelineState>>,
    /// Present only for programs that included the original fragment.
    render: Option<Retained<Obj<dyn MTLRenderPipelineState>>>,
}

impl Pipelines {
    pub fn build(
        device: &Obj<dyn MTLDevice>,
        library: &Obj<dyn MTLLibrary>,
        functions: &[Function],
        value: &serde_json::Value,
    ) -> Result<Self> {
        let interface = Interface::read(value, functions)?;
        if library.device().registryID() != device.registryID() {
            return Err(invalid("library device mismatch"));
        }
        super::super::check_functions(library, functions)?;
        let compiler = device
            .newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new())
            .map_err(|e| unsupported(format!("Metal 4 compiler: {e}")))?;
        let descriptor = |index: usize| -> Retained<MTL4FunctionDescriptor> {
            let f = &functions[index];
            let name = NSString::from_str(&f.name);
            let d = MTL4LibraryFunctionDescriptor::new();
            d.setLibrary(Some(library));
            d.setName(Some(&name));
            Retained::into_super(d)
        };
        let c = MTL4ComputePipelineDescriptor::new();
        let kernel = descriptor(0);
        c.setComputeFunctionDescriptor(Some(&kernel));
        let compute = compiler
            .newComputePipelineStateWithDescriptor_compilerTaskOptions_error(&c, None)
            .map_err(|e| Failure::Compiler(format!("geometry compute link: {e}")))?;
        let render = if interface.renders() {
            let d = MTL4RenderPipelineDescriptor::new();
            let (vertex, fragment) = (descriptor(1), descriptor(2));
            d.setVertexFunctionDescriptor(Some(&vertex));
            d.setFragmentFunctionDescriptor(Some(&fragment));
            // Color zero is the sole fragment output admitted by the compiler.
            unsafe { d.colorAttachments().objectAtIndexedSubscript(0) }
                .setPixelFormat(MTLPixelFormat::RGBA32Float);
            Some(
                compiler
                    .newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(&d, None)
                    .map_err(|e| Failure::Compiler(format!("geometry render link: {e}")))?,
            )
        } else {
            None
        };
        Ok(Self {
            interface,
            compute,
            render,
        })
    }
}

pub fn link(
    device: &Obj<dyn MTLDevice>,
    library: &Obj<dyn MTLLibrary>,
    functions: &[Function],
    interface: &serde_json::Value,
) -> Result<()> {
    Pipelines::build(device, library, functions, interface).map(drop)
}

/// A checked set of final views for one draw instance. Use dedicated buffers
/// at offset zero. The caller owns synchronization and render attachments.
pub struct Bound<'a> {
    pipelines: &'a Pipelines,
    buffers: &'a [Retained<Obj<dyn MTLBuffer>>],
    textures: &'a [Retained<Obj<dyn MTLTexture>>],
    table: Retained<Obj<dyn MTL4ArgumentTable>>,
    threads: u32,
}

impl Pipelines {
    pub fn interface(&self) -> &Interface {
        &self.interface
    }

    pub fn bind<'a>(
        &'a self,
        primitives: u32,
        buffers: &'a [Retained<Obj<dyn MTLBuffer>>],
    ) -> Result<Bound<'a>> {
        if !self.interface.textures.is_empty() || !self.interface.samplers.is_empty() {
            return Err(unsupported(
                "use bind_resources for geometry programs with textures or samplers",
            ));
        }
        self.bind_resources(primitives, buffers, &[], &[])
    }

    pub fn bind_resources<'a>(
        &'a self,
        primitives: u32,
        buffers: &'a [Retained<Obj<dyn MTLBuffer>>],
        textures: &'a [Retained<Obj<dyn MTLTexture>>],
        samplers: &'a [Retained<Obj<dyn MTLSamplerState>>],
    ) -> Result<Bound<'a>> {
        let device = self.compute.device();
        let plan = self.interface.plan(primitives)?;
        let lengths: Vec<_> = buffers.iter().map(|b| b.length() as u64).collect();
        plan.check_lengths(&lengths, device.maxBufferLength() as u64)?;
        if textures.len() != self.interface.textures.len()
            || samplers.len() != self.interface.samplers.len()
        {
            return Err(invalid("texture or sampler count mismatch"));
        }
        let d = MTL4ArgumentTableDescriptor::new();
        d.setMaxBufferBindCount(buffers.len());
        d.setMaxTextureBindCount(textures.len());
        d.setMaxSamplerStateBindCount(samplers.len());
        let table = device
            .newArgumentTableWithDescriptor_error(&d)
            .map_err(|e| unsupported(format!("argument table: {e}")))?;
        let mut ranges = Vec::new();
        for (slot, b) in buffers.iter().enumerate() {
            let start = b.gpuAddress();
            let end = start
                .checked_add(lengths[slot])
                .ok_or_else(|| invalid("GPU address overflow"))?;
            if b.device().registryID() != device.registryID()
                || start == 0
                || start % 4 != 0
                || ranges.iter().any(|&(lo, hi)| start < hi && lo < end)
            {
                return Err(invalid(
                    "wrong device, alignment or overlapping geometry views",
                ));
            }
            ranges.push((start, end));
            // Sizes, device, non-overlap and slot count were checked above.
            // Bound borrows the buffers for the lifetime of this table.
            unsafe {
                table.setAddress_atIndex(start, slot);
            }
        }
        for (spec, tex) in self.interface.textures.iter().zip(textures) {
            if tex.device().registryID() != device.registryID()
                || tex.textureType() != MTLTextureType::Type2D
                || tex.sampleCount() != 1
                || (spec.access.is_writable() && !tex.usage().contains(MTLTextureUsage::ShaderWrite))
                || (spec.access != TextureAccess::Write
                    && !(tex.usage().is_empty() || tex.usage().contains(MTLTextureUsage::ShaderRead)))
            {
                return Err(invalid("wrong device, kind or usage for geometry texture"));
            }
            unsafe {
                table.setTexture_atIndex(tex.gpuResourceID(), spec.slot as usize);
            }
        }
        for (spec, smp) in self.interface.samplers.iter().zip(samplers) {
            unsafe {
                table.setSamplerState_atIndex(smp.gpuResourceID(), spec.slot as usize);
            }
        }
        Ok(Bound {
            pipelines: self,
            buffers,
            textures,
            table,
            threads: plan.threads,
        })
    }
}

impl Bound<'_> {
    pub fn add_residency(&self, set: &Obj<dyn MTLResidencySet>) {
        for b in self.buffers {
            set.addAllocation(Obj::from_ref(&**b));
        }
        for t in self.textures {
            set.addAllocation(Obj::from_ref(&**t));
        }
    }

    /// # Safety
    /// Supply the described, immutable assembled input and final Vulkan byte
    /// images. Keep this binding, its dedicated allocations and residency
    /// alive and exclusively available to the GPU until completion.
    pub unsafe fn expand(&self, encoder: &Obj<dyn MTL4ComputeCommandEncoder>) {
        encoder.setComputePipelineState(&self.pipelines.compute);
        encoder.setArgumentTable(Some(&self.table));
        let line = |width| MTLSize {
            width,
            height: 1,
            depth: 1,
        };
        encoder.dispatchThreadgroups_threadsPerThreadgroup(line(self.threads as usize), line(1));
    }

    /// Check completed draw records (buffer 3, including the overflow flag).
    /// The GPU suppresses an overflowing invocation to contain its writes.
    /// Such a dispatch is a failure even if the command buffer completed.
    pub fn check_results(&self, words: &[u32]) -> Result<()> {
        let i = &self.pipelines.interface;
        let records = words
            .get(..self.threads as usize * 6)
            .ok_or_else(|| invalid("short draw results"))?;
        let width = i.modes.output.arity();
        for (tid, r) in records.chunks_exact(6).enumerate() {
            if r[5] != 0 {
                return Err(invalid(format!("invocation {tid} exceeded OutputVertices")));
            }
            if r[1] != 1
                || r[2] != tid as u32 * i.indices_per_invocation
                || r[3] != 0
                || r[4] > i.modes.max_vertices
                || r[0] % width != 0
                || r[0] > width * r[4].saturating_sub(width - 1)
            {
                return Err(invalid(format!("invalid draw record {tid}")));
            }
        }
        Ok(())
    }

    /// Validate the attachment before allocating residency or encoding.
    pub fn check_target(&self, target: &Obj<dyn MTLTexture>) -> Result<()> {
        if self.pipelines.render.is_none() {
            return Err(unsupported("no linked fragment"));
        }
        if target.device().registryID() != self.pipelines.compute.device().registryID()
            || target.textureType() != MTLTextureType::Type2D
            || target.sampleCount() != 1
            || target.pixelFormat() != MTLPixelFormat::RGBA32Float
            || target.storageMode() == MTLStorageMode::Memoryless
            || target.buffer().is_some()
            || !target.usage().contains(MTLTextureUsage::RenderTarget)
        {
            return Err(unsupported(
                "expected a dedicated same-device single-sample 2D RGBA32Float render target with backing storage",
            ));
        }
        Ok(())
    }

    /// Draw into the whole texture. Load its previous contents unless a
    /// clear color is supplied. Check expansion results before claiming success.
    ///
    /// # Safety
    /// Order all expansion writes before the indirect and vertex reads.
    /// Do not modify those results. Make the separate target resident, use
    /// the same device and retain all allocations through completion.
    pub unsafe fn draw(
        &self,
        cb: &Obj<dyn MTL4CommandBuffer>,
        target: &Obj<dyn MTLTexture>,
        clear: Option<MTLClearColor>,
    ) -> Result<()> {
        self.check_target(target)?;
        if cb.device().registryID() != target.device().registryID() {
            return Err(invalid("command buffer device mismatch"));
        }
        let render = self
            .pipelines
            .render
            .as_ref()
            .expect("checked render pipeline");
        let pass = MTL4RenderPassDescriptor::new();
        // Exactly one attachment, matching the pipeline created above.
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(target));
        if let Some(value) = clear {
            color.setLoadAction(MTLLoadAction::Clear);
            color.setClearColor(value);
        } else {
            color.setLoadAction(MTLLoadAction::Load);
        }
        color.setStoreAction(MTLStoreAction::Store);
        let encoder = cb
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or_else(|| unsupported("render encoder"))?;
        encoder.setViewport(MTLViewport {
            originX: 0.,
            originY: 0.,
            width: target.width() as f64,
            height: target.height() as f64,
            znear: 0.,
            zfar: 1.,
        });
        encoder.setRenderPipelineState(render);
        encoder.setCullMode(MTLCullMode::None);
        encoder.setTriangleFillMode(MTLTriangleFillMode::Fill);
        encoder.setArgumentTable_atStages(
            &self.table,
            MTLRenderStages::Vertex | MTLRenderStages::Fragment,
        );
        let topology = match self.pipelines.interface.modes.output {
            Output::Points => MTLPrimitiveType::Point,
            Output::LineStrip => MTLPrimitiveType::Line,
            Output::TriangleStrip => MTLPrimitiveType::Triangle,
        };
        for t in 0..self.threads {
            encoder.drawPrimitives_indirectBuffer(
                topology,
                self.buffers[3].gpuAddress() + 24 * u64::from(t),
            );
        }
        encoder.endEncoding();
        Ok(())
    }
}
