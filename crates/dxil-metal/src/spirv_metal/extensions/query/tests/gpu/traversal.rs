use super::*;

impl Gpu {
    fn compute(&self, stage: &Stage) -> ComputePipeline {
        let desc = MTL4ComputePipelineDescriptor::new();
        desc.setComputeFunctionDescriptor(Some(&stage.function));
        let options = MTL4PipelineOptions::new();
        options.setShaderValidation(MTLShaderValidation::Enabled);
        desc.setOptions(Some(&options));
        let pipeline = self.pipelines.compute_pipeline(None, &desc).unwrap();
        assert_eq!(
            unsafe { pipeline.shaderValidation() },
            MTLShaderValidation::Enabled
        );
        pipeline
    }

    fn dispatch(&self, stage: &Stage, pipeline: &ComputePipeline, table: &Table, width: usize) {
        let size = |width| MTLSize {
            width,
            height: 1,
            depth: 1,
        };
        self.submit(|cb| {
            let enc = cb.computeCommandEncoder().unwrap();
            enc.setComputePipelineState(pipeline);
            enc.setArgumentTable(Some(table));
            for m in stage.reflection["threadgroup_memory"].as_array().unwrap() {
                unsafe {
                    enc.setThreadgroupMemoryLength_atIndex(
                        m["length"].as_u64().unwrap() as usize,
                        m["index"].as_u64().unwrap() as usize,
                    );
                }
            }
            enc.dispatchThreadgroups_threadsPerThreadgroup(size(1), size(width));
            enc.endEncoding();
        });
    }
}

const CANARY: u32 = 0xd3adcafe;
const TAG: u32 = 137;
const FWD: [[f32; 3]; 4] = [[2., 0., 0.], [0., 4., 0.], [0., 0., 2.], [3., 5., 7.]];
const INV: [[f32; 3]; 4] = [
    [0.5, 0., 0.],
    [0., 0.25, 0.],
    [0., 0., 0.5],
    [-1.5, -1.25, -3.5],
];

fn scenes(gpu: &Gpu) -> (Buffer, Buffer, Vec<Instance>) {
    // Only primitive 1 of geometry 1 is on the ray. Its winding is back
    // facing from +Z travel. A different, hidden instance keeps ordinal 0.
    let away = [[4., 5., 0.], [5., 5., 0.], [4., 6., 0.]];
    let local = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]];
    let tri = gpu.triangles(&[&away, &[away, local].concat()], false);
    let aabb = gpu.boxes();
    let make = |mask, flags, blas_resource_id| Instance {
        transform: [[2., 0., 0., 3.], [0., 4., 0., 5.], [0., 0., 2., 7.]],
        custom_index: 0x345678 + u32::from(mask),
        mask,
        flags,
        sbt_offset: 0xfedcba - u32::from(mask),
        blas_resource_id,
    };
    let instances = vec![
        make(0, 0, tri),
        make(1, 0, tri),
        make(2, 0, aabb),
        make(4, 2 | 4, tri),
        make(8, 4, aabb),
        make(16, 1, tri),
        make(
            32,
            8,
            gpu.triangles(&[&away, &[away, local].concat()], true),
        ),
    ];
    let mut other = instances[1];
    other.transform[2][3] = 9.;
    (gpu.scene(&instances), gpu.scene(&[other]), instances)
}

// Ordinal 0 means no intersection in these expected records. A case with
// mask 6 hits an opaque triangle and a box. This specifically checks this
// compiler's allowed triangle-first order and first-wins tie choice.
struct Case {
    label: &'static str,
    mask: u32,
    flags: u32,
    action: u32,
    candidate: usize,
    committed: usize,
    min: f32,
    max: f32,
    t: f32,
    stationary: bool,
}

fn case(
    label: &'static str,
    mask: u32,
    flags: u32,
    action: u32,
    candidate: usize,
    committed: usize,
) -> Case {
    Case {
        label,
        mask,
        flags,
        action,
        candidate,
        committed,
        min: 0.25,
        max: 10.,
        t: 2.5,
        stationary: false,
    }
}

