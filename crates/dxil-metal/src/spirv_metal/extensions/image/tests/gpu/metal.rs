//! Metal 4 draws from cached libraries. Queue mappings precede the upload
//! via a resource-state barrier. CPU readback waits on a shared event.

use std::ptr::NonNull;

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;

use crate::{
    pso_cache::{library_from_file, PipelineCache, PipelineCacheConfig, RenderPipeline},
    spirv_metal::toolchain::Scratch,
    CompiledShader,
};

type Obj<T> = Retained<ProtocolObject<T>>;
pub(super) type Texture = Obj<dyn MTLTexture>;
type Buffer = Obj<dyn MTLBuffer>;
pub(super) type Pixel = ([f32; 4], [u32; 2]);

pub(super) const FINE: [u8; 4] = [192, 32, 16, 224];
pub(super) const COARSE: [u8; 4] = [16, 160, 64, 128];

pub(super) struct Gpu {
    device: Obj<dyn MTLDevice>,
    pipelines: PipelineCache,
    files: Scratch,
}

pub(super) struct Sparse {
    pub texture: Texture,
    pub heap: Obj<dyn MTLHeap>,
}

#[derive(Default)]
pub(super) struct Inputs {
    pub vertex: Vec<(usize, Vec<u32>)>,
    pub fragment: Vec<(usize, Vec<u32>)>,
    pub textures: Vec<(usize, Texture)>,
    pub heap: Option<Obj<dyn MTLHeap>>,
    pub samplers: Vec<usize>,
    pub linear: bool,
    pub sample_in_vertex: bool,
}

pub(super) struct Pipeline {
    pso: RenderPipeline,
    second: bool,
}

fn region(width: usize, height: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height,
            depth: 1,
        },
    }
}

impl Gpu {
    pub fn new() -> Self {
        let device = MTLCreateSystemDefaultDevice().expect("physical Metal 4 device");
        eprintln!("Metal 4 image readback on {}", device.name());
        let pipelines = PipelineCache::open(
            &device,
            &PipelineCacheConfig {
                dir: None,
                max_archives: 0,
                flush_on_drop: false,
            },
        )
        .unwrap();
        Self {
            device,
            pipelines,
            files: Scratch::new().unwrap(),
        }
    }

    fn library(&self, c: &CompiledShader) -> crate::pso_cache::Library {
        let file = self.files.0.join(format!("{:032x}.metallib", c.key));
        std::fs::write(&file, &c.metallib).unwrap();
        library_from_file(&self.device, &file).unwrap()
    }

    fn function(&self, c: &CompiledShader) -> Retained<MTL4LibraryFunctionDescriptor> {
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setLibrary(Some(&self.library(c)));
        f.setName(Some(&NSString::from_str(&c.function_name)));
        f
    }

