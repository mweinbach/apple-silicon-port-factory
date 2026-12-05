//! Opt-in Metal 4 tests. The producer validates and builds offline. A second
//! process with no tools loads only cached libraries and their reflection,
//! builds actual acceleration structures, links and reads back on the GPU.

use super::super::*;
use crate::pso_cache::{
    library_from_file, ComputePipeline, PipelineCache, PipelineCacheConfig, RenderPipeline,
};
use crate::spirv_metal::{toolchain::Scratch, *};
use crate::{CacheConfig, ShaderCache};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSArray, NSString};
use objc2_metal::*;
use serde_json::Value;
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    process::Command,
    ptr::NonNull,
};

mod graphics;
mod traversal;

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Accel = Retained<ProtocolObject<dyn MTLAccelerationStructure>>;
type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
type Table = Retained<ProtocolObject<dyn MTL4ArgumentTable>>;
type Stages = BTreeMap<String, Stage>;

fn run(cmd: &mut Command) {
    let out = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    eprint!("{log}");
    assert!(out.status.success(), "{cmd:?} failed");
    let lower = log.to_ascii_lowercase();
    for error in [
        "error:",
        "validation error",
        "gpu error",
        "command buffer error",
        "shader error",
        "validation failed",
        "validation failure",
        "gpu fault",
        "gpu address fault",
        "assertion failed",
        "execution of the command buffer was aborted",
    ] {
        assert!(!lower.contains(error), "diagnostic in stderr: {error}");
    }
}

struct Build {
    dir: PathBuf,
    cache: ShaderCache,
    tools: MetalToolchain,
    index: BTreeMap<String, (String, String, String)>,
}

impl Build {
    fn add(&mut self, label: &str, source: ShaderSource<'_>, opts: ShaderOptions) {
        let msl = self.tools.msl_options();
        let shader = prepare(source, &opts).unwrap();
        let translated = if matches!(source, ShaderSource::Spirv(_)) {
            shader.emit_vulkan(&opts.bindings, msl)
        } else {
            shader.emit(&opts.bindings, msl)
        }
        .unwrap();
        if !translated.bindings().threadgroup_memory.is_empty() {
            assert!(translated
                .translation()
                .msl_source
                .contains("threadgroup_barrier("));
        }
        let compiled = translated.compile_cached(&self.cache, &self.tools).unwrap();
        let key = format!("{:032x}", compiled.key);
        let hash = format!("{:032x}", crate::hash::hash128(&compiled.metallib));
        eprintln!(
            "offline {label} key={key} library={hash} requirements={:?}",
            translated.requirements().keys().collect::<Vec<_>>()
        );
        assert!(self
            .index
            .insert(label.into(), (key, hash, compiled.reflection.json.clone()))
            .is_none());
    }

    fn spv(&mut self, label: &str, file: &Path, scalar_layout: bool, opts: ShaderOptions) {
        let mut cmd = Command::new(
            std::env::var_os("PORT_TEST_SPIRV_VAL").unwrap_or_else(|| "spirv-val".into()),
        );
        cmd.args(["--target-env", "vulkan1.3"]);
        if scalar_layout {
            cmd.arg("--scalar-block-layout");
        }
        run(cmd.arg(file));
        let bytes = fs::read(file).unwrap();
        self.add(label, ShaderSource::Spirv(&bytes), opts);
    }

    fn compile_hlsl(&self, profile: &str, entry: &str) -> PathBuf {
        let input = self.dir.join("query.hlsl");
        fs::write(&input, include_str!("query.hlsl")).unwrap();
        let file = self.dir.join(format!("{entry}.spv"));
        run(Command::new("dxc")
            .args([
                "-spirv",
                "-fspv-target-env=vulkan1.2",
                "-T",
                profile,
                "-E",
                entry,
                "-Fo",
            ])
            .arg(&file)
            .arg(input));
        file
    }

    fn dxc(&mut self, label: &str, profile: &str, entry: &str, opts: ShaderOptions) {
        let file = self.compile_hlsl(profile, entry);
        self.spv(label, &file, false, opts);
    }
}

