//! Original DXIL, two BLASes and a translated, masked TLAS. The expected
//! words below come from the analytic triangle/plane geometry and HLSL.
mod controls;
mod distance;
mod textures;
use super::*;
use d3d12_metal::metal::{
    descriptor::{self, heap_kind, DescriptorHeap},
    views,
};
use d3d12_metal::rt::{
    d3d::{AabbsDesc, GEOMETRY_FLAG_NO_DUPLICATE_ANYHIT_INVOCATION},
    pipeline::{DxilLibraryDesc, HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE},
};
use dxil_metal::{DescriptorRange, DescriptorRangeType as Class};
const ADV: &[u8] = include_bytes!("../fixtures/native_ray.dxil");

fn scene(alloc: &CommandAllocator, list: &mut CommandList) -> TestScene {
    let flags = GEOMETRY_FLAG_NO_DUPLICATE_ANYHIT_INVOCATION;
    let vertices = shared(bytes_of(&[[0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]]));
    let bounds = shared(bytes_of(&[
        [4f32, 4., -0.1, 5., 5., 0.4],
        [0., 0., -0.1, 1., 1., 0.4],
    ]));
    let tri = Inputs::Bottom {
        flags: 0,
        geometries: vec![Geometry::Triangles {
            flags,
            desc: TrianglesDesc {
                Transform3x4: 0,
                IndexFormat: 0,
                VertexFormat: 6,
                IndexCount: 0,
                VertexCount: 3,
                IndexBuffer: 0,
                VertexBufferStart: vertices.gpuAddress(),
                VertexBufferStride: 12,
            },
        }],
    };
    let boxes = Inputs::Bottom {
        flags: 0,
        geometries: (0..2)
            .map(|n| Geometry::Aabbs {
                flags,
                desc: AabbsDesc {
                    AABBCount: 1,
                    Start: bounds.gpuAddress() + 24 * n,
                    Stride: 24,
                },
            })
            .collect(),
    };
    let triangle = shared(&[0; 512]);
    let procedural = shared(&[0; 512]);
    let top = shared(&[0; 512]);
    let scratch = shared(&vec![0; 1 << 20]);
    let va = |b: &Buffer| b.gpuAddress().next_multiple_of(256);
    let transform = |x| [[1., 0., 0., x], [0., 1., 0., 0.], [0., 0., 1., 1.]];
    let instances = shared(bytes_of(&[
        InstanceDesc::new(transform(0.), 3, 1, 1, 0, va(&triangle)),
        InstanceDesc::new(transform(1.), 7, 2, 1, 0, va(&procedural)),
    ]));
    let tlas = Inputs::Top {
        flags: 0,
        count: 2,
        instances: instances.gpuAddress(),
        pointers: false,
    };
    list.begin(alloc).unwrap();
    for (dst, inputs) in [(&triangle, tri), (&procedural, boxes), (&top, tlas)] {
        list.build_accel(
            &BuildArgs {
                dest: va(dst),
                source: 0,
                scratch: va(&scratch),
                inputs,
                owner: va(dst),
            },
            &[],
        )
        .unwrap();
        list.barrier();
    }
    submit_and_wait(list);
    TestScene {
        tlas_va: va(&top),
        _keep: vec![
            vertices, bounds, triangle, procedural, top, scratch, instances,
        ],
    }
}

