//! Test-only fragment observes a selected real varying or raster depth,
//! reciprocal W and face. It lives in its own offline library. Never change
//! the translated stages to observe their values.
use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_foundation::NSString;
use std::ptr::NonNull;
use tess::{Argument, Interface, PatchBuffers, ResourceKind as Kind, Semantic};

#[path = "fragment.rs"]
mod fragment;

type Device = Obj<dyn MTLDevice>;
type Library = Retained<Obj<dyn MTLLibrary>>;
type Buffer = Retained<Obj<dyn MTLBuffer>>;
type Texture = Retained<Obj<dyn MTLTexture>>;
pub type V = [f32; 4];
const N: usize = 64;
const CLEAR: f32 = -99.0;

pub fn observer(abi: &Interface) -> String {
    let mut fields = String::new();
    let mut cases = String::new();
    for f in &abi.evaluation.as_ref().unwrap().outputs {
        if let Semantic::Location(l) = f.semantic {
            let (ty, pad) = match f.components {
                1 => ("float", ",0,0,0"),
                2 => ("float2", ",0,0"),
                3 => ("float3", ",0"),
                4 => ("float4", ""),
                _ => unreachable!(),
            };
            fields += &format!("{ty} v{l} [[user(loc{l})]];\n");
            cases += &format!("if (channel=={}u) return float4(input.v{l}{pad});\n", l + 1);
        }
    }
    let (decl, arg) = if fields.is_empty() {
        (String::new(), "")
    } else {
        (
            format!("struct In {{ {fields} }};"),
            "In input [[stage_in]],",
        )
    };
    format!("#include <metal_stdlib>\n{decl}\nfragment float4 observe({arg} float4 p [[position]], bool front [[front_facing]], constant uint& channel [[buffer(0)]]) {{\n{cases}return float4(p.z,p.w,front?1.0f:-1.0f,1.0f);\n}}")
}

fn load(device: &Device, dir: &Path) -> (Interface, Library) {
    let meta: Value = serde_json::from_slice(&fs::read(dir.join("stage.json")).unwrap()).unwrap();
    let bytes = fs::read(dir.join("stage.metallib"))
        .unwrap_or_else(|e| panic!("missing offline stage library in {}: {e}", dir.display()));
    assert_eq!(digest(&bytes), meta["library"]);
    let functions: Vec<Function> = serde_json::from_value(meta["functions"].clone()).unwrap();
    let library = program::load_library(device, &bytes).unwrap();
    let interface = &meta["interface"];
    tess::link(device, &library, &functions, interface).unwrap();
    assert!(tess::link(device, &library, &functions[1..], interface).is_err());
    let mut stale = interface.clone();
    let stage = if stale["control"].is_null() {
        "evaluation"
    } else {
        "control"
    };
    stale[stage]["entry"] = json!("stale");
    assert!(tess::link(device, &library, &functions, &stale).is_err());
    (Interface::parse(interface).unwrap(), library)
}

fn function(lib: &Library, name: &str) -> Retained<MTL4LibraryFunctionDescriptor> {
    let f = MTL4LibraryFunctionDescriptor::new();
    f.setLibrary(Some(lib));
    f.setName(Some(&NSString::from_str(name)));
    f
}

pub struct Pipeline<'a> {
    device: &'a Device,
    pub abi: Interface,
    control: Retained<Obj<dyn MTLComputePipelineState>>,
    evaluation: Retained<Obj<dyn MTLRenderPipelineState>>,
    channel: Retained<Obj<dyn MTL4ArgumentTable>>,
    fragment: Option<fragment::Fragment>,
}

pub struct Input {
    pub count: u32,
    pub points: u32,
    pub vertices: Vec<V>,
    pub uniform0: Vec<f32>,
    pub uniform1: Vec<f32>,
    pub push: Vec<f32>,
}