fn cases() -> Vec<Case> {
    vec![
        case("confirm", 1, 0, 0, 1, 1),
        case("ignore", 1, 0, 1, 1, 0),
        case("terminate", 1, 0, 2, 1, 0),
        case("terminate after confirm", 1, 0, 3, 1, 1),
        case("accept first triangle", 1, 4, 0, 1, 1),
        case("mask low byte", 0xffff_ff01, 0, 0, 1, 1),
        case("mask miss", 0x100, 0, 0, 0, 0),
        case("force opaque", 1, 1, 0, 0, 1),
        case("instance opaque and flipped", 4, 0, 0, 0, 3),
        case("force candidate over instance", 4, 2, 0, 3, 3),
        case("instance nonopaque over geometry", 32, 0, 0, 6, 6),
        case("cull opaque", 4, 64, 0, 0, 0),
        case("cull nonopaque", 1, 128, 0, 0, 0),
        case("cull back", 1, 16, 0, 0, 0),
        case("cull front", 4, 32, 0, 0, 0),
        case("disable culling", 16, 16, 0, 5, 5),
        case("skip triangles", 1, 256, 0, 0, 0),
        case("skip boxes", 2, 512, 0, 0, 0),
        case("no second search", 1, 512, 0, 1, 1),
        Case {
            min: 3.,
            ..case("triangle at lower", 1, 0, 0, 0, 0)
        },
        Case {
            max: 3.,
            ..case("triangle at upper", 1, 0, 0, 0, 0)
        },
        case("generate", 2, 0, 0, 2, 2),
        case("generate decreasing distances", 2, 0, 4, 2, 2),
        case("ignore box", 2, 0, 1, 2, 0),
        case("terminate after generate", 2, 0, 3, 2, 2),
        case("opaque box", 8, 0, 0, 4, 4),
        case("force opaque box", 2, 1, 0, 2, 2),
        case("force nonopaque box", 8, 2, 0, 4, 4),
        case("cull opaque box", 8, 64, 0, 0, 0),
        case("cull nonopaque box", 2, 128, 0, 0, 0),
        case("only boxes", 2, 256, 0, 2, 2),
        case("accept first box", 2, 4, 0, 2, 2),
        Case {
            min: 4.,
            t: 4.,
            ..case("box at lower", 2, 0, 0, 2, 2)
        },
        Case {
            max: 2.,
            t: 2.,
            ..case("box at upper", 2, 0, 0, 2, 2)
        },
        Case {
            min: 3.,
            max: 3.,
            t: 3.,
            ..case("point interval", 2, 0, 0, 2, 2)
        },
        Case {
            stationary: true,
            ..case("stationary inside box", 2, 0, 0, 2, 2)
        },
        case("nearer box replaces triangle", 6, 0, 0, 2, 2),
        case("ignore box after triangle", 6, 0, 1, 2, 3),
        case("terminate with triangle saved", 6, 0, 2, 2, 3),
        Case {
            t: 3.,
            ..case("tie keeps triangle", 6, 0, 0, 2, 3)
        },
        case("first hit stops before box", 6, 4, 0, 0, 3),
    ]
}

type Record = [u32; 4];

fn xyz([x, y, z]: [f32; 3], w: u32) -> Record {
    [x.to_bits(), y.to_bits(), z.to_bits(), w]
}
fn kind(ordinal: usize) -> u32 {
    match ordinal {
        0 => 0,
        2 | 4 => 2,
        _ => 1,
    }
}

impl Case {
    fn origin(&self) -> [f32; 3] {
        [3.5, 6.5, if self.stationary { 7. } else { 1. }]
    }
    fn direction(&self) -> [f32; 3] {
        [0., 0., if self.stationary { 0. } else { 2. }]
    }
    fn params(&self) -> [Record; 4] {
        let reports = if self.action == 4 {
            [3.75, 3., self.t, 0.]
        } else {
            [self.t, 0., 0., 0.]
        };
        [
            xyz(self.origin(), self.min.to_bits()),
            xyz(self.direction(), self.max.to_bits()),
            [self.flags, self.mask, self.action, TAG],
            reports.map(f32::to_bits),
        ]
    }

