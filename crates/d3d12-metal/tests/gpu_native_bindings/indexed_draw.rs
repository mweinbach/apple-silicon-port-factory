//! Sparse tables on both sides of rasterization. The selector buffer
//! changes after submission. The CPU never knows which slots to admit.
use super::*;
use d3d12_metal::{
    mesh::{MeshDesc, MeshPipeline},
    metal::{
        cmdlist::TargetView,
        descriptor::{resource_heap as srv, sampler_heap as samplers},
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::Rect,
};
use dxil_metal::{native::NativeBindings, ShaderStage};
use objc2_metal::MTLCullMode;

#[path = "indexed_draw/constant_rows.rs"]
mod constant_rows;
#[path = "indexed_draw/inert_channels.rs"]
mod inert_channels;
#[path = "indexed_draw/coordinate_clamps.rs"]
mod coordinate_clamps;
#[path = "indexed_draw/distinct_mips.rs"]
mod distinct_mips;
#[path = "indexed_draw/entry_words.rs"]
mod entry_words;
#[path = "indexed_draw/loop_defaults.rs"]
mod loop_defaults;
#[path = "indexed_draw/footprints.rs"]
mod footprints;
#[path = "indexed_draw/fractions.rs"]
mod fractions;
#[path = "indexed_draw/mip_pairs.rs"]
mod mip_pairs;
#[path = "indexed_draw/null_regions.rs"]
mod null_regions;
#[path = "indexed_draw/packed_taps.rs"]
mod packed_taps;
#[path = "indexed_draw/passes.rs"]
mod passes;
#[path = "indexed_draw/suffix.rs"]
mod suffix;
#[path = "indexed_draw/reuse.rs"]
mod reuse;
#[path = "indexed_draw/shared_outputs.rs"]
mod shared_outputs;
#[path = "indexed_draw/vertex.rs"]
mod vertex;
#[path = "indexed_draw/prepared.rs"]
mod prepared;
#[path = "indexed_draw/visibility.rs"]
mod visibility;

const MS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.ms.dxil");
const VS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.vs.dxil");
const PS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.ps.dxil");
const TAIL: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.tail.dxil");
const ITERATION: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.iteration.dxil");
const WORDS_PS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.words.dxil");
const UNPACK: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.unpack.dxil");
const FIELDS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.fields.dxil");
const DEPENDENT: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.dependent.dxil");
const EDGES: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.edges.dxil");
const EXTENTS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.extents.dxil");
const WRAP: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.wrap.dxil");
const STRIDE: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.stride.dxil");
const SECOND_SITE: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.secondsite.dxil");
const RESTART: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.restart.dxil");
const JOIN_ROWS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.joinrows.dxil");
const SPLIT_ROWS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.splitrows.dxil");
const CHANNELS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.channels.dxil");
const DRIFTING: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.drifting.dxil");
const REPLACE_ONE: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.replaceone.dxil");
const MIXED: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.mixed.dxil");
const GROUPS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.groups.dxil");
const RUNS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.runs.dxil");
const REBASED: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.rebased.dxil");
const REPEATED: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.repeated.dxil");
const INDEPENDENT: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.independent.dxil");
const COORDINATES: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.coordinates.dxil");
const LEVELS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.levels.dxil");
const LINES: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.lines.dxil");
const GRADIENTS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.gradients.dxil");
const FILTERED: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.filtered.dxil");
const RAW: usize = 3;
const TILE: usize = 73;
const WORDS: [u32; 4] = [0; 4];

struct Draw {
    rs: Arc<RootSignature>,
    mesh: Arc<MeshPipeline>,
    graphics: Arc<GraphicsPipeline>,
    alloc: CommandAllocator,
    heap: DescriptorHeap,
    samplers: DescriptorHeap,
    jobs: Arc<Resource>,
    streams: [Arc<Resource>; 2],
    a: Arc<Resource>,
    b: Arc<Resource>,
    target: Resource,
    pixels: Resource,
    indirect: Resource,
}

fn mip(n: u32) -> [u8; 40] {
    desc(&[2, 4, 0x1688, 0, n, 1])
}

impl Draw {
    fn new(q: &Queue) -> Self {
        Self::with(q, VS, PS)
    }

    fn with(q: &Queue, vs: &[u8], ps: &[u8]) -> Self {
        Self::with_cut(q, vs, ps, 0)
    }

    fn with_cut(q: &Queue, vs: &[u8], ps: &[u8], strip_cut: u32) -> Self {
        Self::with_argument(
            q,
            vs,
            ps,
            strip_cut,
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
        )
    }

    fn with_argument(q: &Queue, vs: &[u8], ps: &[u8], strip_cut: u32, argument: Param) -> Self {
        Self::with_texture_count(q, vs, ps, strip_cut, argument, 65)
    }

    fn with_texture_count(
        q: &Queue,
        vs: &[u8],
        ps: &[u8],
        strip_cut: u32,
        argument: Param,
        count: u32,
    ) -> Self {
        Self::with_tables(q, vs, ps, strip_cut, argument, count, 1)
    }

    fn with_tables(
        q: &Queue,
        vs: &[u8],
        ps: &[u8],
        strip_cut: u32,
        argument: Param,
        count: u32,
        sampler_count: u32,
    ) -> Self {
        let rs = signature(
            vec![
                argument,
                Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
                Param::DescriptorTable(vec![range(Class::Srv, 0, 2, 65, 2)]),
                Param::DescriptorTable(vec![range(Class::Srv, 0, 1, count, 1)]),
                Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, sampler_count, 0)]),
            ],
            vec![],
        );
        let mut blend = BlendDesc::default();
        blend.RenderTarget[0].RenderTargetWriteMask = 15;
        let raster = RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        };
        let mesh = Arc::new(
            MeshPipeline::new(
                rs.clone(),
                &MeshDesc {
                    amplification: None,
                    mesh: MS,
                    pixel: Some(ps),
                    blend,
                    sample_mask: u32::MAX,
                    raster,
                    depth_stencil: DepthStencilState::default(),
                    rtv_formats: vec![2],
                    dsv_format: 0,
                    sample_count: 1,
                },
                "sparse mesh",
            )
            .unwrap(),
        );
        let graphics = Arc::new(
            GraphicsPipeline::new(
                rs.clone(),
                &GraphicsDesc {
                    vs,
                    ps: Some(ps),
                    blend,
                    sample_mask: u32::MAX,
                    raster,
                    depth_stencil: DepthStencilState::default(),
                    input_layout: vec![],
                    strip_cut,
                    topology_type: 3,
                    rtv_formats: vec![2],
                    dsv_format: 0,
                    sample_count: 1,
                },
                "sparse pixel",
            )
            .unwrap(),
        );
        for shader in [
            &mesh.mesh,
            mesh.pixel.as_ref().unwrap(),
            graphics.ps.as_ref().unwrap(),
        ] {
            assert_eq!(shader.producer, ShaderProducer::NativeDxil);
            let Some(NativeBindings::Dxil(rows)) = &shader.native_bindings else {
                panic!()
            };
            assert_eq!(
                rows.iter()
                    .any(|a| a.indexed_draw == Some(shader.stage) && a.guarded_raw),
                shader.stage == ShaderStage::Mesh || ps == PS
            );
            assert_eq!(
                rows.iter()
                    .any(|a| a.indexed_draw == Some(shader.stage) && a.guarded_texture),
                shader.stage == ShaderStage::Fragment
            );
        }
        // Descriptor tracking can keep Resource addresses for barrier accounting.
        // Allocate published resources before returning the fixture by value.
        let f = Self {
            rs,
            mesh,
            graphics,
            alloc: CommandAllocator::new(ListType::Direct).unwrap(),
            heap: srv::new((TILE + 65) as u32, true, "draw tables").unwrap(),
            samplers: samplers::new(sampler_count, true, "draw sampler").unwrap(),
            jobs: buffer(&[0; 2]).into(),
            streams: [buffer(&[7, 31]).into(), buffer(&[8, 63]).into()],
            a: colors_resource(q, [11., 22.]).into(),
            b: colors_resource(q, [33., 44.]).into(),
            target: texture(2, 1, 2, resource_flags::ALLOW_RENDER_TARGET),
            pixels: buffer(&[GUARD; 128]),
            indirect: buffer(&[0; 32]),
        };
        let raw = desc(&[39, 1, 0x1688, 0, 0, 0, 2, 0, 1]);
        f.write(0, Some(&f.jobs), raw);
        for i in 0..2 {
            f.write(RAW + 7 + i, Some(&f.streams[i]), raw);
        }
        f.write(TILE + 31, Some(&f.a), mip(1));
        f.write(TILE + 63, Some(&f.b), mip(1));
        f.write(TILE + 64, None, mip(0));
        f
    }

    fn dense(&mut self, tile: Entry) {
        // Unmanaged entries follow the original image behind the
        // directory tag. Fill every reachable range, including entries
        // which no invocation in this particular draw selects.
        self.heap = DescriptorHeap::new(
            heap_kind::CBV_SRV_UAV,
            (TILE + 65) as u32,
            true,
            "dense draw",
        )
        .unwrap();
        let raw = desc(&[39, 1, 0x1688, 0, 0, 0, 2, 0, 1]);
        let job = views::srv_entry(Some(&self.jobs), Some(&raw)).unwrap();
        let stream = views::srv_entry(Some(&self.streams[0]), Some(&raw)).unwrap();
        put(&self.heap, 0, job);
        for i in 0..65 {
            put(&self.heap, RAW + i, stream);
            put(&self.heap, TILE + i, tile);
        }
    }

    fn sampler(&self) {
        unsafe {
            samplers::write(
                self.samplers.cpu_base,
                &views::SamplerDesc {
                    address: [3; 3],
                    max_anisotropy: 1,
                    comparison: 1,
                    max_lod: f32::MAX,
                    ..Default::default()
                },
            )
            .unwrap();
        }
    }

    fn write(&self, index: usize, resource: Option<&Resource>, view: [u8; 40]) {
        unsafe {
            srv::write_srv(
                self.heap.cpu_base + index * size_of::<Entry>(),
                resource,
                Some(&view),
            )
            .unwrap();
        }
    }

    fn begin(&self, mesh: bool, width: i32, words: [u32; 4]) -> CommandList {
        self.begin_with(mesh, width, |l| {
            l.gfx_root.set_constants(0, 0, &words).unwrap()
        })
    }

    fn begin_with(
        &self,
        mesh: bool,
        width: i32,
        bind: impl FnOnce(&mut CommandList),
    ) -> CommandList {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&self.alloc).unwrap();
        let tv = TargetView::rtv(&self.target, None).unwrap();
        unsafe { l.clear_rtv(&tv, [-1.; 4], &[]).unwrap() };
        l.set_render_targets(vec![tv], None);
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: width,
            bottom: 2,
        }]);
        if mesh {
            l.set_mesh_pipeline(self.mesh.clone());
        } else {
            l.set_graphics_pipeline(self.graphics.clone());
            l.gfx.topology = 4;
        }
        l.set_descriptor_heaps(self.heap.gpu_base, self.samplers.gpu_base);
        l.gfx_root.set_root_signature(self.rs.clone()).unwrap();
        bind(&mut l);
        for (param, index) in [(1, 0), (2, RAW - 2), (3, TILE - 1)] {
            l.gfx_root
                .set_table(
                    param,
                    self.heap.gpu_base + (index * size_of::<Entry>()) as u64,
                )
                .unwrap();
        }
        l.gfx_root.set_table(4, self.samplers.gpu_base).unwrap();
        l
    }

    fn end(&self, mut l: CommandList) -> CommandList {
        l.barrier();
        l.copy_texture_region(
            CopyLoc::Footprint(&self.pixels, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(&self.target, 0),
            None,
        )
        .unwrap();
        l.close().unwrap();
        l
    }

    fn direct(&self, mesh: bool, width: i32, words: [u32; 4]) -> CommandList {
        let mut l = self.begin(mesh, width, words);
        if mesh {
            l.dispatch_mesh(1, 1, 1).unwrap();
        } else {
            l.draw(3, 1, 0, 0).unwrap();
        }
        self.end(l)
    }

    fn indirect(&self, mesh: bool) -> CommandList {
        use d3d12_metal::metal::encstats;
        use std::sync::atomic::Ordering::Relaxed;

        let mut l = self.begin(mesh, 4, [0, 99, 0, 0]);
        let work = if mesh { arg::DISPATCH_MESH } else { arg::DRAW };
        let layout =
            IndirectLayout::new(32, &[(arg::CONSTANT, [0, 0, 4]), (work, [0; 3])]).unwrap();
        let before = encstats::c::ei_icb.load(Relaxed);
        l.execute_indirect(
            &layout,
            2,
            self.indirect.gpu_va,
            None,
            Some(self.indirect.gpu_va + 64),
        )
        .unwrap();
        if encstats::active() {
            let checked = !mesh
                && matches!(&self.graphics.vs.native_bindings,
                Some(NativeBindings::Dxil(rows)) if rows.iter().any(|a| a.indexed_draw.is_some()));
            let count = encstats::c::ei_icb.load(Relaxed) - before;
            eprintln!("indexed indirect mesh={mesh} checked_vertex={checked} ICB count={count}");
            if checked {
                assert_eq!(count, 0);
            }
        }
        self.end(l)
    }

    fn submit(
        &self,
        q: &Queue,
        l: CommandList,
        jobs: [u32; 2],
        indirect: Option<(bool, u32)>,
        expected: Option<&str>,
    ) {
        self.submit_with(q, l, jobs, expected, || {
            if let Some((mesh, count)) = indirect {
                let work = if mesh { [1, 1, 1, 0] } else { [3, 1, 0, 0] };
                write(
                    &self.indirect,
                    &[
                        [0, 0, 0, 1].as_slice(),
                        &work,
                        &[1, 0, 0, 2],
                        &work,
                        &[count],
                    ]
                    .concat(),
                );
            }
        });
    }

    fn submit_with(
        &self,
        q: &Queue,
        mut l: CommandList,
        jobs: [u32; 2],
        expected: Option<&str>,
        publish: impl FnOnce(),
    ) {
        write(&self.jobs, &[65; 2]);
        write(&self.indirect, &[0; 32]);
        write(&self.pixels, &[GUARD; 128]);
        let mut batch = q.begin_prepare(0);
        q.prepare_list(&mut batch, &mut l, 0);
        let start = Fence::new(0).unwrap();
        let end = Fence::new(0).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        q.wait(&start, 1);
        let result = q.try_submit_prepared_with_native_fault(batch, move |e| {
            let _ = tx.send(e);
        });
        q.signal(&end, 1);
        write(&self.jobs, &jobs);
        publish();
        start.signal_cpu(1);
        result.unwrap();
        assert!(end.wait_cpu(1, 30000));
        match (expected, rx.try_recv().ok()) {
            (None, None) => (),
            (Some(why), Some(e)) if e.contains(why) => eprintln!("{e}"),
            pair => panic!("expected and observed draw failure {pair:?}"),
        }
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
    }

    fn expect(&self, row: [[f32; 4]; 4]) {
        let words = read::<128>(&self.pixels);
        for (y, line) in words.chunks_exact(64).enumerate() {
            for (x, pixel) in row.iter().enumerate() {
                let actual: [u32; 4] = line[4 * x..4 * x + 4].try_into().unwrap();
                assert_eq!(actual.map(f32::from_bits), *pixel, "pixel ({x},{y})");
            }
            assert_eq!(&line[16..], &[GUARD; 48]);
        }
    }
}

