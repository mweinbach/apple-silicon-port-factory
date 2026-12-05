//! The test host uses the emitted plan, Metal 4 argument tables and actual
//! BLAS/TLAS builds. All readbacks happen after checking Metal 4 commit feedback.
use super::*;
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_foundation::NSArray;
use std::ptr::NonNull;

pub type Buffer = Retained<Obj<dyn MTLBuffer>>;
pub type Texture = Retained<Obj<dyn MTLTexture>>;
pub type Accel = Retained<Obj<dyn MTLAccelerationStructure>>;
pub type Set = Retained<Obj<dyn MTLResidencySet>>;
pub struct Scene {
    pub top: Accel,
    bottom: Vec<Accel>,
}
enum Geometry {
    Triangle,
    BoxAt(f32),
}
struct Instance {
    geometry: Vec<Geometry>,
    opaque: bool,
    translation: [f32; 3],
    custom: u32,
    flags: u32,
    mask: u32,
}
pub struct Gpu {
    pub d: Retained<Obj<dyn MTLDevice>>,
    queue: Retained<Obj<dyn MTL4CommandQueue>>,
}

pub const TRI: [f32; 9] = [-1., -1., 0., 1., -1., 0., 0., 1., 0.];

fn range(b: &Buffer) -> MTL4BufferRange {
    MTL4BufferRange {
        bufferAddress: b.gpuAddress(),
        length: b.length() as u64,
    }
}
pub fn read(b: &Buffer) -> Vec<u32> {
    assert_eq!(b.length() % 4, 0);
    unsafe { std::slice::from_raw_parts(b.contents().as_ptr().cast(), b.length() / 4).to_vec() }
}
fn region(width: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height: 1,
            depth: 1,
        },
    }
}
pub fn pixels(t: &Texture) -> Vec<[f32; 4]> {
    let mut out = vec![[0.; 4]; t.width()];
    unsafe {
        t.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(out.as_mut_ptr()).unwrap().cast(),
            16 * t.width(),
            region(t.width()),
            0,
        );
    }
    out
}
pub fn close(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 0.0002),
        "actual {actual:?}, expected {expected:?}"
    );
}
impl Gpu {
    pub fn new() -> Self {
        let d = MTLCreateSystemDefaultDevice().expect("physical Metal device");
        println!("device {}", d.name());
        let queue = d.newMTL4CommandQueue().unwrap();
        Self { d, queue }
    }
    pub fn buffer(&self, words: &[u32]) -> Buffer {
        let b = self
            .d
            .newBufferWithLength_options(
                std::mem::size_of_val(words),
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
        b
    }
    pub fn floats(&self, data: &[f32]) -> Buffer {
        self.buffer(&data.iter().map(|v| v.to_bits()).collect::<Vec<_>>())
    }
    pub fn texture(&self, width: usize, value: [f32; 4], write: bool) -> Texture {
        self.texture_row(&vec![value; width], write)
    }
    pub fn texture_row(&self, src: &[[f32; 4]], write: bool) -> Texture {
        let width = src.len();
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA32Float,
                width,
                1,
                false,
            )
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(if write {
            MTLTextureUsage::ShaderWrite
        } else {
            MTLTextureUsage::ShaderRead
        });
        let t = self.d.newTextureWithDescriptor(&desc).unwrap();

        unsafe {
            t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(width),
                0,
                NonNull::new(src.as_ptr().cast_mut()).unwrap().cast(),
                width * 16,
            );
        }
        t
    }
    pub fn sampler(&self) -> Retained<Obj<dyn MTLSamplerState>> {
        self.address_sampler(MTLSamplerAddressMode::ClampToEdge)
    }
    pub fn address_sampler(
        &self,
        mode: MTLSamplerAddressMode,
    ) -> Retained<Obj<dyn MTLSamplerState>> {
        let s = MTLSamplerDescriptor::new();
        s.setSAddressMode(mode);
        s.setSupportArgumentBuffers(true);
        self.d.newSamplerStateWithDescriptor(&s).unwrap()
    }
    pub fn resident(&self) -> Set {
        self.d
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap()
    }
    fn commands(&self, rs: &Set, encode: impl FnOnce(&Obj<dyn MTL4ComputeCommandEncoder>)) {
        rs.commit();
        let alloc = self.d.newCommandAllocator().unwrap();
        let cb = self.d.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&alloc);
        cb.useResidencySet(rs);
        let enc = cb.computeCommandEncoder().unwrap();
        encode(&enc);
        enc.endEncoding();
        cb.endCommandBuffer();
        let (tx, rx) = std::sync::mpsc::channel();
        let callback =
            block2::RcBlock::new(move |feedback: NonNull<Obj<dyn MTL4CommitFeedback>>| {
                let error = unsafe { feedback.as_ref() }.error().map(|e| e.to_string());
                let _ = tx.send(error);
            });
        let options = MTL4CommitOptions::new();
        let mut buf = NonNull::from(&*cb);
        unsafe {
            options.addFeedbackHandler(&*callback as *const _ as *mut _);
            self.queue
                .commit_count_options(NonNull::from(&mut buf), 1, &options);
        }
        // Keep all resources and the allocator alive until completion.
        assert_eq!(rx.recv().expect("Metal commit feedback"), None);
    }
    fn build(&self, desc: &MTL4AccelerationStructureDescriptor, rs: &Set) -> Accel {
        let sizes = self.d.accelerationStructureSizesWithDescriptor(desc);
        let a = self
            .d
            .newAccelerationStructureWithSize(sizes.accelerationStructureSize)
            .unwrap();
        let scratch = self
            .d
            .newBufferWithLength_options(
                sizes.buildScratchBufferSize.max(256),
                MTLResourceOptions::StorageModePrivate,
            )
            .unwrap();
        rs.addAllocation(Obj::from_ref(&*a));
        rs.addAllocation(Obj::from_ref(&*scratch));
        self.commands(rs, |enc| unsafe {
            enc.buildAccelerationStructure_descriptor_scratchBuffer(&a, desc, range(&scratch))
        });
        a
    }
    pub fn scene(&self, boxes: bool, opaque: bool, translate_x: f32, custom: u32) -> Scene {
        self.scene_flags(boxes, opaque, translate_x, custom, 0)
    }
    pub fn scene_flags(
        &self,
        boxes: bool,
        opaque: bool,
        translate_x: f32,
        custom: u32,
        flags: u32,
    ) -> Scene {
        self.build_scene(vec![Instance {
            geometry: vec![if boxes {
                Geometry::BoxAt(0.)
            } else {
                Geometry::Triangle
            }],
            opaque,
            translation: [translate_x, 0., 0.],
            custom,
            flags,
            mask: 0x5a,
        }])
    }

    pub fn mixed(&self) -> Scene {
        // The ray can see both instances. Only geometry 1 of the second
        // instance covers the ray. This distinguishes geometry stride,
        // original instance ordinal, and the independently supplied custom ID.
        self.build_scene(vec![
            Instance {
                geometry: vec![Geometry::Triangle],
                opaque: false,
                translation: [0.; 3],
                custom: 9,
                flags: 0,
                mask: 1,
            },
            Instance {
                geometry: vec![Geometry::BoxAt(4.), Geometry::BoxAt(0.)],
                opaque: false,
                translation: [0.; 3],
                custom: 27,
                flags: 0,
                mask: 2,
            },
        ])
    }
    pub fn shadow(&self, custom: u32) -> Scene {
        self.build_scene(
            [[0.5, 0., 0.], [1.625, 1., 1.]]
                .into_iter()
                .map(|translation| Instance {
                    geometry: vec![Geometry::Triangle],
                    opaque: true,
                    translation,
                    custom,
                    flags: 0,
                    mask: 0x5a,
                })
                .collect(),
        )
    }
    fn geometry(
        &self,
        kind: Geometry,
        opaque: bool,
    ) -> (
        Buffer,
        Retained<MTL4AccelerationStructureGeometryDescriptor>,
    ) {
        match kind {
            Geometry::BoxAt(x) => {
                let data = self.floats(&[x - 1., -1., -1., x + 1., 1., 1.]);
                let g = MTL4AccelerationStructureBoundingBoxGeometryDescriptor::new();
                unsafe {
                    g.setBoundingBoxBuffer(range(&data));
                    g.setBoundingBoxStride(24);
                    g.setBoundingBoxCount(1);
                }
                g.setOpaque(opaque);
                g.setAllowDuplicateIntersectionFunctionInvocation(false);
                (data, Retained::into_super(g))
            }
            Geometry::Triangle => {
                let data = self.floats(&TRI);
                let g = MTL4AccelerationStructureTriangleGeometryDescriptor::new();
                g.setVertexFormat(MTLAttributeFormat::Float3);
                unsafe {
                    g.setVertexBuffer(range(&data));
                    g.setVertexStride(12);
                    g.setTriangleCount(1);
                    // Identical object-space vertices provide position-fetch data.
                    g.setPrimitiveDataBuffer(range(&data));
                    g.setPrimitiveDataStride(36);
                    g.setPrimitiveDataElementSize(36);
                }
                g.setOpaque(opaque);
                g.setAllowDuplicateIntersectionFunctionInvocation(false);
                (data, Retained::into_super(g))
            }
        }
    }
    fn build_scene(&self, instances: Vec<Instance>) -> Scene {
        let rs = self.resident();
        let mut buffers = vec![];
        let mut bottom = vec![];
        let mut words = vec![];
        for instance in instances {
            let mut descriptors = vec![];
            for kind in instance.geometry {
                let (data, g) = self.geometry(kind, instance.opaque);
                rs.addAllocation(Obj::from_ref(&*data));
                buffers.push(data);
                descriptors.push(g);
            }
            let blas = MTL4PrimitiveAccelerationStructureDescriptor::new();
            blas.setGeometryDescriptors(Some(&NSArray::from_retained_slice(&descriptors)));
            let b = self.build(&blas, &rs);
            let [x, y, z] = instance.translation;
            let matrix = [1., 0., 0., x, 0., 1., 0., y, 0., 0., 1., z];
            words.extend(matrix.map(f32::to_bits));
            let resource = unsafe { std::mem::transmute::<MTLResourceID, u64>(b.gpuResourceID()) };
            words.extend([
                instance.flags,
                instance.mask,
                0,
                instance.custom,
                resource as u32,
                (resource >> 32) as u32,
            ]);
            bottom.push(b);
        }
        let count = bottom.len();
        let stride = std::mem::size_of::<MTLIndirectAccelerationStructureInstanceDescriptor>();
        assert_eq!(words.len() * 4, count * stride);
        let instances = self.buffer(&words);
        rs.addAllocation(Obj::from_ref(&*instances));
        let tlas = MTL4InstanceAccelerationStructureDescriptor::new();
        tlas.setInstanceDescriptorType(MTLAccelerationStructureInstanceDescriptorType::Indirect);
        tlas.setInstanceTransformationMatrixLayout(MTLMatrixLayout::RowMajor);
        unsafe {
            tlas.setInstanceDescriptorBuffer(range(&instances));
            tlas.setInstanceDescriptorStride(stride);
            tlas.setInstanceCount(count);
        }
        let top = self.build(&tlas, &rs);
        Scene { top, bottom }
    }
    pub fn dispatch(
        &self,
        p: &Program,
        scene: Option<&Scene>,
        launch: ray::Launch<'_>,
    ) -> Result<(), String> {
        self.dispatch_grid(p, scene, launch.grid, launch)
    }
    pub fn dispatch_grid(
        &self,
        p: &Program,
        scene: Option<&Scene>,
        grid: [u32; 3],
        launch: ray::Launch<'_>,
    ) -> Result<(), String> {
        let rs = self.resident();
        if let Some(s) = scene {
            for b in &s.bottom {
                rs.addAllocation(Obj::from_ref(&**b));
            }
        }
        let [x, y, z] = grid;
        let args = ray::prepare(&self.d, &rs, &p.functions, &p.interface, launch)
            .map_err(|e| e.to_string())?;
        let desc = MTL4ArgumentTableDescriptor::new();
        desc.setMaxBufferBindCount(1);
        let table = self.d.newArgumentTableWithDescriptor_error(&desc).unwrap();
        unsafe {
            table.setAddress_atIndex(args.address(), 0);
        }
        self.commands(&rs, |enc| {
            enc.setComputePipelineState(&p.pipeline);
            enc.setArgumentTable(Some(&table));
            enc.dispatchThreads_threadsPerThreadgroup(
                MTLSize {
                    width: x as usize,
                    height: y as usize,
                    depth: z as usize,
                },
                MTLSize {
                    width: 8,
                    height: 1,
                    depth: 1,
                },
            );
        });
        unsafe { args.check_status() }.map_err(|e| e.to_string())
    }
}