    fn expected(&self, lane: u32, instances: &[Instance]) -> [Record; 32] {
        let mut r = [[CANARY; 4]; 32];
        let tri = |o| u32::from(kind(o) == 1);
        let front = |o: usize| u32::from(instances[o].flags & 2 != 0);
        let mut object = [Record::default(); 10];
        object[0] = xyz([0.25, 0.375, if self.stationary { 0. } else { -3. }], 0);
        object[1] = xyz([0., 0., if self.stationary { 0. } else { 1. }], 0);
        for (dst, col) in object[2..].iter_mut().zip(FWD.into_iter().chain(INV)) {
            *dst = xyz(col, 0);
        }
        let (c, h) = (self.candidate, self.committed);
        let visits = u32::from(c != 0);
        let t = if kind(h) == 1 { 3. } else { self.t };
        r[0] = [self.flags, self.min.to_bits(), 0, TAG];
        r[1] = xyz(self.origin(), lane);
        r[2] = xyz(self.direction(), lane);
        if c != 0 {
            let candidate_type = kind(c) - 1;
            r[3] = [
                candidate_type,
                c as u32,
                instances[c].custom_index,
                instances[c].sbt_offset,
            ];
            r[4] = [tri(c), tri(c), u32::from(self.mask == 6), visits];
            r[5..15].copy_from_slice(&object);
            r[15] = if kind(c) == 1 {
                [
                    front(c),
                    3f32.to_bits(),
                    0.25f32.to_bits(),
                    0.375f32.to_bits(),
                ]
            } else {
                let opaque =
                    self.flags & 1 != 0 || (self.flags & 2 == 0 && instances[c].flags & 4 != 0);
                [opaque.into(), 0, 0, 0]
            };
            if self.action != 1 && self.action != 2 {
                r[16] = [
                    kind(h),
                    t.to_bits(),
                    instances[h].custom_index,
                    candidate_type,
                ];
            }
        }
        let other = u32::from(!self.stationary && self.min < 4. && 4. < self.max);
        r[17] = [visits, kind(h), other, TAG + kind(h) + 1 - lane];
        if h != 0 {
            r[18] = [
                h as u32,
                instances[h].custom_index,
                instances[h].sbt_offset,
                t.to_bits(),
            ];
            r[19] = [tri(h), tri(h), 0, 0];
            r[20..30].copy_from_slice(&object);
            if kind(h) == 1 {
                r[30] = [front(h), 0.25f32.to_bits(), 0.375f32.to_bits(), 0];
            }
        }
        r[31] = [0, 0, 0, 1];
        r
    }
}

#[test]
#[ignore = "requires DXC, spirv-val, Apple tools and a ray-tracing GPU"]
fn core_operations() {
    round_trip(
        |b| {
            // Finish constructing this authored SPIR-V fixture. DXC cannot
            // infer SkipTriangles/SkipAABBs from a run-time uniform. Declare
            // their capability explicitly before spirv-val and import. Keep
            // every instruction from DXC, and leave external modules alone.
            let path = b.compile_hlsl("cs_6_5", "main");
            let mut words = crate::spirv_metal::spv::words(&fs::read(path).unwrap()).unwrap();
            let cap = spirv::Capability::RayTraversalPrimitiveCullingKHR as u32;
            if !instructions(&words).any(|(_, op, w)| op == Some(Op::Capability) && w[1..] == [cap])
            {
                let mut declaration = vec![];
                import::put(&mut declaration, Op::Capability, &[cap]);
                words.splice(5..5, declaration);
                eprintln!("declared RayTraversalPrimitiveCullingKHR for authored dynamic flags");
            }
            let file = b.dir.join("dynamic-culling.spv");
            fs::write(&file, super::super::fixture::bytes(&words)).unwrap();
            for (label, optimize) in [("optimized", true), ("unoptimized", false)] {
                let mut opts = ShaderOptions {
                    optimize,
                    ..Default::default()
                };
                opts.bindings.slots.insert((2, 3), MetalSlot::Buffer(12));
                opts.bindings.slots.insert((2, 4), MetalSlot::Buffer(3));
                b.spv(label, &file, false, opts);
            }
        },
        |gpu, stages| {
            let (scene, other, instances) = scenes(gpu);
            for (label, stage) in stages {
                let r = stage.contract();
                assert!(!r.ray_tracing_from_render && !r.device_addresses && r.reads_sbt_offset);
                assert_eq!(
                    r.descriptors,
                    [
                        Descriptor {
                            set: 2,
                            binding: 3,
                            buffer: 12
                        },
                        Descriptor {
                            set: 2,
                            binding: 4,
                            buffer: 3
                        }
                    ]
                );
                let pipeline = gpu.compute(stage);
                let table = gpu.table();
                bind(&table, stage.slot(2, 3), &scene);
                bind(&table, stage.slot(2, 4), &other);
                let sizes =
                    vec![1024; stage.reflection["sizes_word_count"].as_u64().unwrap() as usize];
                assert_eq!(sizes.len(), 1);
                bind(
                    &table,
                    stage.reflection["sizes_buffer"].as_u64().unwrap() as usize,
                    &gpu.buffer(&sizes),
                );
                assert_eq!(
                    stage.reflection["threadgroup_memory"]
                        .as_array()
                        .unwrap()
                        .len(),
                    1
                );
                for case in cases() {
                    bind(
                        &table,
                        stage.slot(1, 7),
                        &gpu.buffer(case.params().as_flattened()),
                    );
                    let dst = gpu.buffer(&[CANARY; 256]);
                    bind(&table, stage.slot(1, 2), &dst);
                    gpu.dispatch(stage, &pipeline, &table, 2);
                    let words = unsafe {
                        std::slice::from_raw_parts(dst.contents().as_ptr().cast::<Record>(), 64)
                    };
                    eprintln!(
                        "{label} {} visits/status/independent/peer={:?}",
                        case.label, words[17]
                    );
                    for (lane, rows) in words.chunks_exact(32).enumerate() {
                        for (i, (&got, expected)) in rows
                            .iter()
                            .zip(case.expected(lane as u32, &instances))
                            .enumerate()
                        {
                            let mut actual = got;
                            // Only float matrix / transformed vector entries can carry signed zero.
                            if matches!(i,5..=14|20..=29) {
                                for v in &mut actual[..3] {
                                    if *v == (-0f32).to_bits() {
                                        *v = 0;
                                    }
                                }
                            }
                            assert_eq!(actual, expected, "{} lane {lane}, row {i}", case.label);
                        }
                    }
                }
            }
        },
    );
}

