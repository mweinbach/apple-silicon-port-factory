//! Synchronous Metal 4 execution for the WGL shim's CPU-backed default framebuffer.
//! The guest owns object names and mutability. Each submission snapshots its inputs
//! and publishes results only after successful Metal commit feedback.
#![cfg(any(target_os = "macos", target_os = "ios"))]

mod resources;
pub use resources::{Resources, Texture};

use dxil_metal::{
    hash::{hash128, KeyHasher},
    pso_cache::{self, ComputePipeline, PipelineCache, RenderPipeline},
    pso_manifest::OpenGlRecipe,
    spirv_metal::opengl as gl,
    CompiledShader,
};
use metal_core::{
    device, pipeline,
    recipes::{self, OpenGlHooks},
    Device,
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::ptr::NonNull;

type Object<T> = Retained<ProtocolObject<T>>;
type Result<T> = std::result::Result<T, String>;

enum Executable {
    Graphics(RenderPipeline, gl::StageMetadata, gl::StageMetadata),
    Compute(ComputePipeline, gl::StageMetadata, MTLSize),
}

/// Immutable, fully linked stages. The same executable can survive a failed
/// relink or deletion of the shader objects that supplied it.
pub struct Program {
    layout: gl::ProgramLayout,
    executable: Executable,
}

fn gpu() -> Result<&'static Device> {
    device().ok_or_else(|| "programmable OpenGL requires a Metal 4 device".into())
}

fn size([x, y, z]: [u32; 3]) -> MTLSize {
    MTLSize {
        width: x as usize,
        height: y as usize,
        depth: z as usize,
    }
}

/// All static state is fixed by this ABI and the compiled stages. Also bind
/// the archive to the supplied library bytes, including for offline callers
/// which can supply a new library for an existing source request.
pub fn pipeline_key(stages: &[&CompiledShader]) -> u128 {
    let mut key = KeyHasher::new("opengl-rgba8-triangles-packed-float4/v2");
    for s in stages {
        key.u32(s.stage.to_raw())
            .u128(s.key)
            .u128(hash128(&s.metallib))
            .bytes(s.function_name.as_bytes());
    }
    key.finish()
}

/// Register `opengl-metal` callbacks with `metal-core` so `PsoRecipe::OpenGl`
/// participates in unified prewarming and archive verification.
pub fn register_pso_hooks() {
    recipes::register_opengl_hooks(OpenGlHooks {
        pipeline_key,
        replay: |cache, state, stages| Program::link_prepared(cache, state, stages).map(|_| ()),
    });
}

fn exact_library(shader: &CompiledShader) -> Result<pso_cache::Library> {
    pipeline::exact_library(shader, "OpenGL")
}

impl Program {
    /// Sealed guest links require a prewarmed device archive. Explicit
    /// prewarming uses link_prepared to prepare it from portable libraries.
    pub fn link(stages: &[&CompiledShader]) -> Result<Self> {
        register_pso_hooks();
        // Report source and interface errors before opening a device, even
        // during sealed playback where only a cold archive calls for prewarm.
        let interfaces = stages
            .iter()
            .map(|s| gl::validate_artifact(s).map(|m| (s.stage, m)))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let layout = gl::link_metadata(&interfaces).map_err(|e| e.to_string())?;
        let cache = pipeline::pso_cache()?;
        let link = || Self::link_validated(cache, stages, layout);
        if dxil_metal::cache::source_compilation_disabled() {
            pso_cache::run_archive_only(link).map_err(|e| {
                format!(
                    "OpenGL archive-only link failed. \
                         Prewarm this program on the destination device. {e}"
                )
            })
        } else {
            link()
        }
    }

    pub fn link_guest(sources: &[(&CompiledShader, &str)]) -> Result<Self> {
        for &(s, source) in sources {
            let metadata = gl::metadata(s).map_err(|e| e.to_string())?;
            if metadata.original_hash != hash128(source.as_bytes()) {
                return Err("OpenGL guest source differs from the compiled stage".into());
            }
        }
        let stages = sources.iter().map(|(s, _)| *s).collect::<Vec<_>>();
        let program = Self::link(&stages)?;
        if !dxil_metal::cache::source_compilation_disabled() {
            if let Some(writer) = recipes::global_writer() {
                if let Err(e) = writer.record_opengl(sources) {
                    log::warn!(target: "shaders", "OpenGL PSO manifest: {e}");
                }
            }
        }
        Ok(program)
    }

