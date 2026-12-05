//! Render the actual offline libraries. Submit the producer separately and
//! wait for completion before binding any stored view. Read every pixel,
//! including untouched guards around an offset viewport.

use super::*;
use crate::spirv_metal::extensions::attachments::{
    tests as authored, Numeric, Pass, PassView, Source,
};
use std::collections::BTreeMap;

const N: usize = 8;
const F: MTLPixelFormat = MTLPixelFormat::RGBA32Float;
const I: MTLPixelFormat = MTLPixelFormat::RGBA32Sint;
const U: MTLPixelFormat = MTLPixelFormat::RGBA32Uint;
const D: MTLPixelFormat = MTLPixelFormat::Depth32Float;

type Table = Retained<ProtocolObject<dyn MTL4ArgumentTable>>;
type Pixels = [[u32; 4]; N * N];

struct Harness {
    gpu: Gpu,
    controls: Library,
}

impl Harness {
    fn new() -> Self {
        let gpu = Gpu::new();
        let source = include_str!("attachments/controls.metal");
        let controls = gpu.load(gpu.tools.key(source), &gpu.tools.compile(source).unwrap());
        Self { gpu, controls }
    }

    fn image(
        &self,
        format: MTLPixelFormat,
        samples: usize,
        layers: usize,
        shared: bool,
    ) -> Texture {
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, N, N, false,
            )
        };
        desc.setTextureType(match (samples > 1, layers > 1) {
            (false, false) => MTLTextureType::Type2D,
            (false, true) => MTLTextureType::Type2DArray,
            (true, false) => MTLTextureType::Type2DMultisample,
            (true, true) => MTLTextureType::Type2DMultisampleArray,
        });
        unsafe {
            desc.setSampleCount(samples);
            desc.setArrayLength(layers);
        }
        desc.setStorageMode(if shared {
            MTLStorageMode::Shared
        } else {
            MTLStorageMode::Private
        });
        desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        self.gpu
            .device
            .newTextureWithDescriptor(&desc)
            .expect("attachment texture")
    }

    fn draw(&self, draw: Draw<'_>) {
        let Draw {
            vertex,
            fragment: (library, name),
            colors,
            depth,
            layers,
            samples,
            instances,
            clipped,
            table,
            buffers,
            textures,
        } = draw;
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&function(&self.controls, vertex)));
        desc.setFragmentFunctionDescriptor(Some(&function(library, name)));
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
        unsafe {
            desc.setRasterSampleCount(samples);
        }
        let pass = MTL4RenderPassDescriptor::new();
        if layers > 1 {
            pass.setRenderTargetArrayLength(layers);
        }
        let mut resident = textures.to_vec();
        for &(slot, texture, load) in colors {
            let format = unsafe { desc.colorAttachments().objectAtIndexedSubscript(slot) };
            format.setPixelFormat(texture.pixelFormat());
            if slot != 0 {
                format.setWriteMask(MTLColorWriteMask::empty());
            }
            let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(slot) };
            attachment.setTexture(Some(texture));
            attachment.setLoadAction(if load {
                MTLLoadAction::Load
            } else {
                MTLLoadAction::Clear
            });
            attachment.setClearColor(MTLClearColor {
                red: 0.,
                green: 0.,
                blue: 0.,
                alpha: 0.,
            });
            attachment.setStoreAction(MTLStoreAction::Store);
            resident.push(texture);
        }
        let depth_state = depth.map(|texture| {
            let attachment = pass.depthAttachment();
            attachment.setTexture(Some(texture));
            attachment.setLoadAction(MTLLoadAction::Clear);
            attachment.setStoreAction(MTLStoreAction::Store);
            resident.push(texture);
            let d = MTLDepthStencilDescriptor::new();
            d.setDepthWriteEnabled(true);
            d.setDepthCompareFunction(MTLCompareFunction::Always);
            self.gpu
                .device
                .newDepthStencilStateWithDescriptor(&d)
                .unwrap()
        });
        let pipeline = self.gpu.pipelines.render_pipeline(None, &desc).unwrap();
        assert_eq!(
            unsafe { pipeline.shaderValidation() },
            MTLShaderValidation::Enabled
        );
        self.gpu.run(buffers, &resident, |cb| {
            let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
            enc.setRenderPipelineState(&pipeline);
            if let Some(d) = &depth_state {
                enc.setDepthStencilState(Some(d));
            }
            if let Some(t) = table {
                enc.setArgumentTable_atStages(t, MTLRenderStages::Fragment);
            }
            let (x, y, width, height) = if clipped { (2, 1, 4, 6) } else { (0, 0, N, N) };
            enc.setViewport(MTLViewport {
                originX: x as f64,
                originY: y as f64,
                width: width as f64,
                height: height as f64,
                znear: 0.,
                zfar: 1.,
            });
            enc.setScissorRect(MTLScissorRect {
                x,
                y,
                width,
                height,
            });
            unsafe {
                enc.drawPrimitives_vertexStart_vertexCount_instanceCount(
                    MTLPrimitiveType::Triangle,
                    0,
                    3,
                    instances,
                );
            }
            enc.endEncoding();
        });
    }

    fn seed(&self, format: MTLPixelFormat, samples: usize, layers: usize) -> Texture {
        let tex = self.image(format, samples, layers, false);
        let name = match format {
            F => "seed_float",
            I => "seed_int",
            U => "seed_uint",
            D => "seed_depth",
            _ => unreachable!(),
        };
        let colors = [(0, &tex, false)];
        self.draw(Draw {
            vertex: "layered",
            fragment: (&self.controls, name),
            colors: if format == D { &[] } else { &colors },
            depth: (format == D).then_some(&tex),
            layers,
            samples,
            instances: layers,
            clipped: false,
            table: None,
            buffers: &[],
            textures: &[],
        });
        tex
    }

    // Re-open the disk namespace for every library, execute the cache-only
    // hit and check that the neighboring key misses without compiling.
    fn library(&self, t: &ShaderTranslation) -> (Library, String) {
        let config = CacheConfig {
            disk_dir: Some(self.gpu.files.0.join("cache")),
            ..CacheConfig::memory_only()
        };
        let cache = ShaderCache::new(config.clone(), "attachments");
        let produced = t.compile_cached(&cache, &self.gpu.tools).unwrap();
        let fresh = ShaderCache::new(config, "attachments");
        let hit = load_cached(&fresh, produced.key).unwrap();
        assert_eq!(hit.reflection, produced.reflection);
        assert_eq!(hit.metallib, produced.metallib);
        assert!(load_cached(&fresh, produced.key ^ 1).is_err());
        assert_eq!(fresh.stats().disk_hits, 1);
        assert_eq!(fresh.stats().compiles, 0);
        (
            self.gpu.load(hit.key, &hit.metallib),
            hit.function_name.clone(),
        )
    }
}