fn root(local: bool, parameters: Vec<RootParameterKind>) -> Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: if local {
            dxil_metal::root_signature::flags::LOCAL_ROOT_SIGNATURE
        } else {
            0
        },
        static_samplers: vec![],
        parameters: parameters
            .into_iter()
            .map(|kind| RootParameter {
                kind,
                visibility: 0,
            })
            .collect(),
    })
}
fn table(register_space: u32, base_shader_register: u32, offset: u32) -> RootParameterKind {
    RootParameterKind::DescriptorTable(vec![DescriptorRange {
        range_type: Class::Srv,
        num_descriptors: 1,
        base_shader_register,
        register_space,
        flags: 0,
        offset_in_descriptors_from_table_start: offset,
    }])
}
fn desc(depth: u32, pipeline_flags: u32) -> StateObjectDesc {
    use RootParameterKind::*;
    let tag = || Constants {
        shader_register: 1,
        register_space: 2,
        num_32bit_values: 1,
    };
    let mut d = StateObjectDesc {
        ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE,
        global_rs: Some(root(
            false,
            vec![
                table(1, 2, 2),
                Descriptor(
                    RootDescriptorKind::Uav,
                    RootDescriptor {
                        shader_register: 3,
                        register_space: 0,
                        flags: 0,
                    },
                ),
                Constants {
                    shader_register: 0,
                    register_space: 0,
                    num_32bit_values: 8,
                },
            ],
        )),
        default_local_rs: Some(root(true, vec![tag()])),
        shader_config: Some(ShaderConfig {
            MaxPayloadSizeInBytes: 16,
            MaxAttributeSizeInBytes: 8,
        }),
        pipeline_config: Some(PipelineConfig {
            MaxTraceRecursionDepth: depth,
            Flags: pipeline_flags,
        }),
        ..Default::default()
    };
    d.add_dxil_library(&DxilLibraryDesc {
        dxil: ADV.into(),
        exports: vec![],
    })
    .unwrap();
    d.export_local_rs.insert(
        "Add".into(),
        root(
            true,
            vec![
                tag(),
                Descriptor(
                    RootDescriptorKind::Cbv,
                    RootDescriptor {
                        shader_register: 3,
                        register_space: 2,
                        flags: 0,
                    },
                ),
            ],
        ),
    );
    d.export_local_rs
        .insert("Mix".into(), root(true, vec![tag(), table(2, 4, 1)]));
    d.export_local_rs.insert(
        "Store".into(),
        root(
            true,
            vec![Descriptor(
                RootDescriptorKind::Uav,
                RootDescriptor {
                    shader_register: 5,
                    register_space: 2,
                    flags: 0,
                },
            )],
        ),
    );
    d.hit_groups.insert(
        "T".into(),
        HitGroupDesc {
            export: "T".into(),
            hit_group_type: HIT_GROUP_TYPE_TRIANGLES,
            closest_hit: Some("Triangle".into()),
            ..Default::default()
        },
    );
    d.hit_groups.insert(
        "P".into(),
        HitGroupDesc {
            export: "P".into(),
            hit_group_type: HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE,
            closest_hit: Some("Procedural".into()),
            any_hit: Some("Filter".into()),
            intersection: Some("Bounds".into()),
        },
    );
    d
}

const LANES: usize = 18;
#[derive(Clone, Copy, Debug)]
struct Case {
    flags: u32,
    mask: u32,
    bounce: u32,
    mode: u32,
    call: u32,
    tag: u32,
}
const FIRST: Case = Case {
    flags: 0,
    mask: 3,
    bounce: 0,
    mode: 0,
    call: 0,
    tag: 11,
};
impl Case {
    fn globals(self) -> [u32; 8] {
        // TraceRay consumes only 8, 4, 4 and 16 bits of the respective operands.
        [
            self.flags,
            self.mask | 0x100,
            self.bounce,
            0x81,
            0x42,
            0x10001,
            self.call,
            self.mode,
        ]
    }
    fn expected(self, lane: u32, pipeline_flags: u32) -> [u32; 4] {
        let f = self.flags | pipeline_flags;
        let mut result = self.tag + lane;
        let mut count = 0;
        let mut t = -1f32;
        let mut aux = 0u32;
        let opaque = f & 1 != 0;
        let visible = if opaque { f & 64 == 0 } else { f & 128 == 0 };
        // Triangles use an open interval. ReportHit accepts either endpoint,
        // including a stationary ray inside the translated second box.
        let point = matches!(self.mode, 4 | 5);
        let t_max = match self.mode {
            4 => 2.,
            5 => 0.,
            _ => 10.,
        };
        let triangle =
            !point && lane % 3 == 0 && visible && self.mask & 1 != 0 && f & (16 | 256) == 0;
        let box_hit = lane % 3 == 1 && visible && self.mask & 2 != 0 && f & 512 == 0;
        if triangle {
            if f & 8 == 0 {
                result += 23;
                count = 1;
                t = 2.;
                aux = 255;
                if self.bounce != 0 {
                    result += 17;
                    count += 100;
                    t = 8.;
                    aux += 1.5f32.to_bits();
                }
            }
        } else if box_hit {
            let first = !opaque && self.mode == 2 || (f & 4 != 0 && (opaque || self.mode != 1));
            if !opaque {
                count = if first || point { 10 } else { 20 };
            }
            if f & 8 == 0 {
                let far = first || (!opaque && self.mode == 3);
                let ignored_far = point || (!opaque && self.mode == 1);
                result += 31
                    + if far {
                        1
                    } else if ignored_far {
                        4
                    } else {
                        2
                    };
                count += 2;
                t = if point {
                    t_max
                } else if far {
                    2.25
                } else {
                    2.
                };
                aux = 0x21107000 ^ (if far { 0x503 } else { 0x607 }) ^ self.flags;
            }
        } else {
            result += 17;
            count = 100;
            t = t_max;
            aux = if self.mode == 5 { 1f32 } else { -1f32 }.to_bits();
        }
        if self.call == 0 {
            result += 41 + 13;
            aux ^= lane ^ ((lane / 9) << 16);
        } else {
            result = result * 3 + 43;
            aux ^= lane ^ (3 << 20);
        }
        [result, count, t.to_bits(), aux]
    }
}