    /// Explicit device preparation from exact libraries supplied by the caller.
    /// Never discovers a source compiler or re-resolves stages through a global
    /// cache. A surrounding run_archive_only scope still forbids a cold PSO.
    pub fn link_prepared(
        cache: &PipelineCache,
        state: &OpenGlRecipe,
        stages: &[&CompiledShader],
    ) -> Result<Self> {
        register_pso_hooks();
        let layout = state.validate_prepared(stages)?;
        Self::link_validated(cache, stages, layout)
    }

    fn link_validated(
        cache: &PipelineCache,
        stages: &[&CompiledShader],
        layout: gl::ProgramLayout,
    ) -> Result<Self> {
        let key = Some(pipeline_key(stages));
        let meta = |s: &CompiledShader| gl::metadata(s).cloned().map_err(|e| e.to_string());
        let executable = match stages {
            [cs] => {
                let m = meta(cs)?;
                let [x, y, z] = cs
                    .reflection
                    .threadgroup_size()
                    .ok_or("missing OpenGL local size")?;
                let total = x
                    .checked_mul(y)
                    .and_then(|n| n.checked_mul(z))
                    .filter(|&n| n > 0)
                    .ok_or("invalid OpenGL local size")?;
                let d = gpu()?;
                let limit = d.dev.maxThreadsPerThreadgroup();
                let threads = size([x, y, z]);
                if threads.width > limit.width
                    || threads.height > limit.height
                    || threads.depth > limit.depth
                {
                    return Err("OpenGL local size exceeds the device dimensions".into());
                }
                let pso = cache
                    .compute_pipeline_from_function(key, &*exact_library(cs)?, &cs.function_name)
                    .map_err(|e| e.to_string())?;
                let dynamic: usize = m.threadgroup.iter().map(|&(_, n)| n as usize).sum();
                if total as usize > pso.maxTotalThreadsPerThreadgroup()
                    || dynamic + pso.staticThreadgroupMemoryLength()
                        > d.dev.maxThreadgroupMemoryLength()
                {
                    return Err(
                        "OpenGL local size or shared memory exceeds the compute pipeline limits"
                            .into(),
                    );
                }
                Executable::Compute(pso, m, threads)
            }
            [vs, fs] => {
                let vertex = meta(vs)?;
                let fragment = meta(fs)?;
                let vertex_lib = exact_library(vs)?;
                let fragment_lib = exact_library(fs)?;
                let desc = MTL4RenderPipelineDescriptor::new();
                desc.setVertexFunctionDescriptor(Some(&pipeline::function_descriptor(
                    &vertex_lib,
                    &vs.function_name,
                )));
                desc.setFragmentFunctionDescriptor(Some(&pipeline::function_descriptor(
                    &fragment_lib,
                    &fs.function_name,
                )));
                desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
                desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
                desc.setAlphaToOneState(MTL4AlphaToOneState::Disabled);
                unsafe { desc.setMaxVertexAmplificationCount(1) };
                pipeline::apply_immutable_pipeline_options(&desc);
                let vd = MTLVertexDescriptor::new();
                let slot = usize::from(gl::VERTEX_BUFFER);
                // gl::link checked all attribute locations, lane counts and slots.
                unsafe {
                    desc.setRasterSampleCount(1);
                    desc.colorAttachments()
                        .objectAtIndexedSubscript(0)
                        .setPixelFormat(MTLPixelFormat::RGBA8Unorm);
                    if !layout.attributes.is_empty() {
                        vd.layouts()
                            .objectAtIndexedSubscript(slot)
                            .setStride(layout.attributes.len() * 16);
                        for (i, v) in layout.attributes.iter().enumerate() {
                            let a = vd
                                .attributes()
                                .objectAtIndexedSubscript(v.location as usize);
                            a.setBufferIndex(slot);
                            a.setOffset(i * 16);
                            a.setFormat(
                                [
                                    MTLVertexFormat::Float,
                                    MTLVertexFormat::Float2,
                                    MTLVertexFormat::Float3,
                                    MTLVertexFormat::Float4,
                                ][v.lanes as usize - 1],
                            );
                        }
                        desc.setVertexDescriptor(Some(&vd));
                    }
                }
                let pso = cache
                    .render_pipeline(key, &desc)
                    .map_err(|e| e.to_string())?;
                Executable::Graphics(pso, vertex, fragment)
            }
            _ => return Err("invalid OpenGL stage group".into()),
        };
        Ok(Self { layout, executable })
    }

