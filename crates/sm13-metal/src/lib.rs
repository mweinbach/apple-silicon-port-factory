//! Synchronous Metal 4 draws for the CPU-backed Direct3D 8/9 surfaces.
//!
//! The COM layers snapshot only the addressed ranges, under their device lock.
//! Every call uploads current data and preserves the previous target contents.
//! Readback follows successful command completion, so LockRect and subsequent
//! draws observe the same storage even when the render target is a texture.
#![cfg(any(target_os = "macos", target_os = "ios"))]

pub use dxil_metal::pso_manifest::sm13::Blend;
use dxil_metal::{
    hash::{hash128, KeyHasher},
    native_sm13 as sm,
    pso_manifest::{
        sm13::{attribute_size, StageRequest, VertexFetch},
        Sm13Recipe,
    },
    ShaderPipeline, ShaderStage,
};
use metal_core::{device, m41, pipeline, Device};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::ptr::NonNull;

mod portable;
pub use portable::{link_prepared, register_pso_hooks};
#[cfg(test)]
mod tests;
mod upload;

type Result<T> = std::result::Result<T, String>;
type Object<T> = Retained<ProtocolObject<T>>;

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
    request: StageRequest,
    origin: portable::Origin,
}

impl Shader {
    pub fn compile(bytes: &[u8], expected: ShaderStage, optimize: bool) -> Result<Self> {
        register_pso_hooks();
        if ShaderPipeline::sm13_requires_cache() {
            let artifact = ShaderPipeline::load_sm13(bytes, expected, optimize)
                .map_err(|e| format!("SM1–3 cache-only or archive-only load: {e}"))?;
            return Self::from_artifact(&artifact);
        }
        let raw_hash = hash128(bytes);
        let capturing = dxil_metal::manifest::ManifestWriter::global().is_some();
        type LiveCacheKey = (u128, u32, bool);
        struct LiveEntry {
            translation: sm::Translation,
            library: Object<dyn MTLLibrary>,
            key: u128,
        }
        unsafe impl Send for LiveEntry {}
        unsafe impl Sync for LiveEntry {}
        static LIVE_CACHE: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashMap<LiveCacheKey, LiveEntry>>,
        > = std::sync::OnceLock::new();
        let ckey = (raw_hash, expected.to_raw(), optimize);
        if !capturing {
            if let Some(hit) = LIVE_CACHE.get().and_then(|m| {
                let g = m.lock().unwrap();
                g.get(&ckey).map(|e| (e.translation.clone(), e.library.clone(), e.key))
            }) {
                return Ok(Self {
                    translation: hit.0,
                    library: hit.1,
                    key: hit.2,
                    request: StageRequest {
                        hash: raw_hash,
                        optimize,
                    },
                    origin: portable::Origin::Live(bytes.into()),
                });
            }
        }
        let t = sm::translate_with_options(bytes, optimize).map_err(|e| e.to_string())?;
        if t.version.stage != expected {
            return Err(format!("expected {expected:?}, got {}", t.version));
        }
        let library = m41::library_from_source(&gpu()?.dev, &t.msl, |opts| {
            opts.setMathMode(MTLMathMode::Safe);
            opts.setMathFloatingPointFunctions(MTLMathFloatingPointFunctions::Precise);
        })
        .map_err(|e| format!("{} MSL compilation: {e}", t.version))?;
        if let Some(writer) = dxil_metal::manifest::ManifestWriter::global() {
            if let Err(e) = writer.record_sm13(bytes, expected, optimize) {
                log::warn!(target: "d3d", "SM1–3 stage capture failed: {e}");
            }
        }
        let key = KeyHasher::new("port-factory/sm13-live/v1")
            .u128(t.stage_key(bytes))
            .finish();
        if !capturing {
            let mut g = LIVE_CACHE
                .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
                .lock()
                .unwrap();
            if g.len() < 256 {
                g.entry(ckey).or_insert_with(|| LiveEntry {
                    translation: t.clone(),
                    library: library.clone(),
                    key,
                });
            }
        }
        Ok(Self {
            translation: t,
            library,
            key,
            request: StageRequest {
                hash: raw_hash,
                optimize,
            },
            origin: portable::Origin::Live(bytes.into()),
        })
    }
    /// The same bindings and linkage on both paths. Precompiled stages carry no MSL.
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
    pub fn size(self) -> Result<u32> {
        attribute_size(self.format)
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
    fn fetch(&self, vs: &sm::Translation) -> Result<Vec<VertexFetch>> {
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
        let mut fetch = Vec::with_capacity(vs.inputs.len());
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
            let width = a.size()?;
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
            fetch.push(VertexFetch {
                register: n,
                stream: a.stream,
                offset: a.offset,
                format: a.format,
                stride: stream.stride,
            });
        }
        Ok(fetch)
    }
}

impl Raster {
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
    let d = gpu()?;
    let (viewport, scissor, cull) = raster.regions(&target)?;
    let recipe = Sm13Recipe {
        vs: vs.shader.request,
        ps: ps.shader.request,
        attributes: geometry.fetch(vs.shader.translation())?,
        target_format: target.format,
        write_mask: raster.write_mask,
        blend: raster.blend,
    };
    let pso = portable::draw_pipeline(vs.shader, ps.shader, recipe)?;
    let mut upload = upload::Upload::acquire(d)?;
    let rt = upload.target(&target)?;
    let vertex = upload.table(0, vs, &geometry.streams)?;
    let pixel = upload.table(1, ps, &[])?;
    let indices = if let Some(ix) = &geometry.indices {
        // Apple Silicon targets are little-endian and all bytes of `u32` are initialized.
        let bytes = unsafe {
            std::slice::from_raw_parts(ix.as_ptr().cast::<u8>(), std::mem::size_of_val(ix.as_slice()))
        };
        Some((upload.buffer(bytes)?, ix.len()))
    } else {
        None
    };
    d.run_sync_resident("SM1–3", |cb| {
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
                enc.drawPrimitives_vertexStart_vertexCount(
                    topology,
                    0,
                    geometry.vertex_count as usize,
                );
            }
        }
        enc.endEncoding();
        Ok(())
    })?;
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