pub struct Output {
    pub raw: Vec<V>,
    pub factors: Vec<f32>,
    pixels: Vec<Vec<V>>,
}
impl Output {
    pub fn pixel(&self, channel: usize, x: usize, y: usize) -> V {
        self.pixels[channel][y * N + x]
    }
    pub fn covered(&self) -> usize {
        self.pixels[0].iter().filter(|p| p[0] != CLEAR).count()
    }
}

fn buffer<T: Copy>(device: &Device, data: &[T]) -> Buffer {
    let n = std::mem::size_of_val(data);
    assert!(n > 0);
    let b = device
        .newBufferWithLength_options(n, MTLResourceOptions::StorageModeShared)
        .unwrap();
    // Fresh shared allocation of this exact size. No command has used it.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), b.contents().as_ptr().cast(), n);
    }
    b
}

fn region(n: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: n,
            height: n,
            depth: 1,
        },
    }
}
fn texture(device: &Device, n: usize, usage: MTLTextureUsage) -> Texture {
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA32Float,
            n,
            n,
            false,
        )
    };
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(usage);
    device.newTextureWithDescriptor(&desc).unwrap()
}

struct Resources {
    image: Texture,
    sampler: Retained<MTLSamplerDescriptor>,
    buffers: Vec<(bool, usize, Buffer)>,
}
impl Resources {
    fn resolve(&self, model: Model, r: &tess::Resource) -> Option<Argument<'_>> {
        Some(match r.kind {
            Kind::Uniform | Kind::Push => {
                let (_, _, b) = self.buffers.iter().find(|(c, i, _)| {
                    *c == (model == Model::TessellationControl) && *i == r.slot as usize
                })?;
                Argument::Buffer(b)
            }
            Kind::Texture2d => Argument::Texture(&self.image),
            Kind::Sampler => Argument::Sampler(&self.sampler),
            Kind::Storage | Kind::StorageImage2d => return None,
        })
    }

    fn new(device: &Device, abi: &Interface, input: &Input) -> Self {
        let image = texture(device, 2, MTLTextureUsage::ShaderRead);
        let heights: [V; 4] = [
            [0.25, 0., 0., 1.],
            [0.75, 0., 0., 1.],
            [0.25, 0., 0., 1.],
            [0.75, 0., 0., 1.],
        ];
        // Two complete rows of RGBA32Float pixels in a fresh shared texture.
        unsafe {
            image.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(2),
                0,
                NonNull::from(&heights).cast(),
                32,
            );
        }
        let s = MTLSamplerDescriptor::new();
        s.setMinFilter(MTLSamplerMinMagFilter::Linear);
        s.setMagFilter(MTLSamplerMinMagFilter::Linear);
        let sampler = s;
        let mut buffers = vec![];
        for (control, stage) in [
            (true, abi.control.as_ref().unwrap()),
            (false, abi.evaluation.as_ref().unwrap()),
        ] {
            for r in &stage.resources {
                let data = match (r.kind, r.descriptor) {
                    (Kind::Uniform, Some([0, 0])) => &input.uniform0,
                    (Kind::Uniform, Some([0, 1])) => &input.uniform1,
                    (Kind::Push, None) => &input.push,
                    (Kind::Texture2d | Kind::Sampler, Some([0, 1])) if r.combined => continue,
                    _ => panic!("unexpected resource {r:?}"),
                };
                assert!(data.len() * 4 >= r.bytes as usize);
                buffers.push((control, r.slot as usize, buffer(device, data)));
            }
        }
        Self {
            image,
            sampler,
            buffers,
        }
    }
}

