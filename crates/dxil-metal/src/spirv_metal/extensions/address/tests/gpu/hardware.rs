use super::*;
use crate::pso_cache::{library_from_file, Library, PipelineCache, PipelineCacheConfig};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
pub(super) use objc2_metal::MTLBuffer;
use objc2_metal::*;
use serde_json::Value;
use std::ptr::NonNull;

pub(super) const GUARD: u32 = 0x5a17_c0de;
pub(super) type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Table = ProtocolObject<dyn MTL4ArgumentTable>;

pub(super) fn pair(a: u64, b: u64) -> [u32; 4] {
    [a as u32, (a >> 32) as u32, b as u32, (b >> 32) as u32]
}

pub(super) fn read(buffer: &Buffer) -> Vec<u32> {
    // All callers wait for GPU completion before reading shared allocations.
    unsafe {
        std::slice::from_raw_parts(
            buffer.contents().as_ptr().cast::<u32>(),
            buffer.length() / 4,
        )
        .to_vec()
    }
}

pub(super) struct Stage {
    lib: Library,
    name: String,
    pub json: Value,
    physical: Option<AddressRequirements>,
}

impl Stage {
    pub fn accesses(&self) -> &[Access] {
        &self
            .physical
            .as_ref()
            .expect("physical stage contract")
            .accesses
    }

    fn function(&self) -> Retained<MTL4LibraryFunctionDescriptor> {
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setLibrary(Some(&self.lib));
        f.setName(Some(&NSString::from_str(&self.name)));
        f
    }

    fn bind_push(&self, table: &Table, push: &Buffer) {
        assert!(push.length() as u64 >= self.json["push_constant_size"].as_u64().unwrap());
        let index = self.json["push_constant_buffer"].as_u64().unwrap();
        assert_eq!(index, 7);
        unsafe { table.setAddress_atIndex(push.gpuAddress(), index as usize) }
    }
}

pub(super) struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    pipelines: PipelineCache,
}

impl Gpu {
    pub fn new() -> Self {
        let device = MTLCreateSystemDefaultDevice().expect("physical Metal 4 device");
        eprintln!("cache-only physical address readback on {}", device.name());
        let pipelines = PipelineCache::open(
            &device,
            &PipelineCacheConfig {
                dir: None,
                max_archives: 0,
                flush_on_drop: false,
            },
        )
        .unwrap();
        Self { device, pipelines }
    }

    pub fn stage(&self, dir: &Path, built: &crate::CompiledShader) -> Stage {
        let file = dir.join(format!("{:032x}.metallib", built.key));
        fs::write(&file, &built.metallib).unwrap();
        let lib = library_from_file(&self.device, &file).unwrap();
        let json: Value = serde_json::from_str(&built.reflection.json).unwrap();
        let physical = json.get("requirements").map(|r| {
            assert_eq!(
                r.as_object().unwrap().len(),
                1,
                "unhandled requirements: {r}"
            );
            AddressRequirements::parse(r[REQUIREMENT].as_str().unwrap()).unwrap()
        });
        Stage {
            lib,
            name: built.function_name.clone(),
            json,
            physical,
        }
    }

    pub fn buffer(&self, words: &[u32]) -> Buffer {
        let b = self
            .device
            .newBufferWithLength_options(
                std::mem::size_of_val(words),
                MTLResourceOptions::StorageModeShared,
            )
            .unwrap();
        // Fresh shared memory, allocated to exactly the source length.
        unsafe {
            std::ptr::copy_nonoverlapping(
                words.as_ptr(),
                b.contents().as_ptr().cast(),
                words.len(),
            );
        }
        b
    }

    pub fn resident(&self, buffers: &[&Buffer]) -> ResidentBuffers {
        let refs: Vec<_> = buffers.iter().map(|b| &***b).collect();
        ResidentBuffers::new(&self.device, &refs).unwrap()
    }

    pub fn table(&self) -> Retained<Table> {
        let desc = MTL4ArgumentTableDescriptor::new();
        desc.setMaxBufferBindCount(31);
        self.device
            .newArgumentTableWithDescriptor_error(&desc)
            .unwrap()
    }

