//! Synchronous Metal 4 draws for the CPU-backed Direct3D 8/9 surfaces.
//!
//! The COM layers snapshot only the addressed ranges, under their device lock.
//! Every call uploads current data and preserves the previous target contents.
//! Readback follows successful command completion, so LockRect and subsequent
//! draws observe the same storage even when the render target is a texture.

use super::{device, pipeline, Device};
use crate::state;
use dxil_metal::{hash::KeyHasher, native_sm13 as sm, BackendKind, ShaderPipeline, ShaderStage};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::ptr::NonNull;

#[cfg(test)]
mod tests;
mod upload;

type Result<T> = std::result::Result<T, String>;
type Object<T> = Retained<ProtocolObject<T>>;

/// The live path has no sealed SM1–3 library format yet. Never initialize
/// ShaderPipeline::global just to check policy, as that can start a converter.
fn live_compilation() -> Result<()> {
    if cfg!(target_os = "ios")
        || dxil_metal::cache::is_cache_only_mode()
        || dxil_metal::pso_cache::is_archive_only_mode()
        || BackendKind::from_env() == Some(BackendKind::CacheOnly)
        || ShaderPipeline::backend_if_initialized() == Some(BackendKind::CacheOnly)
    {
        return Err("native SM1–3 requires live macOS compilation, unavailable on iOS or in cache-only or archive-only mode".into());
    }
    Ok(())
}

fn gpu() -> Result<&'static Device> {
    device()
        .filter(|d| d.metal4)
        .ok_or_else(|| "native SM1–3 needs a Metal 4 device".into())
}

/// A validated stage and its library. Keeping the metadata private prevents
/// callers from supplying a binding layout that disagrees with compiled code.
pub struct Shader {
    translation: sm::Translation,
    library: Object<dyn MTLLibrary>,
    key: u128,
}

impl Shader {
    pub fn compile(bytes: &[u8], expected: ShaderStage, optimize: bool) -> Result<Self> {
        live_compilation()?;
        let t = sm::translate_with_options(bytes, optimize).map_err(|e| e.to_string())?;
        if t.version.stage != expected {
            return Err(format!("expected {expected:?}, got {}", t.version));
        }
        let opts = MTLCompileOptions::new();
        opts.setLanguageVersion(MTLLanguageVersion::Version4_0);
        opts.setMathMode(MTLMathMode::Safe);
        opts.setMathFloatingPointFunctions(MTLMathFloatingPointFunctions::Precise);
        let library = gpu()?
            .dev
            .newLibraryWithSource_options_error(&NSString::from_str(&t.msl), Some(&opts))
            .map_err(|e| format!("{} MSL compilation: {e}", t.version))?;
        let key = t.stage_key(bytes);
        Ok(Self {
            translation: t,
            library,
            key,
        })
    }
    pub fn translation(&self) -> &sm::Translation {
        &self.translation
    }
}

pub struct Stage<'a> {
    pub shader: &'a Shader,
    /// From native_sm13::Bindings::pack_constants.
    pub constants: Vec<u8>,
    pub textures: Vec<Texture>,
}

/// Tightly packed levels of one D3D 2D texture, starting at mip 0.
pub struct Texture {
    pub register: u16,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub levels: Vec<Vec<u8>>,
    pub sampler: Sampler,
}