pub(super) fn run(q: &Queue) {
    let f = Draw::new(q);
    // Publish the immutable sampler before recording its argument table.
    // Its heap slot remains mutable until submission.
    f.sampler();
    let l = f.direct(true, 4, WORDS);
    unsafe { samplers::failed_write(f.samplers.cpu_base) };
    rejected(q, &l, "Sampler");
    f.sampler();
    // Repair the closed list and publish the right-hand neighbor late.
    f.write(TILE + 32, Some(&f.b), mip(1));
    let jobs = [7, 8];
    let clear = [-1.; 4];
    let expected = [
        [11., 22., 11., 2.],
        [33., 22., 33., 2.],
        [11., 22., 22., 2.],
        [33., 22., 44., 2.],
    ];
    for (mesh, l) in [(true, l), (false, f.direct(false, 4, WORDS))] {
        f.submit(q, l, jobs, None, None);
        f.expect(expected);
        // Only even pixels survive, but the discarded neighbors contribute.
        f.submit(q, f.direct(mesh, 4, [0, 0, 1, 0]), jobs, None, None);
        f.expect([[11., 22., 11., 2.], clear, [11., 22., 22., 2.], clear]);
        f.submit(q, f.direct(mesh, 1, WORDS), jobs, None, None);
        f.expect([[11., 22., 11., 2.], clear, clear, clear]);
        f.submit(q, f.indirect(mesh), jobs, Some((mesh, 2)), None);
        f.expect([
            [11., 22., 11., 3.],
            [33., 22., 33., 3.],
            [33., -33., 44., 4.],
            [0., -33., 0., 2.],
        ]);
        f.submit(q, f.indirect(mesh), [9, 9], Some((mesh, 0)), None);
        f.expect([clear; 4]);
        f.submit(
            q,
            f.indirect(mesh),
            [7, 9],
            Some((mesh, 2)),
            Some("raw SRV t9"),
        );
    }
    // Rebase the ordinary mesh or vertex job read into an interval checked
    // by the pixel stage. No pixel selects this slot. The earlier stage
    // has no conditional check on jobs and still needs a real write.
    for (mesh, slot) in [(true, TILE + 13), (false, RAW + 13)] {
        let mut l = f.begin(mesh, 4, WORDS);
        l.gfx_root
            .set_table(1, f.heap.gpu_base + (slot * size_of::<Entry>()) as u64)
            .unwrap();
        if mesh {
            l.dispatch_mesh(1, 1, 1).unwrap();
        } else {
            l.draw(3, 1, 0, 0).unwrap();
        }
        let l = f.end(l);
        rejected(q, &l, "missing write in checked SRV range");
        f.write(slot, None, mip(0));
        rejected(q, &l, "incompatible indexed raw null");
        f.write(
            slot,
            Some(&f.jobs),
            desc(&[39, 1, 0x1688, 0, 0, 0, 2, 0, 1]),
        );
        f.submit(q, l, jobs, None, None);
        f.expect(expected);
    }
    eprintln!("checked and repaired ordinary vertex and mesh reads inside pixel SRV ranges");
    f.submit(
        q,
        f.direct(true, 4, WORDS),
        [9, 8],
        None,
        Some("native mesh"),
    );
    f.submit(
        q,
        f.direct(true, 4, [1, 1, 0, 0]),
        jobs,
        None,
        Some("outside the checked range"),
    );
    // The right neighbor alone selects the hole. Its own stores are
    // suppressed, so the covered left lane must publish the rejection.
    for (width, mode) in [(1, 0), (4, 1)] {
        f.submit(
            q,
            f.direct(true, width, [0, 1, mode, 0]),
            jobs,
            None,
            Some("texture SRV t33"),
        );
    }
    f.submit(q, f.direct(true, 4, [0, 1, 2, 0]), jobs, None, None);
    f.expect([
        [33., 0., 0., 1.],
        [7., 8., 9., 10.],
        [44., 0., 0., 1.],
        [7., 8., 9., 10.],
    ]);
    for (owner, view, why) in [
        (None, desc(&[42, 4, 0x1688, 0, 0, 1]), "compatible null"),
        (Some(&f.target), mip(0), "overlapping texture"),
    ] {
        f.write(TILE + 33, owner, view);
        f.submit(q, f.direct(true, 4, [0, 1, 0, 0]), jobs, None, Some(why));
    }
    let retired = colors_resource(q, [55., 66.]);
    f.write(TILE + 33, Some(&retired), mip(1));
    let l = f.direct(true, 4, [0, 1, 0, 0]);
    retired.retire_native_access();
    f.submit(q, l, jobs, None, Some("released"));
    reuse::run(q, &f);
    passes::run(q);
    terminal(q);
    repeated_reads(q);
    suffix::run(q);
    rebased_reads(q);
    page_runs(q);
    page_groups(q);
    mixed_page_group(q);
    joined_page_groups(q);
    channel_vectors(q);
    inert_channels::run(q);
    repeat_levels(q);
    mip_extents(q);
    distinct_mips::run(q);
    shared_outputs::run(q);
    joined_reads(q);
    dependent_reads(q);
    structured_fields(q);
    unpack_fields(q);
    constant_words(q);
    gradient_lines(q);
    linear_mips(q);
    footprints::run(q);
    explicit_levels(q);
    coordinate_casts(q);
    fractions::run(q);
    null_regions::run(q);
    mip_pairs::run(q);
    constant_cbv(q);
    entry_words::run(q);
    constant_rows::run(q);
    coordinate_clamps::run(q);
    loop_defaults::run(q);
    visibility::run(q);
    prepared::run(q);
    quad_read_iterations(q);
    independent_loops(q);
    vertex::run(q);
}