    fn run(
        &self,
        indirect: &ResidentBuffers,
        direct: &[&Buffer],
        color: Option<&ProtocolObject<dyn MTLTexture>>,
        encode: impl FnOnce(&ProtocolObject<dyn MTL4CommandBuffer>),
    ) {
        let set = self
            .device
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        for b in direct {
            set.addAllocation(ProtocolObject::from_ref(&***b));
        }
        if let Some(texture) = color {
            set.addAllocation(ProtocolObject::from_ref(texture));
        }
        set.commit();
        let queue = self.device.newMTL4CommandQueue().unwrap();
        let allocator = self.device.newCommandAllocator().unwrap();
        let cb = self.device.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&allocator);
        cb.useResidencySet(&set);
        indirect.use_on(&cb).unwrap();
        encode(&cb);
        cb.endCommandBuffer();
        let done = self.device.newSharedEvent().unwrap();
        let mut cmd = NonNull::from(&*cb);
        unsafe { queue.commit_count(NonNull::from(&mut cmd), 1) }
        queue.signalEvent_value(ProtocolObject::from_ref(&*done), 1);
        assert!(
            done.waitUntilSignaledValue_timeoutMS(1, 30_000),
            "Metal 4 timeout"
        );
    }

    pub fn push_dispatch(
        &self,
        stage: &Stage,
        push: &Buffer,
        set: &ResidentBuffers,
        groups: [usize; 3],
    ) {
        assert_eq!(stage.json["resources"], 0);
        let table = self.table();
        stage.bind_push(&table, push);
        self.dispatch(stage, &table, &[push], set, groups);
    }

    pub fn dispatch(
        &self,
        stage: &Stage,
        table: &Table,
        direct: &[&Buffer],
        set: &ResidentBuffers,
        groups: [usize; 3],
    ) {
        let pipeline = self
            .pipelines
            .compute_pipeline_from_function(None, &stage.lib, &stage.name)
            .unwrap();
        let size = |[width, height, depth]: [usize; 3]| MTLSize {
            width,
            height,
            depth,
        };
        let threads: [usize; 3] =
            serde_json::from_value(stage.json["workgroup_size"].clone()).unwrap();
        self.run(set, direct, None, |cb| {
            let enc = cb.computeCommandEncoder().unwrap();
            enc.setComputePipelineState(&pipeline);
            enc.setArgumentTable(Some(table));
            enc.dispatchThreadgroups_threadsPerThreadgroup(size(groups), size(threads));
            enc.endEncoding();
        });
    }

    pub fn draw(
        &self,
        vs: &Stage,
        fs: &Stage,
        push: &Buffer,
        set: &ResidentBuffers,
        indexed: bool,
    ) -> Vec<[f32; 4]> {
        let format = MTLPixelFormat::RGBA32Float;
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&vs.function()));
        desc.setFragmentFunctionDescriptor(Some(&fs.function()));
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
        let texture = unsafe {
            desc.setRasterSampleCount(1);
            desc.colorAttachments()
                .objectAtIndexedSubscript(0)
                .setPixelFormat(format);
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, 4, 4, false,
            )
        };
        texture.setStorageMode(MTLStorageMode::Shared);
        texture.setUsage(MTLTextureUsage::RenderTarget);
        let target = self.device.newTextureWithDescriptor(&texture).unwrap();
        let pipeline = self.pipelines.render_pipeline(None, &desc).unwrap();
        let table = self.table();
        let stage = if indexed { vs } else { fs };
        stage.bind_push(&table, push);
        let indices = self.buffer(&[1, 2, 3]);
        self.run(set, &[push, &indices], Some(&target), |cb| {
            let pass = MTL4RenderPassDescriptor::new();
            let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
            color.setTexture(Some(&target));
            color.setLoadAction(MTLLoadAction::Clear);
            color.setClearColor(MTLClearColor { red: -1., green: -1., blue: -1., alpha: -1. });
            color.setStoreAction(MTLStoreAction::Store);
            let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
            enc.setRenderPipelineState(&pipeline);
            enc.setArgumentTable_atStages(&table, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
            enc.setViewport(MTLViewport { originX: 0., originY: 0., width: 4., height: 4., znear: 0., zfar: 1. });
            enc.setScissorRect(MTLScissorRect { x: 0, y: 0, width: 4, height: 4 });
            unsafe {
                if indexed {
                    enc.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferLength_instanceCount_baseVertex_baseInstance(
                        MTLPrimitiveType::Triangle, 3, MTLIndexType::UInt32, indices.gpuAddress(), indices.length(), 2, 4, 2);
                } else {
                    enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
                }
            }
            enc.endEncoding();
        });
        let mut pixels = vec![[0.; 4]; 16];
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: 4,
                height: 4,
                depth: 1,
            },
        };
        unsafe {
            target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(pixels.as_mut_ptr()).unwrap().cast(),
                64,
                region,
                0,
            )
        }
        pixels
    }
}