/// Numeric D3DTEXTUREADDRESS and D3DTEXTUREFILTERTYPE values.
#[derive(Clone, Copy, Debug)]
pub struct Sampler {
    pub address: [u32; 2],
    pub min: u32,
    pub mag: u32,
    pub mip: u32,
    pub srgb: bool,
}
impl Default for Sampler {
    fn default() -> Self {
        Self {
            address: [1, 1],
            min: 1,
            mag: 1,
            mip: 0,
            srgb: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Attribute {
    pub register: u16,
    pub stream: u16,
    pub offset: u32,
    /// D3DDECLTYPE (the first eight also match D3DVSDT).
    pub format: u8,
}
impl Attribute {
    fn layout(self) -> Result<(MTLVertexFormat, u32)> {
        use MTLVertexFormat as V;
        Ok(match self.format {
            0 => (V::Float, 4),
            1 => (V::Float2, 8),
            2 => (V::Float3, 12),
            3 => (V::Float4, 16),
            4 => (V::UChar4Normalized_BGRA, 4),
            5 => (V::UChar4, 4),
            6 => (V::Short2, 4),
            7 => (V::Short4, 8),
            8 => (V::UChar4Normalized, 4),
            9 => (V::Short2Normalized, 4),
            10 => (V::Short4Normalized, 8),
            11 => (V::UShort2Normalized, 4),
            12 => (V::UShort4Normalized, 8),
            15 => (V::Half2, 4),
            16 => (V::Half4, 8),
            f => return Err(format!("unsupported vertex declaration type {f}")),
        })
    }
    pub fn size(self) -> Result<u32> {
        Ok(self.layout()?.1)
    }
}

pub struct Stream {
    pub slot: u16,
    pub stride: u32,
    pub bytes: Vec<u8>,
}

/// Streams start at vertex zero. Indices, when present, have already been
/// rebased into this window. Triangle fans are expanded by the caller.
pub struct Geometry {
    pub strip: bool,
    pub vertex_count: u32,
    pub indices: Option<Vec<u32>>,
    pub attributes: Vec<Attribute>,
    pub streams: Vec<Stream>,
}

/// Each triple is (D3DBLEND source, destination, D3DBLENDOP).
#[derive(Clone, Copy, Debug)]
pub struct Blend {
    pub rgb: [u32; 3],
    pub alpha: [u32; 3],
}

pub struct Raster {
    /// x, y, width, height in D3D8/9 window coordinates.
    pub viewport: [u32; 4],
    pub depth_range: [f32; 2],
    /// Optional left, top, right, bottom in target coordinates.
    pub scissor: Option<[u32; 4]>,
    pub cull: u32,
    pub write_mask: u8,
    pub blend: Option<Blend>,
}

pub struct Target<'a> {
    pub width: u32,
    pub height: u32,
    /// D3DFMT_A8R8G8B8 or D3DFMT_X8R8G8B8, tightly packed.
    pub format: u32,
    pub pixels: &'a mut [u8],
}

impl Geometry {
    fn descriptor(
        &self,
        vs: &sm::Translation,
        key: &mut KeyHasher,
    ) -> Result<Retained<MTLVertexDescriptor>> {
        if self.vertex_count == 0 {
            return Err("empty vertex window".into());
        }
        if let Some(ix) = &self.indices {
            if ix.iter().any(|&i| i >= self.vertex_count) {
                return Err("index exceeds uploaded vertex window".into());
            }
        }
        let n = self
            .indices
            .as_ref()
            .map_or(self.vertex_count as usize, Vec::len);
        if n < 3 || !self.strip && !n.is_multiple_of(3) {
            return Err("incomplete triangle draw".into());
        }
        if self.attributes.len() != vs.inputs.len() {
            return Err("vertex layout does not match the shader input count".into());
        }
        let vd = MTLVertexDescriptor::new();
        let mut slots = [None; 16];
        for s in &self.streams {
            let slot = slots
                .get_mut(s.slot as usize)
                .ok_or("stream index exceeds 15")?;
            if slot.replace(s).is_some() || !(4..=2048).contains(&s.stride) || s.stride % 4 != 0 {
                return Err(format!(
                    "duplicate stream or invalid DWORD stride {} for stream {}",
                    s.stride, s.slot
                ));
            }
        }
        for input in &vs.inputs {
            let sm::Register::Input(n) = input.register else {
                return Err("expected vN vertex input".into());
            };
            let a = self
                .attributes
                .iter()
                .find(|a| a.register == n)
                .ok_or_else(|| format!("missing attribute v{n}"))?;
            let stream = slots
                .get(a.stream as usize)
                .copied()
                .flatten()
                .ok_or_else(|| format!("unbound stream {} for v{n}", a.stream))?;
            let (format, width) = a.layout()?;
            let end = u64::from(a.offset) + u64::from(width);
            if a.offset % 4 != 0
                || end > u64::from(stream.stride)
                || u64::from(self.vertex_count - 1) * u64::from(stream.stride) + end
                    > stream.bytes.len() as u64
            {
                return Err(format!(
                    "v{n} out of range or unaligned in stream {}",
                    a.stream
                ));
            }
            let binding = sm::FIRST_VERTEX_BUFFER + a.stream as usize;
            // Attribute and stream indices are checked against the D3D limit of 16.
            unsafe {
                let attr = vd.attributes().objectAtIndexedSubscript(n as usize);
                attr.setFormat(format);
                attr.setBufferIndex(binding);
                attr.setOffset(a.offset as usize);
                vd.layouts()
                    .objectAtIndexedSubscript(binding)
                    .setStride(stream.stride as usize);
            }
            key.u32(n.into())
                .u32(a.stream.into())
                .u32(a.offset)
                .u32(a.format.into())
                .u32(stream.stride);
        }
        Ok(vd)
    }
}

impl Raster {
    fn blend_state(&self, key: &mut KeyHasher, format: u32) -> Result<state::ColorBlend> {
        if self.write_mask > 15 {
            return Err("invalid D3DCOLORWRITEENABLE mask".into());
        }
        // X8 shares BGRA storage with A8. Keep the uploaded opaque alpha
        // intact for destination blending between primitives in this draw.
        let mask = match format {
            21 => self.write_mask,
            22 => self.write_mask & 7,
            _ => return Err(format!("unsupported render target D3DFORMAT {format}")),
        };
        let mut color = state::ColorBlend {
            write_mask: state::write_mask(mask),
            ..Default::default()
        };
        key.u32(mask.into()).u32(self.blend.is_some() as u32);
        if let Some(b) = self.blend {
            let mut channel = |[src, dst, op]: [u32; 3]| {
                key.u32(src).u32(dst).u32(op);
                // D3DBLEND 1..11 and D3DBLENDOP 1..5 share D3D12 numbering.
                let factor = |f| {
                    if (1..=11).contains(&f) {
                        state::blend_factor(f)
                    } else {
                        None
                    }
                };
                Ok::<_, String>((
                    factor(src).ok_or_else(|| format!("unsupported source blend {src}"))?,
                    factor(dst).ok_or_else(|| format!("unsupported destination blend {dst}"))?,
                    state::blend_op(op)
                        .ok_or_else(|| format!("unsupported blend operation {op}"))?,
                ))
            };
            color.enabled = true;
            (color.src_rgb, color.dst_rgb, color.op_rgb) = channel(b.rgb)?;
            (color.src_alpha, color.dst_alpha, color.op_alpha) = channel(b.alpha)?;
        }
        Ok(color)
    }
    fn regions(&self, target: &Target<'_>) -> Result<(MTLViewport, MTLScissorRect, MTLCullMode)> {
        let [x, y, w, h] = self.viewport;
        let [near, far] = self.depth_range;
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|r| r > target.width)
            || y.checked_add(h).is_none_or(|b| b > target.height)
            || !(0.0..=1.0).contains(&near)
            || !(near..=1.0).contains(&far)
        {
            return Err("viewport outside target or invalid depth range".into());
        }
        let [l, t, r, b] = self.scissor.unwrap_or([x, y, x + w, y + h]);
        if l >= r || t >= b || r > target.width || b > target.height {
            return Err("empty or out-of-range scissor".into());
        }
        // D3D samples at integer centers. Translating the viewport preserves
        // homogeneous clipping and maps those locations onto Metal's centers.
        let viewport = MTLViewport {
            originX: f64::from(x) + 0.5,
            originY: f64::from(y) + 0.5,
            width: w.into(),
            height: h.into(),
            znear: near.into(),
            zfar: far.into(),
        };
        let scissor = MTLScissorRect {
            x: l as usize,
            y: t as usize,
            width: (r - l) as usize,
            height: (b - t) as usize,
        };
        let cull = match self.cull {
            1 => MTLCullMode::None,
            2 => MTLCullMode::Front,
            3 => MTLCullMode::Back,
            n => return Err(format!("unknown D3DCULL {n}")),
        };
        Ok((viewport, scissor, cull))
    }
}

fn pipeline(
    vs: &Shader,
    ps: &Shader,
    geometry: &Geometry,
    raster: &Raster,
    format: u32,
) -> Result<Object<dyn MTLRenderPipelineState>> {
    sm::validate_link(vs.translation(), ps.translation())?;
    if ps.translation.outputs.len() != 1
        || ps.translation.outputs[0].semantic != Some(sm::Semantic::color(0))
    {
        return Err("native draw requires one color output and no shader depth".into());
    }
    // This namespace is disjoint from MSC recipes. Include both original
    // programs, emitted sources, ABI, fetch layout and every static PSO state.
    let mut key = KeyHasher::new("sm13-bgra8-single-sample");
    key.u128(vs.key).u128(ps.key);
    let layout = geometry.descriptor(vs.translation(), &mut key)?;
    let color = raster.blend_state(&mut key, format)?;
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&pipeline::function_descriptor(
        &vs.library,
        vs.translation.entry_point,
    )));
    desc.setFragmentFunctionDescriptor(Some(&pipeline::function_descriptor(
        &ps.library,
        ps.translation.entry_point,
    )));
    desc.setVertexDescriptor(Some(&layout));
    let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    ca.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    color.apply_to(&ca);
    unsafe { desc.setRasterSampleCount(1) };
    pipeline::pso_cache()?
        .render_pipeline(Some(key.finish()), &desc)
        .map_err(|e| format!("SM1–3 pipeline: {e}"))
}