struct Draw<'a> {
    vertex: &'a str,
    fragment: (&'a Library, &'a str),
    colors: &'a [(usize, &'a Texture, bool)],
    depth: Option<&'a Texture>,
    layers: usize,
    samples: usize,
    instances: usize,
    clipped: bool,
    table: Option<&'a Table>,
    buffers: &'a [&'a Buffer],
    textures: &'a [&'a Texture],
}

fn read(tex: &Texture, layer: usize) -> Pixels {
    assert_eq!(tex.storageMode(), MTLStorageMode::Shared);
    assert!(matches!(tex.pixelFormat(), F | I | U));
    let mut words = [[0; 4]; N * N];
    // The completed render wrote a single-sample, four-word format.
    unsafe {
        tex.getBytes_bytesPerRow_bytesPerImage_fromRegion_mipmapLevel_slice(
            NonNull::from(&mut words).cast(),
            N * 16,
            N * N * 16,
            square(N),
            0,
            layer,
        );
    }
    words
}

fn inside(x: usize, y: usize) -> bool {
    (2..6).contains(&x) && (1..7).contains(&y)
}

fn view(tex: &Texture, index: Option<u32>, source: Source, writable: bool) -> PassView {
    let numeric = match tex.pixelFormat() {
        F | D => Numeric::Float,
        I => Numeric::Sint,
        U => Numeric::Uint,
        _ => unreachable!(),
    };
    assert_eq!(tex.pixelFormat() == D, source == Source::StoredDepth);
    PassView {
        input_attachment_index: index,
        source,
        numeric,
        samples: tex.sampleCount() as u32,
        layers: tex.arrayLength() as u32,
        overlaps_writes: writable,
    }
}