fn samples() -> PathBuf {
    std::env::var_os("PORT_TEST_VULKAN_SAMPLES")
        .expect("set PORT_TEST_VULKAN_SAMPLES to the tagged shaders directory")
        .into()
}

fn cache(dir: &Path) -> ShaderCache {
    ShaderCache::new(
        CacheConfig {
            disk_dir: Some(dir.join("cache")),
            ..CacheConfig::memory_only()
        },
        "spirv-query-test",
    )
}

fn round_trip(build: impl FnOnce(&mut Build), execute: impl FnOnce(&Gpu, &Stages)) {
    round_trip_with(&[], build, execute)
}

fn round_trip_with(
    extra_contracts: &[&str],
    build: impl FnOnce(&mut Build),
    execute: impl FnOnce(&Gpu, &Stages),
) {
    let target = MetalTarget::macos(26, 0);
    if std::env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
        assert!(MetalToolchain::discover(target).is_err());
        let dir = std::env::current_dir().unwrap();
        let cache = cache(&dir);
        let gpu = Gpu::new();
        let mut stages = Stages::new();
        let index: BTreeMap<String, (String, String, String)> =
            serde_json::from_slice(&fs::read("index.json").unwrap()).unwrap();
        assert!(!index.is_empty());
        for (label, (key, hash, reflection)) in index {
            let k = u128::from_str_radix(&key, 16).unwrap();
            let shader = load_cached(&cache, k).unwrap();
            assert_eq!(shader.key, k);
            assert_eq!(shader.reflection.json, reflection);
            let reflection: Value = serde_json::from_str(&reflection).unwrap();
            if let Some(requirements) = reflection["requirements"].as_object() {
                for key in requirements.keys() {
                    match key.as_str() {
                        REQUIREMENT => {
                            Requirements::from_reflection(&shader.reflection).unwrap();
                        }
                        extra if extra_contracts.contains(&extra) => {}
                        _ => panic!("unhandled cached stage requirement {key}"),
                    }
                }
            }
            assert_eq!(
                format!("{:032x}", crate::hash::hash128(&shader.metallib)),
                hash
            );
            target.check_deployment(&shader.metallib).unwrap();
            assert!(load_cached(&cache, k ^ 1)
                .unwrap_err()
                .to_string()
                .contains("cache-only miss"));
            let file = dir.join(format!("{key}.metallib"));
            fs::write(&file, &shader.metallib).unwrap();
            let lib = library_from_file(&gpu.device, &file).unwrap();
            let function = MTL4LibraryFunctionDescriptor::new();
            function.setLibrary(Some(&lib));
            function.setName(Some(&NSString::from_str(&shader.function_name)));
            stages.insert(
                label,
                Stage {
                    function,
                    artifact: shader.reflection.clone(),
                    reflection,
                },
            );
        }
        execute(&gpu, &stages);
        assert_eq!(cache.stats().compiles, 0);
        assert_eq!(cache.stats().disk_hits as usize, stages.len());
        eprintln!(
            "cache-only readback passed, {} disk hits, {} deliberate misses, zero source compiles",
            stages.len(),
            stages.len()
        );
        fs::write("readback-count", stages.len().to_string()).unwrap();
        return;
    }
    let dir = Scratch::new().unwrap();
    let mut b = Build {
        dir: dir.0.clone(),
        cache: cache(&dir.0),
        tools: MetalToolchain::discover(target).unwrap(),
        index: BTreeMap::new(),
    };
    eprintln!("{}", b.tools.identity());
    build(&mut b);
    let stats = b.cache.stats();
    assert_eq!(
        stats.disk_hits, 0,
        "expected a fresh offline producer cache"
    );
    assert_eq!(stats.compiles as usize, b.index.len());
    eprintln!(
        "offline producer built {} stages from source",
        stats.compiles
    );
    fs::write(
        dir.0.join("index.json"),
        serde_json::to_vec(&b.index).unwrap(),
    )
    .unwrap();
    let empty = dir.0.join("empty");
    fs::create_dir(&empty).unwrap();
    let name = std::thread::current().name().unwrap().to_owned();
    run(Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &name,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .current_dir(&dir.0)
        .env("HOME", &empty)
        .env("PATH", &empty)
        .env("PORT_SHADER_CACHE", dir.0.join("cache"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_BACKEND", "cache-only"));
    assert_eq!(
        fs::read_to_string(dir.0.join("readback-count")).unwrap(),
        b.index.len().to_string()
    );
}

struct Stage {
    function: Retained<MTL4LibraryFunctionDescriptor>,
    artifact: crate::ShaderReflection,
    reflection: Value,
}

impl Stage {
    fn slot(&self, set: u32, binding: u32) -> usize {
        let b = self.reflection["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["set"] == set && v["binding"] == binding)
            .unwrap();
        assert_eq!(b["metal"], "buffer");
        b["index"].as_u64().unwrap() as usize
    }

    fn contract(&self) -> Requirements {
        let r = Requirements::from_reflection(&self.artifact).unwrap();
        for d in &r.descriptors {
            assert_eq!(self.slot(d.set, d.binding), d.buffer as usize);
        }
        r
    }
}

struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    pipelines: PipelineCache,
    residency: Retained<ProtocolObject<dyn MTLResidencySet>>,
    // Keep all indirect dependencies alive until the final submission retires.
    allocations: RefCell<Vec<Retained<ProtocolObject<dyn MTLAllocation>>>>,
}

impl Gpu {
    fn new() -> Self {
        let device = MTLCreateSystemDefaultDevice().expect("physical Metal device");
        assert!(device.supportsRaytracing() && device.supportsRaytracingFromRender());
        eprintln!(
            "Metal 4 on {}, ray tracing from compute and render",
            device.name()
        );
        let pipelines = PipelineCache::open(
            &device,
            &PipelineCacheConfig {
                dir: None,
                max_archives: 0,
                flush_on_drop: false,
            },
        )
        .unwrap();
        let residency = device
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        Self {
            device,
            pipelines,
            residency,
            allocations: RefCell::new(Vec::new()),
        }
    }

    fn keep(&self, a: &ProtocolObject<dyn MTLAllocation>) {
        use objc2::Message;
        self.residency.addAllocation(a);
        self.allocations.borrow_mut().push(a.retain());
    }

    fn buffer(&self, words: &[u32]) -> Buffer {
        let b = self
            .device
            .newBufferWithLength_options(
                std::mem::size_of_val(words).max(16),
                MTLResourceOptions::StorageModeShared,
            )
            .unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(
                words.as_ptr(),
                b.contents().as_ptr().cast(),
                words.len(),
            );
        }
        self.keep(ProtocolObject::from_ref(&*b));
        b
    }

    fn submit(&self, encode: impl FnOnce(&ProtocolObject<dyn MTL4CommandBuffer>)) {
        self.residency.commit();
        let queue = self.device.newMTL4CommandQueue().unwrap();
        let allocator = self.device.newCommandAllocator().unwrap();
        let cb = self.device.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&allocator);
        cb.useResidencySet(&self.residency);
        encode(&cb);
        cb.endCommandBuffer();
        let done = self.device.newSharedEvent().unwrap();
        let mut commands = [NonNull::from(&*cb)];
        unsafe {
            queue.commit_count(NonNull::new(commands.as_mut_ptr()).unwrap(), 1);
        }
        queue.signalEvent_value(ProtocolObject::from_ref(&*done), 1);
        assert!(
            done.waitUntilSignaledValue_timeoutMS(1, 30_000),
            "GPU timeout"
        );
    }

    fn table(&self) -> Table {
        let desc = MTL4ArgumentTableDescriptor::new();
        desc.setMaxBufferBindCount(31);
        self.device
            .newArgumentTableWithDescriptor_error(&desc)
            .unwrap()
    }

    fn build(&self, desc: &MTL4AccelerationStructureDescriptor) -> Accel {
        let sizes = self.device.accelerationStructureSizesWithDescriptor(desc);
        let accel = self
            .device
            .newAccelerationStructureWithSize(sizes.accelerationStructureSize)
            .unwrap();
        self.keep(ProtocolObject::from_ref(&*accel));
        let scratch = self.buffer(&vec![0; sizes.buildScratchBufferSize.div_ceil(4)]);
        self.submit(|cb| {
            let enc = cb.computeCommandEncoder().unwrap();
            unsafe {
                enc.buildAccelerationStructure_descriptor_scratchBuffer(
                    &accel,
                    desc,
                    range(&scratch),
                );
            }
            enc.endEncoding();
        });
        accel
    }

    fn triangles(&self, geometries: &[&[[f32; 3]]], opaque: bool) -> u64 {
        let mut geoms = Vec::new();
        for points in geometries {
            assert_eq!(points.len() % 3, 0);
            let vb = self.buffer(
                &points
                    .iter()
                    .flatten()
                    .copied()
                    .map(f32::to_bits)
                    .collect::<Vec<_>>(),
            );
            let tri = MTL4AccelerationStructureTriangleGeometryDescriptor::new();
            unsafe {
                tri.setVertexBuffer(range(&vb));
                tri.setVertexStride(12);
                tri.setTriangleCount(points.len() / 3);
            }
            tri.setVertexFormat(MTLAttributeFormat::Float3);
            tri.setOpaque(opaque);
            tri.setAllowDuplicateIntersectionFunctionInvocation(false);
            geoms.push(Retained::into_super(tri));
        }
        let desc = MTL4PrimitiveAccelerationStructureDescriptor::new();
        desc.setGeometryDescriptors(Some(&NSArray::from_retained_slice(&geoms)));
        id(self.build(&desc).gpuResourceID())
    }

    fn boxes(&self) -> u64 {
        let buf = self.buffer(&[0., 0., -1., 1., 1., 1.].map(f32::to_bits));
        let geom = MTL4AccelerationStructureBoundingBoxGeometryDescriptor::new();
        geom.setBoundingBoxBuffer(range(&buf));
        unsafe {
            geom.setBoundingBoxStride(24);
            geom.setBoundingBoxCount(1);
        }
        geom.setOpaque(false);
        geom.setAllowDuplicateIntersectionFunctionInvocation(false);
        let desc = MTL4PrimitiveAccelerationStructureDescriptor::new();
        desc.setGeometryDescriptors(Some(&NSArray::from_retained_slice(&[
            Retained::into_super(geom),
        ])));
        id(self.build(&desc).gpuResourceID())
    }

    fn scene(&self, instances: &[Instance]) -> Buffer {
        let data: Vec<u32> = instances
            .iter()
            .flat_map(|i| i.metal_descriptor().unwrap())
            .collect();
        let records = self.buffer(&data);
        let desc = MTL4InstanceAccelerationStructureDescriptor::new();
        unsafe {
            desc.setInstanceDescriptorBuffer(range(&records));
            desc.setInstanceDescriptorStride(72);
            desc.setInstanceCount(instances.len());
        }
        desc.setInstanceDescriptorType(MTLAccelerationStructureInstanceDescriptorType::Indirect);
        let accel = self.build(&desc);
        let header = self.buffer(&vec![0; scene_bytes(instances.len()).unwrap() / 4]);
        let dst = unsafe {
            std::slice::from_raw_parts_mut(header.contents().as_ptr().cast(), header.length())
        };
        encode_header(
            dst,
            header.gpuAddress(),
            id(accel.gpuResourceID()),
            instances,
        )
        .unwrap();
        header
    }
}

fn range(b: &Buffer) -> MTL4BufferRange {
    MTL4BufferRange {
        bufferAddress: b.gpuAddress(),
        length: b.length() as u64,
    }
}

fn id(id: MTLResourceID) -> u64 {
    // The SDK's opaque MTLResourceID is one 64-bit argument-table word.
    unsafe { std::mem::transmute(id) }
}

fn bind(table: &Table, index: usize, b: &Buffer) {
    unsafe {
        table.setAddress_atIndex(b.gpuAddress(), index);
    }
}

fn instance(blas_resource_id: u64, z: f32) -> Instance {
    Instance {
        transform: [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., z]],
        custom_index: 17,
        mask: 255,
        flags: 0,
        sbt_offset: 9,
        blas_resource_id,
    }
}