    pub fn layout(&self) -> &gl::ProgramLayout {
        &self.layout
    }
    pub fn stages(&self) -> impl Iterator<Item = &gl::StageMetadata> {
        let (first, second) = match &self.executable {
            Executable::Graphics(_, v, f) => (v, Some(f)),
            Executable::Compute(_, c, _) => (c, None),
        };
        std::iter::once(first).chain(second)
    }
    pub fn local_size(&self) -> Option<[u32; 3]> {
        match &self.executable {
            Executable::Compute(_, _, s) => Some([s.width as u32, s.height as u32, s.depth as u32]),
            _ => None,
        }
    }

    /// Results are indexed by GL shader storage binding. Lengths are unchanged.
    pub fn dispatch(
        &self,
        groups: [u32; 3],
        resources: &Resources<'_>,
    ) -> Result<Vec<(u32, Vec<u8>)>> {
        let Executable::Compute(pso, stage, threads) = &self.executable else {
            return Err("dispatch needs a compute program".into());
        };
        if groups.iter().any(|&n| n > 65535) {
            return Err("compute group count exceeds 65535".into());
        }
        if groups.contains(&0) {
            return Ok(Vec::new());
        }
        objc2::rc::autoreleasepool(|_| {
            let mut upload = resources::Upload::acquire(gpu()?)?;
            let table = upload.table(0, stage, resources)?;
            upload.run(|cb| {
                let enc = cb
                    .computeCommandEncoder()
                    .ok_or("Metal 4 compute encoder")?;
                enc.setComputePipelineState(pso);
                enc.setArgumentTable(Some(&table));
                for &(index, len) in &stage.threadgroup {
                    unsafe {
                        enc.setThreadgroupMemoryLength_atIndex(len as usize, index.into());
                    }
                }
                enc.dispatchThreadgroups_threadsPerThreadgroup(size(groups), *threads);
                enc.endEncoding();
                Ok(())
            })?;
            Ok(upload.outputs())
        })
    }

    pub fn draw(&self, draw: Draw<'_>, resources: &Resources<'_>) -> Result<()> {
        let Executable::Graphics(pso, vs, fs) = &self.executable else {
            return Err("draw needs a graphics program".into());
        };
        let Some((viewport, scissor)) = draw.validate(self.layout.attributes.len())? else {
            return Ok(());
        };
        objc2::rc::autoreleasepool(|_| {
            let mut upload = resources::Upload::acquire(gpu()?)?;
            let rt = upload.image(
                draw.width,
                draw.height,
                draw.pixels,
                MTLTextureUsage::RenderTarget,
            )?;
            let vertex = upload.table(0, vs, resources)?;
            let fragment = upload.table(1, fs, resources)?;
            if !draw.vertices.is_empty() {
                // Contiguous float4 arrays contain no padding.
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        draw.vertices.as_ptr().cast::<u8>(),
                        std::mem::size_of_val(draw.vertices),
                    )
                };
                let address = upload.buffer_addr(bytes)?;
                unsafe {
                    vertex.setAddress_atIndex(address, gl::VERTEX_BUFFER.into());
                }
            }
            let index = draw
                .indices
                .map(|ix| upload.buffer_addr(resources::words(ix)))
                .transpose()?;
            upload.run(|cb| {
                let pass = MTL4RenderPassDescriptor::new();
                let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
                color.setTexture(Some(&rt));
                color.setLoadAction(MTLLoadAction::Load);
                color.setStoreAction(MTLStoreAction::Store);
                let enc = cb
                    .renderCommandEncoderWithDescriptor(&pass)
                    .ok_or("Metal 4 render encoder")?;
                enc.setRenderPipelineState(pso);
                enc.setViewport(viewport);
                enc.setScissorRect(scissor);
                // The vertex adapter reverses clip Y to map GL row 0 to Metal row 0.
                enc.setFrontFacingWinding(if draw.clockwise {
                    MTLWinding::CounterClockwise
                } else {
                    MTLWinding::Clockwise
                });
                enc.setCullMode(match draw.cull {
                    Cull::None => MTLCullMode::None,
                    Cull::Front => MTLCullMode::Front,
                    Cull::Back => MTLCullMode::Back,
                });
                enc.setArgumentTable_atStages(&vertex, MTLRenderStages::Vertex);
                enc.setArgumentTable_atStages(&fragment, MTLRenderStages::Fragment);
                let mode = if draw.strip {
                    MTLPrimitiveType::TriangleStrip
                } else {
                    MTLPrimitiveType::Triangle
                };
                let count = draw.count as usize;
                // validate checked the full index and vertex window before submission.
                unsafe {
                    if let Some(addr) = index {
                        enc.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferLength(
                            mode, count, MTLIndexType::UInt32, addr, count * 4,
                        );
                    } else {
                        enc.drawPrimitives_vertexStart_vertexCount(mode, draw.first as usize, count);
                    }
                }
                enc.endEncoding();
                Ok(())
            })?;
            // image checked the tightly packed destination size. Only publish
            // pixels after the GPU has successfully finished using the texture.
            unsafe {
                rt.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(&mut draw.pixels[0]).cast(),
                    draw.width as usize * 4,
                    resources::region(draw.width, draw.height),
                    0,
                );
            }
            Ok(())
        })
    }
}

