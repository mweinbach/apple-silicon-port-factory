use super::*;

mod scalar;

const COVER: [[f32; 3]; 3] = [[-16., -16., 0.], [32., -16., 0.], [-16., 32., 0.]];
const CLEAR: [f32; 4] = [0.125, 0.25, 0.375, 0.5];

impl Gpu {
    fn pipeline(&self, vs: &Stage, fs: &Stage, attributes: bool) -> RenderPipeline {
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&vs.function));
        desc.setFragmentFunctionDescriptor(Some(&fs.function));
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
        let options = MTL4PipelineOptions::new();
        options.setShaderValidation(MTLShaderValidation::Enabled);
        desc.setOptions(Some(&options));
        unsafe {
            desc.setRasterSampleCount(1);
            desc.colorAttachments()
                .objectAtIndexedSubscript(0)
                .setPixelFormat(MTLPixelFormat::RGBA32Float);
        }
        if attributes {
            let vd = MTLVertexDescriptor::new();
            unsafe {
                for i in 0..2 {
                    let attr = vd.attributes().objectAtIndexedSubscript(i);
                    attr.setFormat(MTLVertexFormat::Float3);
                    attr.setOffset(i * 12);
                    attr.setBufferIndex(28);
                }
                vd.layouts().objectAtIndexedSubscript(28).setStride(24);
            }
            desc.setVertexDescriptor(Some(&vd));
        }
        let pso = self.pipelines.render_pipeline(None, &desc).unwrap();
        assert_eq!(
            unsafe { pso.shaderValidation() },
            MTLShaderValidation::Enabled
        );
        pso
    }

    fn texture(&self, width: usize, height: usize, usage: MTLTextureUsage) -> Texture {
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA32Float,
                width,
                height,
                false,
            )
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(usage);
        let texture = self.device.newTextureWithDescriptor(&desc).unwrap();
        self.keep(ProtocolObject::from_ref(&*texture));
        texture
    }

    fn draw(&self, pipeline: &RenderPipeline, vertex: &Table, fragment: &Table) -> [f32; 4] {
        self.draw_pixels::<1>(pipeline, vertex, fragment)[0]
    }

    fn draw_pixels<const WIDTH: usize>(
        &self,
        pipeline: &RenderPipeline,
        vertex: &Table,
        fragment: &Table,
    ) -> [[f32; 4]; WIDTH] {
        let dst = self.texture(WIDTH, 1, MTLTextureUsage::RenderTarget);
        self.submit(|cb| {
            let pass = MTL4RenderPassDescriptor::new();
            let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
            color.setTexture(Some(&dst));
            color.setLoadAction(MTLLoadAction::Clear);
            color.setClearColor(MTLClearColor {
                red: CLEAR[0].into(),
                green: CLEAR[1].into(),
                blue: CLEAR[2].into(),
                alpha: CLEAR[3].into(),
            });
            color.setStoreAction(MTLStoreAction::Store);
            let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
            enc.setRenderPipelineState(pipeline);
            enc.setArgumentTable_atStages(vertex, MTLRenderStages::Vertex);
            enc.setArgumentTable_atStages(fragment, MTLRenderStages::Fragment);
            enc.setViewport(MTLViewport {
                originX: 0.,
                originY: 0.,
                width: WIDTH as f64,
                height: 1.,
                znear: 0.,
                zfar: 1.,
            });
            enc.setScissorRect(MTLScissorRect {
                x: 0,
                y: 0,
                width: WIDTH,
                height: 1,
            });
            unsafe {
                enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
            }
            enc.endEncoding();
        });
        let mut pixels = [[f32::NAN; 4]; WIDTH];
        unsafe {
            dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::from(&mut pixels).cast(),
                16 * WIDTH,
                row(WIDTH),
                0,
            );
        }
        pixels
    }
}

fn row(width: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height: 1,
            depth: 1,
        },
    }
}

fn check(label: &str, got: [f32; 4], expected: [f32; 4]) {
    eprintln!("{label} pixel={got:?} expected={expected:?}");
    for (g, e) in got.into_iter().zip(expected) {
        assert!((g - e).abs() < 0.00005, "{label}: {g} vs {e}");
    }
}

fn identity_pair() -> [f32; 40] {
    let mut data = [0.; 40];
    for i in 0..4 {
        data[5 * i] = 1.;
        data[16 + 5 * i] = 1.;
    }
    data
}