#[test]
#[ignore = "requires a physical Metal 4 GPU, offline tools and spirv-val"]
fn stored_and_tile_readbacks() {
    let h = Harness::new();
    for (format, samples, layers, source, indexed) in [
        (F, 1, 1, Source::StoredColor, true),
        (F, 1, 1, Source::FramebufferColor(3), true),
        (D, 1, 1, Source::StoredDepth, false),
        (I, 1, 1, Source::StoredColor, true),
        (U, 1, 1, Source::StoredColor, true),
        (F, 4, 1, Source::StoredColor, true),
        (U, 4, 1, Source::StoredColor, true),
        (D, 4, 1, Source::StoredDepth, true),
        (F, 1, 2, Source::StoredColor, true),
        (D, 1, 2, Source::StoredDepth, true),
        (F, 4, 2, Source::StoredColor, true),
    ] {
        eprintln!("input {format:?} samples={samples} layers={layers} {source:?}");
        let tex = h.seed(format, samples, layers);
        let input = view(&tex, indexed.then_some(5), source, false);
        let spv = bytes(&authored::fixture(input.numeric, samples > 1, indexed));
        authored::validator(&spv);
        let opts = authored::options(source, layers > 1);
        let t = translate(ShaderSource::Spirv(&spv), &opts, h.gpu.tools.msl_options()).unwrap();
        let req = authored::requirements(&t);
        req.check_pass(&Pass {
            layers: layers as u32,
            ordinary_pixel_coordinates: true,
            views: BTreeMap::from([(authored::KEY, input)]),
        })
        .unwrap();
        let (lib, name) = h.library(&t);
        let dst = h.image(if format == D { F } else { format }, 1, layers, true);
        let mut colors = vec![(0, &dst, false)];
        let mut textures = Vec::new();
        let table = h.gpu.table();
        match req.inputs[0].source {
            Source::FramebufferColor(slot) => colors.push((slot.into(), &tex, true)),
            _ => {
                let slot = req.inputs[0].texture_slot.unwrap();
                unsafe {
                    table.setTexture_atIndex(tex.gpuResourceID(), slot.into());
                }
                textures.push(&tex);
            }
        }
        h.draw(Draw {
            vertex: if layers > 1 { "layered" } else { "plain" },
            fragment: (&lib, &name),
            colors: &colors,
            depth: None,
            layers,
            samples: 1,
            instances: layers,
            clipped: true,
            table: Some(&table),
            buffers: &[],
            textures: &textures,
        });
        for layer in 0..layers {
            for (i, actual) in read(&dst, layer).into_iter().enumerate() {
                let (x, y) = (i % N, i / N);
                let n = (1 + x + 8 * y + 64 * (x % samples) + 256 * layer) as u32;
                let expected = if !inside(x, y) {
                    [0; 4]
                } else {
                    match format {
                        F => [n as f32, -(n as f32), (n + 1) as f32, 1.].map(f32::to_bits),
                        I => [-(n as i32), n as i32, -3 * (n as i32), 7].map(|v| v as u32),
                        U => [n, n + 1, n + 2, 0xf0000000 + n],
                        D => [n as f32 / 512., 0., 0., 1.].map(f32::to_bits),
                        _ => unreachable!(),
                    }
                };
                assert_eq!(actual, expected, "pixel ({x},{y}) layer {layer}");
            }
        }
    }
}