    // Packed vertices are position.xyz, normal.xyz, uv.xy. Some pairs
    // consume only position.xy and uv, or synthesize the whole triangle.
    pub fn pipeline(
        &self,
        v: &CompiledShader,
        f: &CompiledShader,
        attrs: &[(usize, usize)],
        second: bool,
    ) -> Pipeline {
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&self.function(v)));
        desc.setFragmentFunctionDescriptor(Some(&self.function(f)));
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
        // Test indices and byte offsets are within the eight-float stride.
        unsafe {
            desc.setRasterSampleCount(1);
            desc.colorAttachments()
                .objectAtIndexedSubscript(0)
                .setPixelFormat(MTLPixelFormat::RGBA32Float);
            if second {
                desc.colorAttachments()
                    .objectAtIndexedSubscript(1)
                    .setPixelFormat(MTLPixelFormat::RG32Uint);
            }
            if !attrs.is_empty() {
                let vd = MTLVertexDescriptor::new();
                for (i, &(offset, n)) in attrs.iter().enumerate() {
                    let attr = vd.attributes().objectAtIndexedSubscript(i);
                    attr.setFormat(match n {
                        2 => MTLVertexFormat::Float2,
                        3 => MTLVertexFormat::Float3,
                        _ => unreachable!(),
                    });
                    attr.setOffset(4 * offset);
                    attr.setBufferIndex(12);
                }
                vd.layouts().objectAtIndexedSubscript(12).setStride(32);
                desc.setVertexDescriptor(Some(&vd));
            }
        }
        Pipeline {
            pso: self.pipelines.render_pipeline(None, &desc).unwrap(),
            second,
        }
    }

    fn buffer(&self, words: &[u32]) -> Buffer {
        assert!(!words.is_empty());
        // Metal copies the full input before returning.
        unsafe {
            self.device
                .newBufferWithBytes_length_options(
                    NonNull::from(words).cast(),
                    std::mem::size_of_val(words),
                    MTLResourceOptions::StorageModeShared,
                )
                .unwrap()
        }
    }

    fn texture(
        &self,
        format: MTLPixelFormat,
        w: usize,
        h: usize,
        usage: MTLTextureUsage,
    ) -> Texture {
        let d = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, w, h, false,
            )
        };
        d.setUsage(usage);
        d.setStorageMode(MTLStorageMode::Shared);
        self.device.newTextureWithDescriptor(&d).unwrap()
    }

    pub fn input(&self, w: usize, h: usize, rgba: bool, bytes: &[u8]) -> Texture {
        let (format, stride) = if rgba {
            (MTLPixelFormat::RGBA8Unorm, 4)
        } else {
            (MTLPixelFormat::RG8Uint, 2)
        };
        assert_eq!(bytes.len(), w * h * stride);
        let t = self.texture(format, w, h, MTLTextureUsage::ShaderRead);
        unsafe {
            t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(w, h),
                0,
                NonNull::from(bytes).cast(),
                w * stride,
            )
        };
        t
    }

    pub fn sparse(&self) -> Sparse {
        let page = MTLSparsePageSize::Size64;
        let tile = unsafe {
            self.device
                .sparseTileSizeWithTextureType_pixelFormat_sampleCount_sparsePageSize(
                    MTLTextureType::Type2D,
                    MTLPixelFormat::RGBA8Unorm,
                    1,
                    page,
                )
        };
        assert!(tile.width > 0 && tile.height > 0);
        let hd = MTLHeapDescriptor::new();
        hd.setType(MTLHeapType::Placement);
        hd.setStorageMode(MTLStorageMode::Private);
        hd.setMaxCompatiblePlacementSparsePageSize(page);
        hd.setSize(3 * self.device.sparseTileSizeInBytesForSparsePageSize(page));
        let heap = self.device.newHeapWithDescriptor(&hd).unwrap();
        let td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA8Unorm,
                2 * tile.width,
                2 * tile.height,
                true,
            )
        };
        unsafe { td.setMipmapLevelCount(2) };
        td.setStorageMode(MTLStorageMode::Private);
        td.setUsage(MTLTextureUsage::ShaderRead);
        td.setPlacementSparsePageSize(page);
        let texture = self.device.newTextureWithDescriptor(&td).unwrap();
        assert!(texture.isSparse());
        assert!(texture.firstMipmapInTail() >= 1);
        let sparse = Sparse { texture, heap };
        self.map(&sparse, 1, 0, true);
        self.map(&sparse, 0, 0, true);
        sparse
    }

    /// LOD 0 has two columns of two tiles. LOD 1 is one fully mapped tile.
    pub fn map(&self, sparse: &Sparse, level: usize, column: usize, mapped: bool) {
        let t = &sparse.texture;
        let queue = self.device.newMTL4CommandQueue().unwrap();
        let mut tiles = region(1, if level == 0 { 2 } else { 1 });
        tiles.origin.x = column;
        let mode = if mapped {
            MTLSparseTextureMappingMode::Map
        } else {
            MTLSparseTextureMappingMode::Unmap
        };
        let mut update = MTL4UpdateSparseTextureMappingOperation {
            mode,
            textureRegion: tiles,
            textureLevel: level,
            textureSlice: 0,
            heapOffset: if level == 1 { 2 } else { 0 },
        };
        // Reuse pages 0 and 1 only after unmapping the previous column.
        unsafe {
            queue.updateTextureMappings_heap_operations_count(
                t,
                mapped.then_some(&*sparse.heap),
                NonNull::from(&mut update),
                1,
            )
        };
        if !mapped {
            return self.wait(&queue);
        }
        let (w, h) = (t.width() / 2, t.height() >> level);
        let color = if level == 0 { FINE } else { COARSE };
        let upload = self.buffer(&vec![u32::from_le_bytes(color); w * h]);
        let resident = self
            .device
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        resident.addAllocation(ProtocolObject::from_ref(&*upload));
        resident.addAllocation(ProtocolObject::from_ref(&*sparse.heap));
        resident.addAllocation(ProtocolObject::from_ref(&**t));
        resident.commit();
        let allocator = self.device.newCommandAllocator().unwrap();
        let cb = self.device.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&allocator);
        cb.useResidencySet(&resident);
        let blit = cb.computeCommandEncoder().unwrap();
        blit.barrierAfterQueueStages_beforeStages_visibilityOptions(
            MTLStages::ResourceState,
            MTLStages::Blit,
            MTL4VisibilityOptions::ResourceAlias,
        );
        unsafe {
            blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                &upload, 0, 4*w, 4*w*h, region(w,h).size, t, 0, level, MTLOrigin { x: column*w, y: 0, z: 0 });
        }
        blit.endEncoding();
        self.submit(&queue, &cb);
    }

    fn table(&self) -> Obj<dyn MTL4ArgumentTable> {
        let d = MTL4ArgumentTableDescriptor::new();
        d.setMaxBufferBindCount(31);
        d.setMaxTextureBindCount(8);
        d.setMaxSamplerStateBindCount(8);
        self.device
            .newArgumentTableWithDescriptor_error(&d)
            .unwrap()
    }

    fn bind_textures(
        &self,
        inputs: &Inputs,
        table: &Obj<dyn MTL4ArgumentTable>,
        resident: &Obj<dyn MTLResidencySet>,
    ) -> Obj<dyn MTLSamplerState> {
        if let Some(heap) = &inputs.heap {
            resident.addAllocation(ProtocolObject::from_ref(&**heap));
        }
        for (i, t) in &inputs.textures {
            resident.addAllocation(ProtocolObject::from_ref(&**t));
            unsafe { table.setTexture_atIndex(t.gpuResourceID(), *i) };
        }
        let sd = MTLSamplerDescriptor::new();
        sd.setSupportArgumentBuffers(true);
        let filter = if inputs.linear {
            MTLSamplerMinMagFilter::Linear
        } else {
            MTLSamplerMinMagFilter::Nearest
        };
        sd.setMinFilter(filter);
        sd.setMagFilter(filter);
        sd.setMipFilter(MTLSamplerMipFilter::Nearest);
        sd.setLodMaxClamp(1.0);
        let sampler = self.device.newSamplerStateWithDescriptor(&sd).unwrap();
        for &i in &inputs.samplers {
            unsafe { table.setSamplerState_atIndex(sampler.gpuResourceID(), i) };
        }
        sampler
    }

    pub fn dispatch(&self, c: &CompiledShader, inputs: &Inputs, slot: usize) -> [f32; 4] {
        let pso = self
            .pipelines
            .compute_pipeline_from_function(None, &self.library(c), &c.function_name)
            .unwrap();
        let output = self.buffer(&[f32::NAN.to_bits(); 4]);
        let resident = self
            .device
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        resident.addAllocation(ProtocolObject::from_ref(&*output));
        let table = self.table();
        unsafe { table.setAddress_atIndex(output.gpuAddress(), slot) };
        let _sampler = self.bind_textures(inputs, &table, &resident);
        resident.commit();
        let queue = self.device.newMTL4CommandQueue().unwrap();
        let allocator = self.device.newCommandAllocator().unwrap();
        let cb = self.device.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&allocator);
        cb.useResidencySet(&resident);
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(&pso);
        enc.setArgumentTable(Some(&table));
        let one = region(1, 1).size;
        enc.dispatchThreadgroups_threadsPerThreadgroup(one, one);
        enc.endEncoding();
        self.submit(&queue, &cb);
        // All GPU writes to the shared float4 are complete.
        unsafe {
            output
                .contents()
                .as_ptr()
                .cast::<[f32; 4]>()
                .read_unaligned()
        }
    }

    pub fn draw(
        &self,
        p: &Pipeline,
        inputs: &Inputs,
        size: [u32; 2],
        viewport: [f64; 4],
    ) -> Vec<Pixel> {
        let [w, h] = size.map(|v| v as usize);
        let color = self.texture(
            MTLPixelFormat::RGBA32Float,
            w,
            h,
            MTLTextureUsage::RenderTarget,
        );
        let second = p.second.then(|| {
            self.texture(
                MTLPixelFormat::RG32Uint,
                w,
                h,
                MTLTextureUsage::RenderTarget,
            )
        });
        let pass = MTL4RenderPassDescriptor::new();
        let resident = self
            .device
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        for (i, t) in std::iter::once(&color).chain(second.iter()).enumerate() {
            let a = unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
            a.setTexture(Some(t));
            a.setLoadAction(MTLLoadAction::Clear);
            a.setClearColor(MTLClearColor {
                red: 1.,
                green: 1.,
                blue: 1.,
                alpha: 1.,
            });
            a.setStoreAction(MTLStoreAction::Store);
            resident.addAllocation(ProtocolObject::from_ref(&**t));
        }
        let (vt, ft) = (self.table(), self.table());
        let mut keep = Vec::new();
        // Keep tables, buffers, textures, heaps and sampler alive until the
        // command queue signals completion. Slots come from cached reflection.
        for (table, data) in [(&vt, &inputs.vertex), (&ft, &inputs.fragment)] {
            for (i, words) in data {
                let b = self.buffer(words);
                resident.addAllocation(ProtocolObject::from_ref(&*b));
                unsafe { table.setAddress_atIndex(b.gpuAddress(), *i) };
                keep.push(b);
            }
        }
        let table = if inputs.sample_in_vertex { &vt } else { &ft };
        let _sampler = self.bind_textures(inputs, table, &resident);
        resident.commit();
        let queue = self.device.newMTL4CommandQueue().unwrap();
        let allocator = self.device.newCommandAllocator().unwrap();
        let cb = self.device.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&allocator);
        cb.useResidencySet(&resident);
        let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
        enc.setRenderPipelineState(&p.pso);
        enc.setArgumentTable_atStages(&vt, MTLRenderStages::Vertex);
        enc.setArgumentTable_atStages(&ft, MTLRenderStages::Fragment);
        let [origin_x, origin_y, width, height] = viewport;
        enc.setViewport(MTLViewport {
            originX: origin_x,
            originY: origin_y,
            width,
            height,
            znear: 0.,
            zfar: 1.,
        });
        enc.setScissorRect(MTLScissorRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        });
        unsafe { enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3) };
        enc.endEncoding();
        self.submit(&queue, &cb);
        let mut colors = vec![[f32::NAN; 4]; w * h];
        let mut aux = vec![[0u32; 2]; w * h];
        // Both shared targets are idle and exactly match the typed row sizes.
        unsafe {
            color.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::from(colors.as_mut_slice()).cast(),
                16 * w,
                region(w, h),
                0,
            );
            if let Some(t) = second {
                t.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(aux.as_mut_slice()).cast(),
                    8 * w,
                    region(w, h),
                    0,
                );
            }
        }
        colors.into_iter().zip(aux).collect()
    }

    fn submit(&self, queue: &Obj<dyn MTL4CommandQueue>, cb: &Obj<dyn MTL4CommandBuffer>) {
        cb.endCommandBuffer();
        let mut cmd = NonNull::from(&**cb);
        unsafe { queue.commit_count(NonNull::from(&mut cmd), 1) };
        self.wait(queue);
    }

    fn wait(&self, queue: &Obj<dyn MTL4CommandQueue>) {
        let done = self.device.newSharedEvent().unwrap();
        queue.signalEvent_value(ProtocolObject::from_ref(&*done), 1);
        assert!(
            done.waitUntilSignaledValue_timeoutMS(1, 15_000),
            "Metal queue timed out"
        );
    }
}