// At the center pixel with +Z normal, all nine AO rays see a covering
// triangle one unit away along Z. The two angular loops repeat each cosine
// three times. Evaluate the expected attenuation independently on the CPU.
fn near_shadow() -> f32 {
    let mut weighted = 0.;
    let mut sum = 0.;
    for k in 1..=3 {
        let z = (std::f64::consts::PI * (k as f64 / 5. - 0.5)).cos();
        let weight = 0.2 + 0.8 * z * z;
        weighted += weight / z;
        sum += weight;
    }
    (0.2 * (weighted / (2. * sum)).powi(2)) as f32
}

#[test]
#[ignore = "requires tagged Vulkan-Samples shaders, spirv-val, Apple tools and a ray-tracing GPU"]
fn original_shadow_pairs() {
    const LANGS: [&str; 3] = ["glsl", "hlsl", "slang"];
    round_trip(
        |b| {
            for lang in LANGS {
                for ext in ["vert", "frag"] {
                    let mut opts = ShaderOptions::default();
                    // Test non-default Metal slots with the original interfaces.
                    opts.bindings.slots.insert((0, 1), MetalSlot::Buffer(5));
                    if ext == "frag" {
                        opts.bindings.slots.insert((0, 0), MetalSlot::Buffer(11));
                    }
                    b.spv(
                        &format!("{lang}.{ext}"),
                        &samples().join(format!("ray_queries/{lang}/ray_shadow.{ext}.spv")),
                        false,
                        opts,
                    );
                }
            }
        },
        |gpu, stages| {
            let opaque = gpu.triangles(&[&COVER], true);
            let transparent = gpu.triangles(&[&COVER], false);
            let mut miss = instance(opaque, 1.);
            miss.transform[0][3] = 128.;
            let cases = [
                ("miss", gpu.scene(&[miss]), 1.),
                ("unconfirmed", gpu.scene(&[instance(transparent, 1.)]), 1.),
                ("shadow only", gpu.scene(&[instance(opaque, 4.)]), 0.2),
                (
                    "shadow and AO",
                    gpu.scene(&[instance(opaque, 1.)]),
                    near_shadow(),
                ),
            ];
            let vertices = gpu.buffer(
                &[
                    -1., -1., 0., 0., 0., 1., 3., -1., 0., 0., 0., 1., -1., 3., 0., 0., 0., 1.,
                ]
                .map(f32::to_bits),
            );
            let mut params = identity_pair();
            params[38] = 5.; // Light at (0,0,5).
            let uniform = gpu.buffer(&params.map(f32::to_bits));
            for lang in LANGS {
                let vs = &stages[&format!("{lang}.vert")];
                let fs = &stages[&format!("{lang}.frag")];
                assert!(vs.reflection["requirements"].is_null());
                let r = fs.contract();
                assert_eq!(
                    r.descriptors,
                    [Descriptor {
                        set: 0,
                        binding: 0,
                        buffer: 11
                    }]
                );
                assert!(r.ray_tracing_from_render && !r.device_addresses && !r.reads_sbt_offset);
                let pso = gpu.pipeline(vs, fs, true);
                let (vt, ft) = (gpu.table(), gpu.table());
                bind(&vt, 28, &vertices);
                bind(&vt, vs.slot(0, 1), &uniform);
                bind(&ft, fs.slot(0, 1), &uniform);
                for (label, scene, color) in &cases {
                    bind(&ft, fs.slot(0, 0), scene);
                    check(
                        &format!("{lang} {label}"),
                        gpu.draw(&pso, &vt, &ft),
                        [*color, *color, *color, 1.],
                    );
                }
            }
        },
    );
}

#[test]
#[ignore = "requires DXC, spirv-val, Apple tools and a ray-tracing GPU"]
fn authored_vertex() {
    round_trip(
        |b| {
            b.dxc("vs", "vs_6_5", "vertexQuery", ShaderOptions::default());
            b.add("fs",ShaderSource::Wgsl("@fragment fn fs(@location(0) c: vec4<f32>) -> @location(0) vec4<f32> { return c; }"),ShaderOptions::default());
        },
        |gpu, stages| {
            let vs = &stages["vs"];
            assert!(vs.contract().ray_tracing_from_render);
            let pso = gpu.pipeline(vs, &stages["fs"], false);
            let blas = gpu.triangles(&[&COVER], false);
            let (vt, ft) = (gpu.table(), gpu.table());
            for (z, expected) in [(2., [1., 2., 17., 1.]), (12., [0., 0., 0., 1.])] {
                bind(&vt, vs.slot(2, 3), &gpu.scene(&[instance(blas, z)]));
                check("authored vertex", gpu.draw(&pso, &vt, &ft), expected);
            }
        },
    );
}