impl<'a> Pipeline<'a> {
    pub fn load(device: &'a Device, name: &str, separate: bool) -> Self {
        // Replay is relocatable. It reads only the export tree under cwd.
        let dir = Path::new("libraries").join(name);
        let (abi, c, e) = if separate {
            let (a, c) = load(device, &dir.join("control"));
            let (b, e) = load(device, &dir.join("evaluation"));
            assert!(a.draw(1, 3).is_err() && b.draw(1, 3).is_err());
            (Interface::pair(&a, &b).unwrap(), c, e)
        } else {
            let (a, lib) = load(device, &dir.join("pair"));
            (a, lib.clone(), lib)
        };
        let bytes = fs::read(dir.join("observer.metallib")).unwrap();
        assert_eq!(
            digest(&bytes),
            fs::read_to_string(dir.join("observer.sha256")).unwrap()
        );
        let observer = program::load_library(device, &bytes).unwrap();
        let functions = abi.functions();
        assert!(tess::link(
            device,
            &observer,
            &functions,
            &serde_json::to_value(&abi).unwrap()
        )
        .is_err());
        let compiler = device
            .newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new())
            .unwrap();
        let desc = MTL4ComputePipelineDescriptor::new();
        desc.setComputeFunctionDescriptor(Some(&function(&c, &functions[0].name)));
        let control = compiler
            .newComputePipelineStateWithDescriptor_compilerTaskOptions_error(&desc, None)
            .unwrap();
        let desc = MTL4MeshRenderPipelineDescriptor::new();
        tess::configure_mesh(&desc, &e, abi.evaluation.as_ref().unwrap());
        desc.setFragmentFunctionDescriptor(Some(&function(&observer, "observe")));
        unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) }
            .setPixelFormat(MTLPixelFormat::RGBA32Float);
        let evaluation = compiler
            .newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(&desc, None)
            .unwrap();
        let fragment =
            (name == TERRAIN).then(|| fragment::Fragment::load(device, &compiler, &dir, &desc));
        let channel = metal4::table(device, 1, 0, 0).unwrap();
        Self {
            device,
            abi,
            control,
            evaluation,
            channel,
            fragment,
        }
    }

    pub fn run(&self, input: Input) -> Output {
        let d = self.device;
        let plan = self.abi.draw(input.count, input.points).unwrap();
        assert_eq!(input.vertices.len() * 16, plan.vertex_bytes);
        let resources = Resources::new(d, &self.abi, &input);
        let vertices = buffer(d, &input.vertices);
        let patches = buffer(d, &vec![[CLEAR; 4]; plan.patch_bytes / 16]);
        let factors = buffer(d, &vec![0xffffu16; plan.factor_bytes / 2]);
        let buffers = PatchBuffers {
            vertices: &vertices,
            patches: &patches,
            factors: &factors,
        };
        let bind = |b| {
            self.abi.bind(d, input.count, input.points, b, |m, r| {
                resources.resolve(m, r)
            })
        };
        let short = buffer(d, &[1u32]);
        assert!(bind(PatchBuffers {
            vertices: &short,
            ..buffers
        })
        .is_err());
        assert!(bind(PatchBuffers {
            factors: &patches,
            ..buffers
        })
        .is_err());
        if !self.abi.control.as_ref().unwrap().resources.is_empty() {
            assert!(self
                .abi
                .bind(d, input.count, input.points, buffers, |_, _| None)
                .is_err());
            assert!(self
                .abi
                .bind(d, input.count, input.points, buffers, |_, _| Some(
                    Argument::Buffer(&short)
                ))
                .is_err());
        }
        if self
            .abi
            .control
            .as_ref()
            .unwrap()
            .resources
            .iter()
            .any(|r| r.kind == Kind::Texture2d)
        {
            let bad = texture(d, 2, MTLTextureUsage::RenderTarget);
            assert!(self
                .abi
                .bind(d, input.count, input.points, buffers, |m, r| {
                    if r.kind == Kind::Texture2d {
                        Some(Argument::Texture(&bad))
                    } else {
                        resources.resolve(m, r)
                    }
                })
                .is_err());
            let bad = MTLSamplerDescriptor::new();
            bad.setNormalizedCoordinates(false);
            assert!(self
                .abi
                .bind(d, input.count, input.points, buffers, |m, r| {
                    if r.kind == Kind::Sampler {
                        Some(Argument::Sampler(&bad))
                    } else {
                        resources.resolve(m, r)
                    }
                })
                .is_err());
        }
        let bound = bind(buffers).unwrap();
        let eval = self.abi.evaluation.as_ref().unwrap();
        let channels = eval
            .outputs
            .iter()
            .filter_map(|f| match f.semantic {
                Semantic::Location(n) => Some(n + 1),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let resident = metal4::residency(d).unwrap();
        bound.add_residency(&resident);
        let count = channels + 1 + u32::from(self.fragment.is_some());
        let selectors = buffer(d, &(0..count).collect::<Vec<_>>());
        resident.addAllocation(Obj::from_ref(&*selectors));
        let _sampler = self.fragment.as_ref().map(|f| f.bind(d, &resident, &resources));
        let targets: Vec<_> = (0..count)
            .map(|_| texture(d, N, MTLTextureUsage::RenderTarget))
            .collect();
        for t in &targets {
            resident.addAllocation(Obj::from_ref(&**t));
        }
        metal4::run(d, &resident, |cb| {
            // Exact linked pipelines and live shared allocations.
            let enc = cb.computeCommandEncoder().unwrap();
            enc.setComputePipelineState(&self.control);
            unsafe { bound.dispatch(&enc) };
            enc.endEncoding();
            for (channel, target) in targets.iter().enumerate() {
                let pass = MTL4RenderPassDescriptor::new();
                let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
                color.setTexture(Some(target));
                color.setClearColor(MTLClearColor {
                    red: CLEAR as f64,
                    green: CLEAR as f64,
                    blue: CLEAR as f64,
                    alpha: CLEAR as f64,
                });
                color.setLoadAction(MTLLoadAction::Clear);
                color.setStoreAction(MTLStoreAction::Store);
                let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
                enc.barrierAfterQueueStages_beforeStages_visibilityOptions(
                    MTLStages::Dispatch,
                    MTLStages::Object | MTLStages::Mesh,
                    MTL4VisibilityOptions::Device,
                );
                enc.setViewport(MTLViewport {
                    originX: 0.,
                    originY: 0.,
                    width: N as f64,
                    height: N as f64,
                    znear: 0.,
                    zfar: 1.,
                });
                enc.setFrontFacingWinding(MTLWinding::Clockwise);
                if channel as u32 > channels {
                    self.fragment.as_ref().unwrap().select(&enc);
                } else {
                    enc.setRenderPipelineState(&self.evaluation);
                    unsafe {
                        self.channel
                            .setAddress_atIndex(selectors.gpuAddress() + 4 * channel as u64, 0);
                    }
                    enc.setArgumentTable_atStages(&self.channel, MTLRenderStages::Fragment);
                }
                unsafe { bound.draw(&enc) };
                enc.endEncoding();
            }
            Ok(())
        })
        .unwrap();
        let pixels = targets
            .iter()
            .map(|t| {
                let mut data = vec![[0f32; 4]; N * N];
                // Completed shared resources. One full RGBA32Float row per stride.
                unsafe {
                    t.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                        NonNull::new(data.as_mut_ptr()).unwrap().cast(),
                        N * 16,
                        region(N),
                        0,
                    );
                }
                data
            })
            .collect();
        let raw = unsafe {
            std::slice::from_raw_parts(
                patches.contents().as_ptr().cast::<V>(),
                plan.patch_bytes / 16,
            )
        }
        .to_vec();
        let half = unsafe {
            std::slice::from_raw_parts(
                factors.contents().as_ptr().cast::<u16>(),
                plan.factor_bytes / 2,
            )
        };
        // Every packed level is an exact integer half in 0..=64. Reject NaN,
        // fractional values, sign bits and the untouched buffer sentinel.
        let factors = half
            .iter()
            .map(|&h| {
                if h == 0 {
                    return 0.0;
                }
                assert!(
                    (0x3c00..=0x5400).contains(&h),
                    "unexpected factor bits {h:#x}"
                );
                let x =
                    f32::from_bits((((h as u32 >> 10) + 112) << 23) | ((h as u32 & 1023) << 13));
                assert_eq!(x.fract(), 0.);
                x
            })
            .collect();
        Output {
            raw,
            factors,
            pixels,
        }
    }
}