pub enum Cull {
    None,
    Front,
    Back,
}

pub struct Draw<'a> {
    pub width: u32,
    pub height: u32,
    /// Tightly packed GL bottom-up RGBA8, also the initial attachment contents.
    pub pixels: &'a mut [u8],
    pub viewport: [i32; 4],
    pub depth_range: [f64; 2],
    /// GL x, y, width, height, clipped against the attachment.
    pub scissor: Option<[i32; 4]>,
    pub clockwise: bool,
    pub cull: Cull,
    pub strip: bool,
    pub first: u32,
    pub count: u32,
    pub indices: Option<&'a [u32]>,
    /// Interleaved in layout().attributes order, starting at vertex zero.
    /// Preserve the original indices and first for gl_VertexID.
    pub vertices: &'a [[f32; 4]],
}

impl Draw<'_> {
    fn validate(&self, attrs: usize) -> Result<Option<(MTLViewport, MTLScissorRect)>> {
        if self.count == 0 {
            return Ok(None);
        }
        let last = if let Some(ix) = self.indices {
            if self.first != 0 || ix.len() != self.count as usize {
                return Err("invalid element window".into());
            }
            *ix.iter().max().ok_or("empty elements")?
        } else {
            self.first
                .checked_add(self.count - 1)
                .ok_or("vertex range overflow")?
        };
        if last > i32::MAX as u32 || self.vertices.len() < (last as usize + 1) * attrs {
            return Err("vertex fetch exceeds packed stream".into());
        }
        let [x, y, w, h] = self.viewport;
        let [near, far] = self.depth_range;
        if x < 0
            || y < 0
            || w < 0
            || h < 0
            || (x as u32 + w as u32) > self.width
            || (y as u32 + h as u32) > self.height
            || !(0.0..=1.0).contains(&near)
            || !(near..=1.0).contains(&far)
        {
            return Err("unsupported viewport or depth range".into());
        }
        let viewport = MTLViewport {
            originX: x.into(),
            originY: y.into(),
            width: w.into(),
            height: h.into(),
            znear: near,
            zfar: far,
        };
        let [l, b, sw, sh] = self.scissor.unwrap_or([x, y, w, h]);
        if sw < 0 || sh < 0 {
            return Err("negative scissor size".into());
        }
        let clip = |v: i32, n: u32| (v.max(0) as u32).min(n) as usize;
        let left = clip(l, self.width);
        let bottom = clip(b, self.height);
        let width = clip(l.saturating_add(sw), self.width) - left;
        let height = clip(b.saturating_add(sh), self.height) - bottom;
        if w == 0 || h == 0 || width == 0 || height == 0 {
            return Ok(None);
        }
        Ok(Some((
            viewport,
            MTLScissorRect {
                x: left,
                y: bottom,
                width,
                height,
            },
        )))
    }
}