fn put(heap: &DescriptorHeap, index: usize, slot: [u8; 24]) {
    assert!(index < heap.count as usize);
    unsafe {
        (heap.cpu_base as *mut [u8; 24])
            .add(index)
            .write_unaligned(slot)
    };
    descriptor::bump_desc_heap_gen();
}

struct Tables {
    bytes: [u8; 768],
    heap: DescriptorHeap,
    _keep: Vec<Buffer>,
}
impl Tables {
    fn new(scene: &TestScene, id: impl Fn(&str) -> [u8; 32], tag: u32) -> Self {
        let bias = shared(bytes_of(&[13u32]));
        let weights = shared(bytes_of(&[3u32]));
        let heap = DescriptorHeap::new(
            heap_kind::CBV_SRV_UAV,
            5,
            true,
            "ray globals and local weights",
        )
        .unwrap();
        let mut view = [0u8; 40];
        view[..32].copy_from_slice(bytes_of(&[0u32, 1, 0x1688, 0, 0, 0, 1, 4]));
        let slot = views::srv_entry(Some(&weights.0), Some(&view)).unwrap();
        put(
            &heap,
            2,
            bytes_of(&[scene.tlas_va, 0, 0]).try_into().unwrap(),
        );
        put(&heap, 4, slot);
        let mut bytes = [0x9d; 768];
        // The dword following a tag is alignment padding, deliberately dirty.
        for (offset, name, value) in [
            (0, "Launch", tag),
            (64, "Sky", 17),
            (128 + 2 * 64, "T", 23),
            (128 + 4 * 64, "P", 31),
            (512, "Add", 41),
            (576, "Mix", 43),
        ] {
            bytes[offset..offset + 32].copy_from_slice(&id(name));
            bytes[offset + 32..offset + 36].copy_from_slice(&value.to_le_bytes());
        }
        bytes[552..560].copy_from_slice(&bias.gpuAddress().to_le_bytes());
        bytes[616..624].copy_from_slice(&(heap.gpu_base + 3 * 24).to_le_bytes());
        Self {
            bytes,
            heap,
            _keep: vec![bias, weights],
        }
    }
    fn ranges(base: u64) -> DispatchRaysDesc {
        let table = |off, size, stride| VaRangeAndStride {
            StartAddress: base + off,
            SizeInBytes: size,
            StrideInBytes: stride,
        };
        DispatchRaysDesc {
            RayGenerationShaderRecord: VaRange {
                StartAddress: base,
                SizeInBytes: 36,
            },
            // Zero stride broadcasts Sky even with a nonzero miss index.
            MissShaderTable: table(64, 36, 0),
            HitGroupTable: table(128, 4 * 64 + 36, 64),
            CallableShaderTable: table(512, 64 + 48, 64),
            Width: 3,
            Height: 3,
            Depth: 2,
            _pad: 0,
        }
    }
}