// Two constant mips make the reference independent of spatial and
// border filtering. At 1/256 of a level even a one-step mip error is
// visible in the R32 result. Check the full view, a subview and null.
fn constant_mips(q: &Queue, f: &Draw) -> Resource {
    let tex = colors_resource(q, [40., 40.]);
    let src = buffer(&[8.0f32.to_bits(); 128]);
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&f.alloc).unwrap();
    l.copy_texture_region(
        CopyLoc::Subresource(&tex, 0),
        [0; 3],
        CopyLoc::Footprint(&src, footprint(4, 2)),
        None,
    )
    .unwrap();
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    tex
}

// Each of the four explicit gradients spans 2, 4, 4 or 8 base
// texels. A two-tap horizontal line halves the requested mip scale.
// Distinct constant colors make the exact mip weight visible, even
// one 256th of a mip away from an endpoint.
fn linear_mips(q: &Queue) {
    let f = Draw::with(q, VS, LINES);
    let tex = constant_mips(q, &f);
    let full = desc(&[2, 4, 0x1688, 0, 0, 2]);
    f.write(TILE + 31, Some(&tex), full);
    for (filter, max_anisotropy, lod) in [
        (0x15, 1, [1.0f32, 2., 2., 3.]),
        (0x55, 2, [0.0, 1., 1., 2.]),
    ] {
        for (bias, min_lod, max_lod) in [
            (-1.25f32, 0.0f32, f32::MAX),
            (-1. / 256., 0., 1.),
            (0., 0., f32::MAX),
            (1. / 256., 0., f32::MAX),
            (0.5, 0., 1.),
            (-0.5, 0.25, 0.75),
        ] {
            unsafe {
                samplers::write(
                    f.samplers.cpu_base,
                    &views::SamplerDesc {
                        filter,
                        address: [3; 3],
                        max_anisotropy,
                        comparison: 1,
                        mip_lod_bias: bias,
                        min_lod,
                        max_lod,
                        ..Default::default()
                    },
                )
                .unwrap();
            }
            let a = lod.map(|l| 8. + 32. * (l + bias).clamp(min_lod, max_lod).min(1.));
            for mesh in [false, true] {
                for (second, view, b) in [
                    (Some(&tex), full, a),
                    (Some(&tex), mip(1), [40.; 4]),
                    (None, mip(0), [0.; 4]),
                ] {
                    let draw = f.direct(mesh, 4, WORDS);
                    f.write(TILE + 32, second, view);
                    f.submit(q, draw, [7, 8], None, None);
                    f.expect([a, b, a, b]);
                }
            }
        }
    }
}