#[test]
#[ignore = "requires spirv-val, Apple tools and a ray-tracing GPU"]
fn address_and_helper_calls() {
    use super::super::fixture::{bytes, module, Input};
    round_trip(
        |b| {
            let file = b.dir.join("selector.spv");
            fs::write(&file, super::super::specialized_selector()).unwrap();
            b.spv(
                "specialized-selector",
                &file,
                false,
                ShaderOptions::default(),
            );
            for input in [Input::Descriptor, Input::Pair, Input::Long] {
                for private in [false, true] {
                    let label = format!("{input:?}-private-{private}");
                    let file = b.dir.join(format!("{label}.spv"));
                    fs::write(&file, bytes(&module(input, private))).unwrap();
                    b.spv(&label, &file, false, ShaderOptions::default());
                }
            }
        },
        |gpu, stages| {
            let blas = gpu.triangles(&[&[[-1., -1., 0.], [2., -1., 0.], [-1., 2., 0.]]], false);
            let scenes = [
                gpu.scene(&[instance(blas, 20.)]),
                gpu.scene(&[instance(blas, 5.)]),
            ];
            for (label, stage) in stages {
                let contract = stage.contract();
                let pipeline = gpu.compute(stage);
                for (expected, scene) in scenes.iter().enumerate() {
                    let table = gpu.table();
                    let addr = if contract.device_addresses {
                        assert!(contract.descriptors.is_empty());
                        scene.gpuAddress()
                    } else {
                        assert_eq!(contract.descriptors.len(), 1);
                        bind(&table, stage.slot(4, 7), scene);
                        0
                    };
                    let mut words = [addr as u32, (addr >> 32) as u32, CANARY, CANARY];
                    let dst = gpu.buffer(&words);
                    bind(&table, stage.slot(3, 2), &dst);
                    gpu.dispatch(stage, &pipeline, &table, 1);
                    let got =
                        unsafe { dst.contents().as_ptr().cast::<[u32; 4]>().read_unaligned() };
                    words[2] = expected as u32;
                    eprintln!("{label} committed type={}", got[2]);
                    assert_eq!(got, words);
                }
            }
        },
    );
}