fn cases() -> Vec<Case> {
    let mut cases = vec![
        FIRST,
        Case {
            tag: 29,
            mode: 1,
            call: 1,
            bounce: 1,
            ..FIRST
        },
        Case { mode: 2, ..FIRST },
        Case { mode: 3, ..FIRST },
        Case { mode: 4, ..FIRST },
        Case { mode: 5, ..FIRST },
        Case { mask: 0, ..FIRST },
        Case { mask: 1, ..FIRST },
        Case { mask: 2, ..FIRST },
    ];
    cases.extend(
        [
            1,
            2,
            4,
            8,
            16,
            32,
            64,
            128,
            256,
            512,
            1 | 4,
            1 | 8,
            2 | 4,
            1 | 512,
        ]
        .into_iter()
        .map(|flags| Case { flags, ..FIRST }),
    );
    cases
}

#[test]
#[ignore = "requires a physical Metal 4 ray tracing device and native shader policy"]
fn linked_dispatch() {
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let scene = scene(&alloc, &mut list);
    for flags in [0, 256, 512] {
        let state = Harness::new(desc(2, flags));
        for case in cases().into_iter().filter(|c| flags == 0 || c.flags == 0) {
            let tables = Tables::new(&scene, |name| state.id(name), case.tag);
            let result = state
                .dispatch(&alloc, &mut list, &tables, case, |_| {})
                .unwrap();
            for (lane, actual) in result[..LANES].iter().enumerate() {
                assert_eq!(
                    *actual,
                    case.expected(lane as u32, flags),
                    "lane {lane}, pipeline flags {flags}, {case:?}"
                );
            }
            assert_eq!(result[LANES], [0xcccccccc; 4], "output guard");
        }
    }
}

struct Harness(Arc<StateObject>);

impl Harness {
    fn new(desc: StateObjectDesc) -> Self {
        let state = StateObject::new(desc).expect("native ray state");
        let p = state.pipeline.as_ref().unwrap();
        assert_eq!(p.producer, dxil_metal::ShaderProducer::NativeDxil.as_str());
        assert_eq!(p.shader_keys.len(), 1);
        assert!(p.vft.is_none() && p.ift.is_none());
        Self(state)
    }

    fn id(&self, name: &str) -> [u8; 32] {
        *self.0.shader_identifier(name).unwrap().as_bytes()
    }

    fn bind(
        &self,
        alloc: &CommandAllocator,
        list: &mut CommandList,
        tables: &Tables,
        out: &Buffer,
        case: Case,
    ) -> Result<(), String> {
        list.begin(alloc)?;
        list.set_raytracing_pipeline(self.0.clone());
        list.set_descriptor_heaps(tables.heap.gpu_base, 0);
        list.compute_root
            .set_root_signature(self.0.desc.global_rs.clone().unwrap())?;
        list.compute_root.set_table(0, tables.heap.gpu_base)?;
        list.compute_root.set_descriptor(1, out.gpuAddress())?;
        list.compute_root.set_constants(2, 0, &case.globals())?;
        Ok(())
    }

    fn dispatch(
        &self,
        alloc: &CommandAllocator,
        list: &mut CommandList,
        tables: &Tables,
        case: Case,
        edit: impl FnOnce(&mut DispatchRaysDesc),
    ) -> Result<Vec<[u32; 4]>, String> {
        let sbt = shared(&tables.bytes);
        let out = shared(&[0xcc; 16 * (LANES + 1)]);
        let mut dr = Tables::ranges(sbt.gpuAddress());
        edit(&mut dr);
        self.bind(alloc, list, tables, &out, case)?;
        list.dispatch_rays(&dr)?;
        submit_and_wait(list);
        self.0.check_dispatch_status()?;
        unsafe {
            Ok(std::slice::from_raw_parts(out.contents().as_ptr().cast(), LANES + 1).to_vec())
        }
    }
}