fn explicit_levels(q: &Queue) {
    let f = Draw::with(q, VS, LEVELS);
    let tex = constant_mips(q, &f);
    let full = desc(&[2, 4, 0x1688, 0, 0, 2]);
    f.write(TILE + 31, Some(&tex), full);
    for bias in [-0.25f32, 0.0, 0.25] {
        unsafe {
            samplers::write(
                f.samplers.cpu_base,
                &views::SamplerDesc {
                    filter: 0x15,
                    address: [3; 3],
                    max_anisotropy: 1,
                    comparison: 1,
                    mip_lod_bias: bias,
                    max_lod: f32::MAX,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let value = |level: f32| 8. + 32. * (level + bias).clamp(0., 1.);
        for mesh in [false, true] {
            for (level, second, view, other) in [
                (0.5f32 + 1. / 256., Some(&tex), full, None),
                (1. / 256., Some(&tex), mip(1), Some([40., 40., 40., 80.])),
                (1. - 1. / 256., None, mip(0), Some([0.; 4])),
            ] {
                let draw = f.direct(mesh, 4, [0, 0, level.to_bits(), 0]);
                f.write(TILE + 32, second, view);
                f.submit(q, draw, [7, 8], None, None);
                let a = [value(level), value(0.5), 8., 40. + value(0.)];
                let b = other.unwrap_or(a);
                f.expect([a, b, a, b]);
            }
        }
    }

    // D3D11.3 7.18. Clamp with min(MaxLOD, requested) first, so
    // NaN selects the upper limit. Use exact 1/64 endpoints, including
    // a zero-width interval. With point mips an exact tie rounds up.
    f.write(TILE + 32, None, mip(0));
    for (filter, min_lod, max_lod) in [
        (0x14, 0.0f32, 1.0f32),
        (0x15, 0.25, 0.75),
        (0x15, 0.5, 0.5),
        (0x15, 2., 3.),
    ] {
        unsafe {
            samplers::write(
                f.samplers.cpu_base,
                &views::SamplerDesc {
                    filter,
                    address: [3; 3],
                    max_anisotropy: 1,
                    comparison: 1,
                    min_lod,
                    max_lod,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let value = |level: f32| {
            let mip = level.min(max_lod).max(min_lod).min(1.);
            if filter == 0x14 {
                if mip >= 0.5 {
                    40.
                } else {
                    8.
                }
            } else {
                8. + 32. * mip
            }
        };
        for level in [
            f32::NEG_INFINITY,
            min_lod,
            0.5 - 1. / 256.,
            0.5,
            0.5 + 1. / 256.,
            max_lod,
            f32::INFINITY,
            f32::NAN,
        ] {
            let draw = f.direct(false, 4, [0, 0, level.to_bits(), 0]);
            f.submit(q, draw, [7, 8], None, None);
            let a = [value(level), value(0.5), value(-2.), value(15.) + value(0.)];
            f.expect([a, [0.; 4], a, [0.; 4]]);
        }
    }
}

fn constant_cbv(q: &Queue) {
    let f = Draw::with_argument(q, VS, COORDINATES, 0, root(RootDescriptorKind::Cbv, 0));
    f.sampler();
    f.write(TILE + 32, Some(&f.a), mip(1));
    let cb = buffer(&[0; 4]);
    for mesh in [false, true] {
        let draw = |va| {
            let mut l = f.begin_with(mesh, 4, |l| l.gfx_root.set_descriptor(0, va).unwrap());
            if mesh {
                l.dispatch_mesh(1, 1, 1).unwrap();
            } else {
                l.draw(3, 1, 0, 0).unwrap();
            }
            f.end(l)
        };
        for va in [0, cb.gpu_va + 1] {
            rejected(q, &draw(va), "null or misaligned root address");
        }
        for (level, factor, z, w) in [(1.25_f32, 1.5_f32, 1., 3.), (0.75, 4., 0., 8.)] {
            let list = draw(cb.gpu_va);
            // Same descriptor, fresh contents after recording.
            write(&cb, &[0, 0, level.to_bits(), factor.to_bits()]);
            f.submit(q, list, [7, 8], None, None);
            f.expect([
                [0., 0., z, w],
                [0., 0., z, w],
                [1., 0., z, w],
                [1., 1., z, w],
            ]);
        }
    }
}

/// The four pixel centers map to x = 1/4, 3/4, 5/4 and 7/4 on
/// this two-texel view. The sampled mip count is one. The last output
/// checks the backend's full unsigned conversion including exceptional
/// inputs, independently of the bounded coordinate expressions.
fn coordinate_casts(q: &Queue) {
    let f = Draw::with(q, VS, COORDINATES);
    f.sampler();
    for mesh in [false, true] {
        for (level, factor, z, w) in [
            (1.25_f32, 1.5_f32, 1., 3.),
            (0.75, -1., 0., 0.),
            (f32::NAN, f32::NAN, 0., 0.),
            (f32::INFINITY, f32::INFINITY, 1., 65535.),
            (f32::NEG_INFINITY, 2147483648., 0., 65535.),
        ] {
            let words = [0, 0, level.to_bits(), factor.to_bits()];
            let row = [
                [0., 0., z, w],
                [0., 0., z, w],
                [1., 0., z, w],
                [1., 1., z, w],
            ];
            for bound in [true, false] {
                let list = f.direct(mesh, 4, words);
                f.write(TILE + 32, bound.then_some(&f.a), mip(1));
                f.submit(q, list, [7, 8], None, None);
                f.expect(if bound {
                    row
                } else {
                    [row[0], [0.; 4], row[2], [0.; 4]]
                });
            }
        }
    }
}

/// A single visible mip contains 0 and 48. For the four pixel centers
/// the bilinear weights are 0, 1/4, 3/4 and 1. The two samples sit 1/4
/// of a row either side of the center, and four add the pair at 3/4.
/// With a two-tap limit the four-texel span instead samples at +/-1/2.
fn gradient_lines(q: &Queue) {
    let f = Draw::with(q, VS, LINES);
    let row = colors_resource(q, [0., 48.]);
    f.write(TILE + 31, Some(&row), mip(1));
    for limit in [2, 4] {
        unsafe {
            samplers::write(
                f.samplers.cpu_base,
                &views::SamplerDesc {
                    filter: 0x55,
                    address: [3; 3],
                    max_anisotropy: limit,
                    comparison: 1,
                    max_lod: f32::MAX,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let wide = if limit == 2 {
            [18., 24., 24., 30.]
        } else {
            [15., 21., 27., 33.]
        };
        let expected = [
            [0., 6., 6., wide[0]],
            [12., 18., 18., wide[1]],
            [36., 30., 30., wide[2]],
            [48., 42., 42., wide[3]],
        ];
        for mesh in [false, true] {
            for bound in [true, false] {
                let list = f.direct(mesh, 4, WORDS);
                f.write(TILE + 32, bound.then_some(&row), mip(1));
                f.submit(q, list, [7, 8], None, None);
                f.expect(if bound {
                    expected
                } else {
                    [expected[0], [0.; 4], expected[2], [0.; 4]]
                });
            }
        }
    }
}

fn filtered(q: &Queue, tex: &Resource, ps: &[u8]) {
    let f = Draw::with(q, VS, ps);
    unsafe {
        samplers::write(
            f.samplers.cpu_base,
            &views::SamplerDesc {
                filter: 0x15,
                address: [3; 3],
                max_anisotropy: 1,
                comparison: 1,
                max_lod: f32::MAX,
                ..Default::default()
            },
        )
        .unwrap();
    }
    let jobs = [7, 8];
    let half = desc(&[10, 4, 0x1688, 0, 0, 1]);
    let expected = |lo: f32, hi: f32| {
        // Four pixel centers across a two-texel row, clamped before
        // and after the two signed gradient offsets.
        let a = lo + (hi - lo) * 0.25;
        let b = lo + (hi - lo) * 0.75;
        if ps == LEVELS {
            // This view has only one mip, even for the clamped LODs.
            return [
                [lo, lo, lo, lo + b],
                [a, a, a, a + hi],
                [b, b, b, b + hi],
                [hi, hi, hi, hi + hi],
            ];
        }
        [
            [lo, hi, b, lo],
            [a, b, hi, lo],
            [b, a, hi, lo],
            [hi, lo, hi, a],
        ]
    };
    let packed = expected(0.5, 0.50048828125);
    let ordinary = expected(11., 22.);
    for mesh in [false, true] {
        let list = f.direct(mesh, 4, WORDS);
        f.write(TILE + 31, Some(tex), half);
        f.write(TILE + 32, Some(tex), half);
        f.submit(q, list, jobs, None, None);
        f.expect(packed);
        // The same instruction sites now see both payload types, then
        // a written null. All accesses use the final descriptors.
        let list = f.direct(mesh, 4, WORDS);
        f.write(TILE + 32, Some(&f.a), mip(1));
        f.submit(q, list, jobs, None, None);
        f.expect([packed[0], ordinary[1], packed[2], ordinary[3]]);
        let list = f.direct(mesh, 4, WORDS);
        f.write(TILE + 32, None, half);
        f.submit(q, list, jobs, None, None);
        f.expect([packed[0], [0.; 4], packed[2], [0.; 4]]);
    }
}

pub(super) fn half(q: &Queue, tex: &Resource) {
    packed_taps::run(q, tex);
    for ps in [FILTERED, GRADIENTS, LEVELS] {
        filtered(q, tex, ps);
    }
    let mut f = Draw::new(q);
    unsafe {
        samplers::write(
            f.samplers.cpu_base,
            &views::SamplerDesc {
                filter: 0x15,
                address: [3; 3],
                max_anisotropy: 1,
                comparison: 1,
                max_lod: f32::MAX,
                ..Default::default()
            },
        )
        .unwrap();
    }
    let values = [0.5, 0.5001220703125, 0.5003662109375, 0.50048828125];
    let view = desc(&[10, 4, 0x1688, 0, 0, 1]);
    for dense in [false, true] {
        if dense {
            let tile = views::srv_entry(Some(tex), Some(&view)).unwrap();
            f.dense(tile);
            let l = f.direct(false, 4, WORDS);
            put(&f.heap, TILE + 1, [0; 24]);
            rejected(q, &l, "unproven null in checked SRV range");
            put(&f.heap, TILE + 1, tile);
        }
        for mesh in [false, true] {
            let direct = f.direct(mesh, 4, WORDS);
            if !dense {
                f.write(TILE + 31, Some(tex), view);
                f.write(TILE + 32, Some(tex), view);
            }
            f.submit(q, direct, [7, 7], None, None);
            f.expect(values.map(|sample| [0.5, 0., sample, 2.]));
            f.submit(q, f.indirect(mesh), [7, 7], Some((mesh, 2)), None);
            f.expect(std::array::from_fn(|i| {
                [0.5, 0., values[i], if i < 2 { 3. } else { 4. }]
            }));
        }
    }
}

fn independent_loops(q: &Queue) {
    let f = Draw::with(q, VS, INDEPENDENT);
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    let jobs = [7, 8];
    for mesh in [false, true] {
        let check = |width, bias, mode, side, row| {
            f.submit(
                q,
                f.direct(mesh, width, [0, bias, mode, side]),
                jobs,
                None,
                None,
            );
            f.expect(row);
        };
        let clear = [-1.; 4];
        let a = [11., 22., 11., 1.];
        let b = [33., 22., 77., 2.];
        check(
            4,
            0,
            0,
            0,
            [a, b, [11., 22., 44., 3.], [33., 22., 154., 4.]],
        );
        check(4, 0, 2, 0, [a, b, [11., 22., 33., 2.], b]);
        // The scissored neighbor is required for ddx, never for output.
        check(1, 0, 0, 0, [a, clear, clear, clear]);
        let bypass = [33., 22., -2., -3.];
        // A bypassed lane must not consult the unbound post-derivative slot.
        check(
            4,
            0,
            1,
            1,
            [[11., 22., 33., 1.], bypass, [11., 22., 110., 3.], bypass],
        );
        // A bound null is distinct from a missing descriptor.
        check(
            4,
            32,
            0,
            0,
            [
                [33., -33., 33., 1.],
                [0., -33., 0., 2.],
                [33., -33., 110., 3.],
                [0., -33., 0., 4.],
            ],
        );
        for words in [[0, 0, 0, 1], [0, 1, 1, 0]] {
            f.submit(
                q,
                f.direct(mesh, 4, words),
                jobs,
                None,
                Some("texture SRV t33"),
            );
        }
    }
}

fn quad_read_iterations(q: &Queue) {
    let f = Draw::with(q, VS, ITERATION);
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    let jobs = [7, 8];
    let clear = [-1.; 4];
    for mesh in [false, true] {
        // Lane x runs x+1 iterations. Even lanes also read the second
        // column. Both totals feed a derivative after every lane exits.
        let a = [11., 22., 44., -22.];
        f.submit(q, f.direct(mesh, 4, [0; 4]), jobs, None, None);
        f.expect([
            a,
            [55., 0., 44., -22.],
            [66., 88., 44., -88.],
            [110., 0., 44., -88.],
        ]);
        f.submit(q, f.direct(mesh, 1, [0; 4]), jobs, None, None);
        f.expect([a, clear, clear, clear]);
        // t64 is a written null. The odd lanes alternate t64 and t63.
        f.submit(q, f.direct(mesh, 4, [0, 32, 32, 0]), jobs, None, None);
        f.expect([
            [11., 44., 33., -44.],
            [44., 0., 33., -44.],
            [66., 88., 22., -88.],
            [88., 0., 22., -88.],
        ]);
        for width in [1, 4] {
            // An odd lane (only a helper at width one) faults at the
            // first site. The even lane faults at the second site. The
            // earlier site wins even when the lower lane id fails later.
            for (bias, expected) in [(1, "texture SRV t33"), (0, "texture SRV t34")] {
                f.submit(
                    q,
                    f.direct(mesh, width, [0, bias, 3, 0]),
                    jobs,
                    None,
                    Some(expected),
                );
            }
        }
    }
}

fn constant_words(q: &Queue) {
    let f = Draw::with(q, VS, WORDS_PS);
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    // Restrict a larger allocation to five words at byte offset 16.
    // A three-component raw read can straddle the end of this view.
    let words = buffer(&[
        GUARD, GUARD, GUARD, GUARD, 1, 2, 3, 4, 5, GUARD, GUARD, GUARD,
    ]);
    let view = desc(&[39, 1, 0x1688, 0, 4, 0, 5, 0, 1]);
    // A constant pointer can also address a large read-only table.
    // Cross 64 KiB in the view and leave real words beyond its limit.
    let mut large = vec![GUARD; 4 + 16384 + 8];
    large[4 + 16384..4 + 16384 + 5].copy_from_slice(&[6, 7, 8, 9, 10]);
    let wide = buffer(&large);
    let extended = desc(&[39, 1, 0x1688, 0, 4, 0, 16384 + 5, 0, 1]);
    let a = [0., 0., 0., 11.];
    let b = [0., 0., 0., 33.];
    for mesh in [false, true] {
        f.write(RAW + 3, Some(&words), view);
        for (bias, expected) in [
            (
                0,
                [[1., 2., 3., 11.], [3., 4., 5., 33.], [5., 0., 0., 11.], b],
            ),
            (4, [[2., 3., 4., 11.], [4., 5., 0., 33.], a, b]),
            (u32::MAX - 63, [a, b, a, b]),
        ] {
            f.submit(q, f.direct(mesh, 4, [0, bias, 0, 0]), [7, 8], None, None);
            f.expect(expected);
        }
        f.write(RAW + 3, Some(&wide), extended);
        f.submit(q, f.direct(mesh, 4, [0, 65536, 0, 0]), [7, 8], None, None);
        f.expect([[6., 7., 8., 11.], [8., 9., 10., 33.], [10., 0., 0., 11.], b]);
        f.write(RAW + 3, None, view);
        f.submit(q, f.direct(mesh, 4, [0; 4]), [7, 8], None, None);
        f.expect([a, b, a, b]);
    }
}

fn unpack_fields(q: &Queue) {
    let f = Draw::with(q, VS, UNPACK);
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    let view = desc(&[0, 1, 0x1688, 0, 0, 0, 2, 28, 0]);
    // Index one links to the guard record outside the two-element view.
    // An out-of-view initial read supplies index zero for the next lookup.
    let mut words = [GUARD; 21];
    for (i, (rgb, scale, offset, rate)) in [
        (0x203, 4.0f32, 0.5f32, 5.0f32),
        (0x70b, 2.0f32, -1.0f32, 3.0f32),
    ]
    .into_iter()
    .enumerate()
    {
        words[7 * i..7 * i + 7].copy_from_slice(&[
            rgb,
            scale.to_bits(),
            offset.to_bits(),
            i as u32 + 1,
            GUARD,
            rate.to_bits(),
            GUARD,
        ]);
    }
    let records = buffer(&words);
    let jobs = [7, 8];
    for mesh in [false, true] {
        f.write(RAW + 3, Some(&records), view);
        for (bias, values) in [
            (
                0,
                [
                    [12.5, 10., 3., 11.],
                    [21., 21., 0., 33.],
                    [0., 0., 5., 11.],
                    [0., 0., 5., 33.],
                ],
            ),
            (
                u32::MAX,
                [
                    [0., 0., 5., 11.],
                    [12.5, 10., 3., 33.],
                    [21., 21., 0., 11.],
                    [0., 0., 5., 33.],
                ],
            ),
        ] {
            f.submit(q, f.direct(mesh, 4, [0, bias, 0, 0]), jobs, None, None);
            f.expect(values);
        }
        f.write(RAW + 3, None, view);
        f.submit(q, f.direct(mesh, 4, [0; 4]), jobs, None, None);
        let a = [0., 0., 0., 11.];
        let b = [0., 0., 0., 33.];
        f.expect([a, b, a, b]);
    }
}

fn structured_fields(q: &Queue) {
    let f = Draw::with(q, VS, FIELDS);
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    let view = desc(&[0, 1, 0x1688, 0, 0, 0, 2, 28, 0]);
    let mut words = [GUARD; 21];
    for (i, fields) in [[2., 3., 4.], [5., 6., 7.]].into_iter().enumerate() {
        let fields: [f32; 3] = fields;
        words[7 * i + 1] = fields[0].to_bits();
        words[7 * i + 2] = fields[1].to_bits();
        words[7 * i + 5] = fields[2].to_bits();
        words[7 * i + 6] = 8 + i as u32;
    }
    // A third element exists in the allocation but lies outside the SRV.
    let records = buffer(&words);
    let jobs = [7, 8];
    let a = [2., 3., 4., 19.];
    let b = [5., 6., 7., 42.];
    let zero_a = [0., 0., 0., 11.];
    let zero_b = [0., 0., 0., 33.];
    for mesh in [false, true] {
        f.write(RAW + 3, Some(&records), view);
        f.submit(q, f.direct(mesh, 4, [0; 4]), jobs, None, None);
        f.expect([a, b, zero_a, zero_b]);
        // Multiplication of the large element index must not wrap to
        // the first record. The guest's addition itself is uint32.
        f.submit(q, f.direct(mesh, 4, [0, u32::MAX, 0, 0]), jobs, None, None);
        f.expect([zero_a, [2., 3., 4., 41.], [5., 6., 7., 20.], zero_b]);
        f.write(RAW + 3, None, view);
        f.submit(q, f.direct(mesh, 4, [0; 4]), jobs, None, None);
        f.expect([zero_a, zero_b, zero_a, zero_b]);
    }
}

fn dependent_reads(q: &Queue) {
    let f = Draw::with(q, VS, DEPENDENT);
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    let jobs = [7, 8];
    let clear = [-1.; 4];
    for mesh in [false, true] {
        // Bit one of the first red value selects column one for 11 and
        // column zero for 33. The second load always uses a literal offset.
        let a = [11., 22., 22., 11.];
        let b = [33., 44., 33., 11.];
        f.submit(q, f.direct(mesh, 4, [0; 4]), jobs, None, None);
        f.expect([a, b, a, b]);
        f.submit(q, f.direct(mesh, 1, [0; 4]), jobs, None, None);
        f.expect([a, clear, clear, clear]);
        f.submit(q, f.direct(mesh, 4, [0, 32, 0, 0]), jobs, None, None);
        let c = [33., 44., 33., -33.];
        let null = [0., 0., 0., -33.];
        f.expect([c, null, c, null]);
        f.submit(
            q,
            f.direct(mesh, 1, [0, 1, 0, 0]),
            jobs,
            None,
            Some("texture SRV t33"),
        );
    }
}

fn joined_reads(q: &Queue) {
    let f = Draw::with(q, VS, EDGES);
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    let jobs = [7, 8];
    let clear = [-1.; 4];
    for mesh in [false, true] {
        // Only odd lanes replace the selection with a null. The last load
        // must switch back to the original before contributing to ddx.
        let a = [2., 11., 55., 11.];
        let b = [46., 33., 55., 44.];
        f.submit(q, f.direct(mesh, 4, [0, 0, 65, 0]), jobs, None, None);
        f.expect([a, b, a, b]);
        f.submit(q, f.direct(mesh, 1, [0, 0, 65, 0]), jobs, None, None);
        f.expect([a, clear, clear, clear]);
        // A bypass leaves the original selection in place on every path.
        f.submit(q, f.direct(mesh, 4, [0, 32, 0, 0]), jobs, None, None);
        let c = [2., 33., -66., 33.];
        let null = [0., 0., -66., 0.];
        f.expect([c, null, c, null]);
        // The uncovered odd lane alone consults the unwritten slot. It
        // still has to publish the failure through its covered neighbor.
        for width in [1, 4] {
            f.submit(
                q,
                f.direct(mesh, width, [0, 0, 3, 0]),
                jobs,
                None,
                Some("texture SRV t33"),
            );
        }
    }
}

fn mip_extents(q: &Queue) {
    let f = Draw::with(q, VS, EXTENTS);
    f.sampler();
    let odd = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 19,
            Height: 7,
            DepthOrArraySize: 1,
            MipLevels: 5,
            SampleCount: 1,
            Format: 2,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "odd view extents",
    )
    .unwrap();
    // Hand-derived from the guest view. The shader only queries dimensions.
    // The last three levels of the full image have already reached height one.
    let full = [19 + 32 * 7, 9 + 32 * 3, 4 + 32, 2 + 32, 1 + 32];
    let view = &full[1..4];
    let expect = |sizes: &[u32], first: u32, second: u32| {
        let sample = |i: u32| sizes.get(i as usize).copied().unwrap_or(0) as f32;
        [
            sample(0),
            sample(first),
            sample(second),
            (sizes.len() * 1057) as f32,
        ]
    };
    let bounded = desc(&[2, 4, 0x1688, 0, 1, 3]);
    for mesh in [false, true] {
        f.write(TILE + 31, Some(&odd), desc(&[2, 4, 0x1688, 0, 0, 5]));
        for (first, second) in [
            (0, 0),
            (1, 2),
            (2, 3),
            (4, 5),
            (5, 1),
            (31, 32),
            (u32::MAX, 127),
        ] {
            let list = f.direct(mesh, 4, [0, 0, first, second + 1]);
            f.write(TILE + 32, Some(&odd), bounded);
            f.submit(q, list, [7, 8], None, None);
            let a = expect(&full, first, second);
            let b = expect(view, first, second);
            f.expect([a, b, a, b]);
        }
        // One accessible level at the end of a non-square texture has
        // view-relative extent 1x1. Level one is already out of range.
        f.write(TILE + 32, Some(&odd), desc(&[2, 4, 0x1688, 0, 4, 1]));
        f.submit(q, f.direct(mesh, 4, [0, 0, 0, 2]), [7, 8], None, None);
        let a = expect(&full, 0, 1);
        let b = expect(&full[4..], 0, 1);
        f.expect([a, b, a, b]);
        let list = f.direct(mesh, 4, [0, 0, 2, 0]);
        f.write(TILE + 32, None, mip(0));
        f.submit(q, list, [7, 8], None, None);
        let a = expect(&full, 2, 2);
        f.expect([a, [0.; 4], a, [0.; 4]]);
        f.submit(
            q,
            f.direct(mesh, 4, [0, 1, 0, 0]),
            [7, 8],
            None,
            Some("texture SRV t33"),
        );
    }
}

fn repeat_levels(q: &Queue) {
    let jobs = [7, 7];
    // t31 and t33 contain 11,22. t32 contains 33,44. Evaluate
    // both sides of a directory boundary and the leading partial run.
    for (code, left, right, count) in [
        (WRAP, 77., 132., 5.),
        (STRIDE, 55., 88., 3.),
        (SECOND_SITE, 176., 231., 10.),
        (RESTART, 198., 198., 9.),
    ] {
        let f = Draw::with(q, VS, code);
        f.sampler();
        f.write(TILE + 32, Some(&f.b), mip(1));
        f.write(TILE + 33, Some(&f.a), mip(1));
        let (mode, side) = if code == RESTART { (3, 3) } else { (5, 4) };
        for mesh in [false, true] {
            f.submit(q, f.direct(mesh, 4, [0, 31, mode, side]), jobs, None, None);
            let [a, b] = [left, right].map(|r| [r, 0., 0., count]);
            f.expect([a, a, b, b]);
            if code == WRAP {
                // 31 + (UINT_MAX >> 2) must fault on the second iteration.
                f.submit(q,f.direct(mesh,4,[0,31,2,0]),jobs,None,
                    Some("texture SRV t1073741854 space 1, outside the checked range starting at t0 (65 entries)"));
                f.submit(q, f.direct(mesh, 4, [0, 31, 1, 0]), jobs, None, None);
                let [a, b] = [11., 22.].map(|r| [r, 0., 0., 1.]);
                f.expect([a, a, b, b]);
            }
        }
    }
}

fn channel_vectors(q: &Queue) {
    fn upload(q: &Queue, pixels: [u32; 8]) -> Resource {
        let tex = texture(2, 1, 2, 0);
        let src = buffer(&[0; 64]);
        write(&src, &pixels.map(|x| (x as f32).to_bits()));
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.copy_texture_region(
            CopyLoc::Subresource(&tex, 1),
            [0; 3],
            CopyLoc::Footprint(&src, footprint(2, 1)),
            None,
        )
        .unwrap();
        list.close().unwrap();
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        tex
    }

    let pixels = [
        [1, 3, 5, 7, 2, 4, 6, 8],
        [11, 13, 15, 17, 12, 14, 16, 18],
        [23, 29, 31, 37, 24, 30, 32, 38],
        [41, 43, 47, 53, 42, 44, 48, 54],
    ];
    let tiles = pixels.map(|p| Box::new(upload(q, p)));
    let jobs = [7, 7];
    for code in [CHANNELS, DRIFTING, REPLACE_ONE] {
        let mut f = Draw::with(q, VS, code);
        f.sampler();
        for (i, tile) in tiles.iter().enumerate() {
            f.write(TILE + 31 + i, Some(tile), mip(1));
        }
        f.write(TILE + 64, None, mip(1));
        let expected = |mode: u32, side: u32, dense: bool, odd: u32| {
            let count = (mode + (odd & side)) & 15;
            let mut sum = [0u32; 4];
            for i in 0..count {
                let j = count - 1 - i;
                let pixel = if code == DRIFTING { j & 1 } else { odd };
                let tile = if dense { 0 } else { j / 4 };
                let value = if code == REPLACE_ONE && i == 1 && j % 4 == side % 4 {
                    127
                } else {
                    pixels[tile as usize][(pixel * 4 + j % 4) as usize]
                };
                sum[0] += value;
                sum[1] += value * (j + 1);
                sum[2] += value * (i + 1);
                sum[3] += 1;
            }
            sum.map(|n| n as f32)
        };
        for mesh in [false, true] {
            // Wrap to zero on one lane, vary the initial component and
            // include partial groups on both sides of a page boundary.
            for (count, side) in [
                (0, 0),
                (1, 1),
                (2, 0),
                (3, 1),
                (4, 2),
                (5, 3),
                (7, 1),
                (8, 0),
                (11, 1),
                (15, 1),
            ] {
                f.submit(q, f.direct(mesh, 4, [0, 31, count, side]), jobs, None, None);
                let [a, b] = [0, 1].map(|odd| expected(count, side, false, odd));
                f.expect([a, b, a, b]);
            }
            // A written null is a valid source. No request for t65
            // exists when a group stops at four channels.
            f.submit(
                q,
                f.direct(mesh, 4, [0, 64, 4, 3]),
                jobs,
                None,
                Some("texture SRV t65 space 1, outside"),
            );
            f.submit(q, f.direct(mesh, 4, [0, 64, 4, 0]), jobs, None, None);
            f.expect([[0., 0., 0., 4.]; 4]);
            f.submit(
                q,
                f.direct(mesh, 4, [0, 30, 5, 0]),
                jobs,
                None,
                Some("texture SRV t30 space 1, table slot 31"),
            );
        }
        f.dense(views::srv_entry(Some(&tiles[0]), Some(&mip(1))).unwrap());
        for mesh in [false, true] {
            f.submit(q, f.direct(mesh, 4, [0, 31, 14, 1]), jobs, None, None);
            let [a, b] = [0, 1].map(|odd| expected(14, 1, true, odd));
            f.expect([a, b, a, b]);
        }
    }
}

fn joined_page_groups(q: &Queue) {
    for code in [JOIN_ROWS, SPLIT_ROWS] {
        let f = Draw::with(q, VS, code);
        f.sampler();
        for i in [19, 33] {
            f.write(TILE + i, Some(&f.a), mip(1));
        }
        for i in [17, 35] {
            f.write(TILE + i, Some(&f.b), mip(1));
        }
        let jobs = [7, 7];
        let y = [66., 22., 0., 1.];
        for mesh in [false, true] {
            f.submit(q, f.direct(mesh, 4, [0, 1, 0, 0]), jobs, None, None);
            let x = [22., 66., 0., 1.];
            f.expect([x, y, x, y]);
            f.submit(
                q,
                f.direct(mesh, 4, [0, 1, 2, 0]),
                jobs,
                None,
                Some("texture SRV t21 space 1, table slot 22"),
            );
        }
        f.write(TILE + 21, Some(&f.b), mip(1));
        if code == SPLIT_ROWS {
            f.submit(
                q,
                f.direct(false, 4, [0, 1, 2, 0]),
                jobs,
                None,
                Some("texture SRV t22 space 1, table slot 23"),
            );
            f.write(TILE + 22, Some(&f.a), mip(1));
        }
        for mesh in [false, true] {
            f.submit(q, f.direct(mesh, 4, [0, 1, 2, 0]), jobs, None, None);
            let x = [33., 77., if code == JOIN_ROWS { 33. } else { 55. }, 1.];
            f.expect([x, y, x, y]);
        }
        // A null in the original group remains zero at the join. Odd
        // lanes skip the arm, leaving t37 and t38 unwritten.
        f.write(TILE + 19, None, mip(1));
        for mesh in [false, true] {
            f.submit(q, f.direct(mesh, 4, [0, 1, 2, 0]), jobs, None, None);
            let x = [0., 77., if code == JOIN_ROWS { 33. } else { 55. }, 1.];
            f.expect([x, y, x, y]);
        }
    }
}

fn mixed_page_group(q: &Queue) {
    let f = Draw::with(q, VS, MIXED);
    f.sampler();
    for i in [19, 33] {
        f.write(TILE + i, Some(&f.a), mip(1));
    }
    for i in [17, 35] {
        f.write(TILE + i, Some(&f.b), mip(1));
    }
    let y = [33., 11., 0., 1.];
    for mesh in [false, true] {
        f.submit(q, f.direct(mesh, 4, [0, 1, 0, 0]), [7, 7], None, None);
        let x = [11., 33., 0., 1.];
        f.expect([x, y, x, y]);
        f.submit(
            q,
            f.direct(mesh, 4, [0, 1, 2, 0]),
            [7, 7],
            None,
            Some("texture SRV t21 space 1, table slot 22"),
        );
    }
    // No lane accesses t37. A hole there must not reject the draw.
    f.write(TILE + 21, Some(&f.b), mip(1));
    for mesh in [false, true] {
        f.submit(q, f.direct(mesh, 4, [0, 1, 2, 0]), [7, 7], None, None);
        let x = [33., 77., 33., 1.];
        f.expect([x, y, x, y]);
    }
}

fn page_groups(q: &Queue) {
    let mut f = Draw::with(q, VS, GROUPS);
    f.sampler();
    let jobs = [7, 7];
    for i in [18, 19, 32, 33, 36, 49, 50, 51, 52] {
        f.write(TILE + i, Some(&f.a), mip(1));
    }
    for i in [15, 17, 21, 34, 35] {
        f.write(TILE + i, Some(&f.b), mip(1));
    }
    f.write(TILE + 20, None, mip(1));
    for mesh in [false, true] {
        let draw = |bias, mode| f.direct(mesh, 4, [0, bias, mode, 0]);
        let x = [11., 33., 0., 22.];
        let y = [33., 11., 11., 44.];
        f.submit(q, draw(1, 0), jobs, None, None);
        f.expect([x, y, x, y]);
        f.submit(q, draw(1, 2), jobs, None, None);
        let z = [33., 33., 0., 22.];
        f.expect([z, y, z, y]);
        // The even lanes have four holes. t3 is accessed before t1.
        f.submit(
            q,
            draw(0, 2),
            jobs,
            None,
            Some("texture SRV t3 space 1, table slot 4"),
        );
        // The odd lanes step beyond a final page containing just t64.
        f.submit(
            q,
            draw(3, 0),
            jobs,
            None,
            Some("texture SRV t67 space 1, outside"),
        );
    }
    for (index, missing, slot) in [(3, 1, 2), (1, 4, 5), (4, 2, 3)] {
        f.write(TILE + index, Some(&f.a), mip(1));
        let text = format!("texture SRV t{missing} space 1, table slot {slot}");
        for mesh in [false, true] {
            f.submit(q, f.direct(mesh, 4, [0, 0, 2, 0]), jobs, None, Some(&text));
        }
    }
    f.write(TILE + 2, Some(&f.a), mip(1));
    for mesh in [false, true] {
        f.submit(
            q,
            f.direct(mesh, 4, [0, u32::MAX, 0, 0]),
            jobs,
            None,
            Some("texture SRV t4294967283 space 1, outside the checked range starting at t1 (64 entries)"),
        );
    }
    let a = views::srv_entry(Some(&f.a), Some(&mip(1))).unwrap();
    let b = views::srv_entry(Some(&f.b), Some(&mip(1))).unwrap();
    f.dense(a);
    for i in [17, 20, 34, 35] {
        put(&f.heap, TILE + i, b);
    }
    for mesh in [false, true] {
        f.submit(q, f.direct(mesh, 4, [0, 1, 2, 0]), jobs, None, None);
        let x = [33., 33., 77., 22.];
        let y = [33., 11., 11., 44.];
        f.expect([x, y, x, y]);
    }
}

fn page_runs(q: &Queue) {
    let mut f = Draw::with(q, VS, RUNS);
    f.sampler();
    let jobs = [7, 7];
    // Preceding resident bits affect the sparse rank. A written null
    // consumes no descriptor. Leave t18 absent on the untaken arm.
    for i in [0, 1, 3, 15, 16, 35, 47, 48] {
        f.write(TILE + i, Some(&f.a), mip(1));
    }
    for i in [2, 19, 30, 32, 51] {
        f.write(TILE + i, Some(&f.b), mip(1));
    }
    f.write(TILE + 31, None, mip(0));
    for mesh in [false, true] {
        let draw = |bias, mode, side| f.direct(mesh, 4, [0, bias, mode, side]);
        f.submit(q, draw(1, 0, 16), jobs, None, None);
        let a = [11., 44., 0., 44.];
        let b = [33., 22., 11., 22.];
        f.expect([a, b, a, b]);
        f.submit(q, draw(2, 0, 16), jobs, None, None);
        let c = [11., 44., 33., 0.];
        f.expect([b, c, b, c]);
        f.submit(
            q,
            draw(1, 2, 16),
            jobs,
            None,
            Some("texture SRV t18 space 1, table slot 19"),
        );
        // t64 has a written null but the +3 suffix lies outside the
        // exposed table. A valid first selection cannot widen it.
        f.submit(
            q,
            draw(3, 0, 0),
            jobs,
            None,
            Some("texture SRV t67 space 1, outside"),
        );
        f.submit(
            q,
            draw(u32::MAX, 0, 0),
            jobs,
            None,
            Some("outside the checked range starting at t0"),
        );
    }
    // The direct table has no compact rank and no sparse null bits.
    let a = views::srv_entry(Some(&f.a), Some(&mip(1))).unwrap();
    let b = views::srv_entry(Some(&f.b), Some(&mip(1))).unwrap();
    f.dense(a);
    for i in [18, 19, 32, 47] {
        put(&f.heap, TILE + i, b);
    }
    for mesh in [false, true] {
        f.submit(q, f.direct(mesh, 4, [0, 1, 0, 16]), jobs, None, None);
        let x = [11., 44., 11., 44.];
        let y = [33., 22., 33., 22.];
        f.expect([x, y, x, y]);
        f.submit(q, f.direct(mesh, 4, [0, 1, 2, 16]), jobs, None, None);
        // The taken arm reads t18 at x = 0 (33). The original t19
        // load used x = 1 (44), and the page owner t16 yields 11.
        let z = [11., 33., 11., 44.];
        f.expect([z, y, z, y]);
    }
}

fn rebased_reads(q: &Queue) {
    let mut f = Draw::with(q, VS, REBASED);
    f.sampler();
    for i in [12, 13, 44] {
        f.write(TILE + i, Some(&f.a), mip(1));
    }
    for i in [32, 45] {
        f.write(TILE + i, Some(&f.b), mip(1));
    }
    let jobs = [7, 8];
    for mesh in [false, true] {
        // The second read hits t63 and a written null at the upper bound.
        f.submit(q, f.direct(mesh, 4, [0, 0, 32, 0]), jobs, None, None);
        let a = [11., 22., 44., 0.];
        let b = [33., 22., 0., 1.];
        f.expect([a, b, a, b]);
        // The checked t13 interval crosses its first page at t44/t45.
        f.submit(q, f.direct(mesh, 4, [0, 13, 0, 0]), jobs, None, None);
        let a = [11., 22., 22., 0.];
        let b = [33., 22., 44., 1.];
        f.expect([a, b, a, b]);
        // t12 is backed by a real texture below the declared range.
        // t33 is missing, t65 is one past the end. A wrapping lower
        // bound must not turn into a page read or a successful null.
        for (bias, mode, reason) in [
            (u32::MAX - 18, 0, "texture SRV t12 space 1, outside"),
            (0, 1, "texture SRV t33 space 1, table slot 34"),
            (0, 33, "texture SRV t65 space 1, outside"),
            (
                u32::MAX - 31,
                0,
                "outside the checked range starting at t13",
            ),
        ] {
            f.submit(
                q,
                f.direct(mesh, 4, [0, bias, mode, 0]),
                jobs,
                None,
                Some(reason),
            );
        }
    }

    // A fully admitted, unmanaged table uses the original slot index.
    // t13 is table slot 14, independent of sparse page ordinals.
    let a = views::srv_entry(Some(&f.a), Some(&mip(1))).unwrap();
    let second = views::srv_entry(Some(&f.b), Some(&mip(1))).unwrap();
    f.dense(a);
    put(&f.heap, TILE + 32, second);
    put(&f.heap, TILE + 63, second);
    for mesh in [false, true] {
        let list = f.direct(mesh, 4, [0, 0, 32, 0]);
        f.submit(q, list, [7, 7], None, None);
        let a = [11., 22., 44., 0.];
        let b = [33., 22., 22., 1.];
        f.expect([a, b, a, b]);
        let list = f.direct(mesh, 4, [0, 0, 32, 0]);
        put(&f.heap, TILE + 32, [0; 24]);
        rejected(q, &list, "unproven null in checked SRV range");
        put(&f.heap, TILE + 32, second);
    }
}

fn repeated_reads(q: &Queue) {
    let f = Draw::with(q, VS, REPEATED);
    f.sampler();
    f.write(TILE + 32, Some(&f.b), mip(1));
    let jobs = [7, 8];
    let clear = [-1.; 4];
    for mesh in [false, true] {
        // Repeated reads before a derivative, then a different descriptor
        // and a return to the original. The right neighbor may be a null.
        f.submit(q, f.direct(mesh, 4, [0, 0, 32, 1]), jobs, None, None);
        let a = [11., 22., 22., 57.];
        let b = [33., 44., 22., 46.];
        f.expect([a, b, a, b]);
        f.submit(q, f.direct(mesh, 1, [0, 0, 32, 1]), jobs, None, None);
        f.expect([a, clear, clear, clear]);
        f.submit(q, f.direct(mesh, 4, [0, 32, 0, 0]), jobs, None, None);
        let c = [33., 44., -33., 68.];
        let null = [0., 0., -33., 0.];
        f.expect([c, null, c, null]);
        for words in [[0, 1, 0, 0], [0, 0, 1, 1]] {
            f.submit(
                q,
                f.direct(mesh, 4, words),
                jobs,
                None,
                Some("texture SRV t33"),
            );
        }
    }
}

fn terminal(q: &Queue) {
    let f = Draw::with(q, VS, TAIL);
    f.sampler();
    let tex = texture(2, 1, 2, resource_flags::ALLOW_RENDER_TARGET);
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&f.alloc).unwrap();
    let mip_zero = TargetView::rtv(&tex, None).unwrap();
    unsafe { l.clear_rtv(&mip_zero, [-42.; 4], &[]).unwrap() };
    l.copy_texture_region(
        CopyLoc::Subresource(&tex, 1),
        [0; 3],
        CopyLoc::Subresource(&f.b, 1),
        None,
    )
    .unwrap();
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    f.write(TILE + 32, Some(&tex), desc(&[2, 4, 0x1688, 0, 0, 2]));
    // Only the even lanes need a sample. Their x gradient still spans
    // the odd lanes, which select the unwritten slot t33.
    let clear = [-1.; 4];
    let left = [33., 0., 0., 1.];
    let right = [44., 0., 0., 1.];
    for mesh in [false, true] {
        f.submit(q, f.direct(mesh, 1, WORDS), [7, 8], None, None);
        f.expect([left, clear, clear, clear]);
        f.submit(q, f.direct(mesh, 4, [0, 0, 1, 0]), [7, 8], None, None);
        f.expect([left, clear, right, clear]);
        f.submit(
            q,
            f.direct(mesh, 4, WORDS),
            [7, 8],
            None,
            Some("texture SRV t33"),
        );
    }
}

#[test]
#[ignore = "focused physical native draw checks"]
fn physical() {
    let q = Queue::new(ListType::Direct, "indexed draw tests").unwrap();
    run(&q);
    half(&q, &crate::packed_filter::half_plane(&q));
    converters::assert_no_converters();
    let p = ShaderPipeline::global().unwrap();
    let stats = p.stats();
    eprintln!(
        "namespace {} conversions {} disk hits {}",
        p.converter_fingerprint(),
        stats.compiles,
        stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits >= 5);
    }
}