/// Encode a single draw, waiting for command feedback before reading the shared
/// target. On failure the caller's surface remains byte-for-byte unchanged.
pub fn draw(
    vs: &Stage<'_>,
    ps: &Stage<'_>,
    geometry: &Geometry,
    raster: &Raster,
    target: Target<'_>,
) -> Result<()> {
    objc2::rc::autoreleasepool(|_| draw_inner(vs, ps, geometry, raster, target))
}

fn draw_inner(
    vs: &Stage<'_>,
    ps: &Stage<'_>,
    geometry: &Geometry,
    raster: &Raster,
    target: Target<'_>,
) -> Result<()> {
    // The caller may enter a strict replay scope after creating the stages.
    // Building the pair would otherwise compile a new, unsealed PSO.
    live_compilation()?;
    let d = gpu()?;
    let (viewport, scissor, cull) = raster.regions(&target)?;
    let pso = pipeline(vs.shader, ps.shader, geometry, raster, target.format)?;
    let mut upload = upload::Upload::new(d)?;
    let rt = upload.target(&target)?;
    let vertex = upload.table(vs, &geometry.streams)?;
    let pixel = upload.table(ps, &[])?;
    let indices = if let Some(ix) = &geometry.indices {
        let bytes: Vec<_> = ix.iter().flat_map(|x| x.to_le_bytes()).collect();
        Some((upload.buffer(&bytes)?, ix.len()))
    } else {
        None
    };
    upload.residency.commit();

    let queue = d.dev.newMTL4CommandQueue().ok_or("Metal 4 command queue")?;
    let alloc = d.dev.newCommandAllocator().ok_or("Metal 4 allocator")?;
    let cb = d.dev.newCommandBuffer().ok_or("Metal 4 command buffer")?;
    cb.beginCommandBufferWithAllocator(&alloc);
    cb.useResidencySet(&upload.residency);
    let pass = MTL4RenderPassDescriptor::new();
    let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(&rt));
    color.setLoadAction(MTLLoadAction::Load);
    color.setStoreAction(MTLStoreAction::Store);
    let enc = cb
        .renderCommandEncoderWithDescriptor(&pass)
        .ok_or("Metal 4 render encoder")?;
    enc.setRenderPipelineState(&pso);
    enc.setViewport(viewport);
    enc.setScissorRect(scissor);
    enc.setFrontFacingWinding(MTLWinding::Clockwise);
    enc.setCullMode(cull);
    enc.setArgumentTable_atStages(&vertex, MTLRenderStages::Vertex);
    enc.setArgumentTable_atStages(&pixel, MTLRenderStages::Fragment);
    let topology = if geometry.strip {
        MTLPrimitiveType::TriangleStrip
    } else {
        MTLPrimitiveType::Triangle
    };
    // All fetch ranges and indices were checked before allocating the tables.
    unsafe {
        if let Some((addr, count)) = indices {
            enc.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferLength(
                topology,
                count,
                MTLIndexType::UInt32,
                addr,
                count * 4,
            );
        } else {
            enc.drawPrimitives_vertexStart_vertexCount(topology, 0, geometry.vertex_count as usize);
        }
    }
    enc.endEncoding();
    cb.endCommandBuffer();

    let (tx, rx) = std::sync::mpsc::channel();
    let block = block2::RcBlock::new(
        move |feedback: NonNull<ProtocolObject<dyn MTL4CommitFeedback>>| {
            let error = unsafe { feedback.as_ref() }.error().map(|e| e.to_string());
            let _ = tx.send(error);
        },
    );
    let opts = MTL4CommitOptions::new();
    let mut ptr = NonNull::from(&*cb);
    unsafe {
        opts.addFeedbackHandler(&*block as *const _ as *mut _);
        queue.commit_count_options(NonNull::from(&mut ptr), 1, &opts);
    }
    // Do not drop residency, tables, library objects or uploads on an
    // arbitrary timeout while the GPU might still be using their addresses.
    if let Some(error) = rx.recv().map_err(|_| "missing Metal commit feedback")? {
        return Err(format!("SM1–3 GPU execution failed: {error}"));
    }
    // Upload::target checked the exact BGRA8 footprint before submission.
    unsafe {
        rt.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::from(&mut target.pixels[0]).cast(),
            target.width as usize * 4,
            upload::region(target.width, target.height),
            0,
        );
    }
    Ok(())
}