#[test]
#[ignore = "requires DXC, spirv-val, Apple tools and a ray-tracing GPU"]
fn tied_boxes_and_divergent_termination() {
    round_trip(
        |b| b.dxc("boxes", "cs_6_5", "overlapping", ShaderOptions::default()),
        |gpu, stages| {
            let stage = &stages["boxes"];
            let pipeline = gpu.compute(stage);
            let table = gpu.table();
            let i = instance(gpu.boxes(), 3.);
            bind(&table, stage.slot(2, 3), &gpu.scene(&[i, i]));
            let dst = gpu.buffer(&[CANARY; 8]);
            bind(&table, stage.slot(1, 2), &dst);
            bind(
                &table,
                stage.reflection["sizes_buffer"].as_u64().unwrap() as usize,
                &gpu.buffer(&[32]),
            );
            gpu.dispatch(stage, &pipeline, &table, 2);
            let got = unsafe {
                dst.contents()
                    .as_ptr()
                    .cast::<[Record; 2]>()
                    .read_unaligned()
            };
            eprintln!("overlapping boxes seen/first/count/errors={got:?}");
            assert!(got[0][1] < 2 && got[1][1] < 2);
            assert_eq!(got[0], [3, got[0][1], 2, 0]);
            assert_eq!(got[1], [1 << got[1][1], got[1][1], 1, 0]);
        },
    );
}

#[test]
#[ignore = "requires spirv-val, Apple tools and a ray-tracing GPU"]
fn dynamic_query_index() {
    use super::super::fixture::{bytes, indexed};
    round_trip(
        |b| {
            for private in [false, true] {
                let label = format!("indexed-private-{private}");
                let file = b.dir.join(format!("{label}.spv"));
                fs::write(&file, bytes(&indexed(private))).unwrap();
                b.spv(&label, &file, false, ShaderOptions::default());
            }
        },
        |gpu, stages| {
            let blas = gpu.triangles(&[&[[-1., -1., 0.], [2., -1., 0.], [-1., 2., 0.]]], false);
            let scene = gpu.scene(&[instance(blas, 5.)]);
            for (label, stage) in stages {
                let pipeline = gpu.compute(stage);
                let table = gpu.table();
                bind(&table, stage.slot(4, 7), &scene);
                for i in [0, 1] {
                    let dst = gpu.buffer(&[i, 0, CANARY, CANARY]);
                    bind(&table, stage.slot(3, 2), &dst);
                    gpu.dispatch(stage, &pipeline, &table, 1);
                    let got = unsafe { dst.contents().as_ptr().cast::<Record>().read_unaligned() };
                    eprintln!("{label} index={i} visible + 2*masked={}", got[2]);
                    assert_eq!(got, [i, 0, 1, CANARY]);
                }
            }
        },
    );
}

#[test]
#[ignore = "requires DXC, spirv-val, Apple tools and a ray-tracing GPU"]
fn reject_then_continue_and_nearest() {
    round_trip(
        |b| {
            b.dxc(
                "triangles",
                "cs_6_5",
                "continuedTriangles",
                ShaderOptions::default(),
            )
        },
        |gpu, stages| {
            let stage = &stages["triangles"];
            let pipeline = gpu.compute(stage);
            let table = gpu.table();
            let blas = gpu.triangles(&[&[[-1., -1., 0.], [2., -1., 0.], [-1., 2., 0.]]], false);
            bind(
                &table,
                stage.slot(2, 3),
                &gpu.scene(&[instance(blas, 2.), instance(blas, 4.)]),
            );
            let dst = gpu.buffer(&[CANARY; 8]);
            bind(&table, stage.slot(1, 2), &dst);
            bind(
                &table,
                stage.reflection["sizes_buffer"].as_u64().unwrap() as usize,
                &gpu.buffer(&[32]),
            );
            gpu.dispatch(stage, &pipeline, &table, 2);
            let [skip, nearest] = unsafe {
                dst.contents()
                    .as_ptr()
                    .cast::<[Record; 2]>()
                    .read_unaligned()
            };
            eprintln!(
                "triangle first/visits/ordinal/t bits: reject first={skip:?}, closest={nearest:?}"
            );
            assert!(skip[0] < 2);
            let other = 1 - skip[0];
            assert_eq!(
                skip,
                [skip[0], 2, other, (2f32 + 2. * other as f32).to_bits()]
            );
            // A nearer confirmed triangle can prune the farther candidate.
            assert!(nearest[0] < 2 && (1..=2).contains(&nearest[1]));
            assert_eq!(nearest[2..], [0, 2f32.to_bits()]);
        },
    );
}
