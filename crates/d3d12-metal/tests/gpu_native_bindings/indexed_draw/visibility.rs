//! Real indirect grids, a D32 snapshot and an independent two-quad oracle.
use super::*;
use d3d12_metal::metal::encstats::{self, c};
use dxil_metal::native_dxil::{indexed::draw::visibility::companion, Passes};
use objc2_metal::MTLCompareFunction;
use std::sync::atomic::Ordering::Relaxed;

const PS_VIS: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.visibility.dxil");

fn prepare(q: &Queue, depth: &Resource, right: f32, only_odd: bool) {
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    let view = TargetView::dsv(depth, Some(&[40, 3, 0, 0, 0, 0])).unwrap();
    let rect = Rect {
        left: if only_odd { 1 } else { 2 },
        top: 0,
        right: if only_odd { 2 } else { 4 },
        bottom: 2,
    };
    unsafe {
        l.clear_dsv(&view, true, 0.5, false, 0, &[]).unwrap();
        l.clear_dsv(&view, true, right, false, 0, &[rect]).unwrap();
    }
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn pipeline(rs: Arc<RootSignature>, compare: MTLCompareFunction) -> Arc<MeshPipeline> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    Arc::new(
        MeshPipeline::new(
            rs,
            &MeshDesc {
                amplification: None,
                mesh: MS,
                pixel: Some(PS_VIS),
                blend,
                sample_mask: u32::MAX,
                raster: RasterState {
                    cull: MTLCullMode::None,
                    ..Default::default()
                },
                depth_stencil: DepthStencilState {
                    depth_compare: compare,
                    depth_write: false,
                    ..Default::default()
                },
                rtv_formats: vec![2],
                dsv_format: 40,
                sample_count: 1,
            },
            "read-only comparison",
        )
        .unwrap(),
    )
}

fn stats() -> [u64; 3] {
    [
        c::fragment_preflight.load(Relaxed),
        c::fragment_admitted.load(Relaxed),
        c::fragment_declined.load(Relaxed),
    ]
}

pub(super) fn run(q: &Queue) {
    let f = Draw::with_argument(q, VS, PS_VIS, 0, root(RootDescriptorKind::Cbv, 0));
    f.sampler();
    let equal = pipeline(f.rs.clone(), MTLCompareFunction::Equal);
    let always = pipeline(f.rs.clone(), MTLCompareFunction::Always);
    let ps = equal.pixel.as_deref().unwrap();
    let active = Passes::default().fragment_visibility;
    assert_eq!(companion(ps).unwrap().is_some(), active);
    let depth = texture(40, 1, 1, resource_flags::ALLOW_DEPTH_STENCIL);
    let depths = buffer(&[GUARD; 128]);
    let cb = buffer(&[0; 4]);
    let clear = [-1.; 4];
    let even = [11., 0., -11., 0.5];
    let odd = [0., 0., -11., 0.5];
    let visible = [even, odd, even, odd];
    let empty = [0., 0., 0., 0.5];
    let zero = [clear; 4];
    // jobs.Load(4 * job) supplies a stream selector to the mesh stage.
    // The oversized loop's out-of-range load returns the legal zero row.
    let raw = desc(&[39, 1, 0x1688, 0, 0, 0, 2, 0, 1]);
    f.write(RAW, Some(&f.streams[0]), raw);
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH_MESH, [0; 3])]).unwrap();

    let run = |p: &Arc<MeshPipeline>,
               right: f32,
               only_odd: bool,
               job: u32,
               tile: u32,
               grid: u32,
               expected: Option<[[f32; 4]; 4]>,
               reports: [u64; 3]| {
        prepare(q, &depth, right, only_odd);
        let before = stats();
        let mut list = f.begin_with(true, 4, |l| {
            l.gfx_root.set_descriptor(0, cb.gpu_va).unwrap()
        });
        list.set_mesh_pipeline(p.clone());
        let view = TargetView::dsv(&depth, Some(&[40, 3, 0, 0, 0, 0])).unwrap();
        list.set_render_targets(vec![TargetView::rtv(&f.target, None).unwrap()], Some(view));
        list.execute_indirect(&layout, 1, f.indirect.gpu_va + 4, None, None)
            .unwrap();
        list.barrier();
        list.copy_texture_region(
            CopyLoc::Footprint(
                &depths,
                PlacedFootprint {
                    format: 40,
                    ..footprint(4, 2)
                },
            ),
            [0; 3],
            CopyLoc::Subresource(&depth, 0),
            None,
        )
        .unwrap();
        let list = f.end(list);
        let failure = expected.is_none().then_some("texture SRV t33");
        let record = (tile << 8) | 1;
        // Set the root words, indirect grid and SRV contents only after
        // admission. The preflight must see the same values as the draw.
        f.submit_with(
            q,
            list,
            [record, if job == 1 { 7 } else { 0 }],
            failure,
            || {
                write(&depths, &[GUARD; 128]);
                write(&cb, &[job, 0, 0, 0]);
                write(&f.indirect, &[GUARD, grid, 1, 1, GUARD]);
            },
        );
        assert_eq!(read::<5>(&f.indirect), [GUARD, grid, 1, 1, GUARD]);
        if let Some(row) = expected {
            f.expect(row);
            for line in read::<128>(&depths).chunks_exact(64) {
                let left = 0.5_f32;
                let want = if only_odd {
                    [left, right, left, left]
                } else {
                    [left, left, right, right]
                };
                assert_eq!(&line[..4], &want.map(f32::to_bits));
                assert_eq!(&line[4..], &[GUARD; 60]);
            }
        }
        if encstats::active() {
            let after = stats();
            let delta: [u64; 3] = std::array::from_fn(|i| after[i] - before[i]);
            let want = if active { reports } else { [0; 3] };
            // The first real guard failure may stop the report walk.
            if failure.is_none() {
                assert_eq!(delta, want);
            } else {
                assert_eq!(delta[0], want[0]);
                assert_eq!(delta[1], 0);
            }
            eprintln!(
                "visibility grid={grid} job={job} tile={tile} encoded/admitted/declined={delta:?}"
            );
        }
    };

    let yes = [1, 1, 0];
    let no = [1, 0, 1];
    run(&equal, 0.5, false, 1, 31, 1, Some(visible), yes);
    run(
        &equal,
        0.25,
        false,
        1,
        31,
        1,
        Some([even, odd, clear, clear]),
        yes,
    );
    run(
        &equal,
        0.25,
        true,
        1,
        31,
        1,
        Some([even, clear, even, odd]),
        yes,
    );
    run(
        &equal,
        f32::from_bits(0.5_f32.to_bits() + 1),
        false,
        1,
        31,
        1,
        Some([even, odd, clear, clear]),
        yes,
    );
    run(&equal, 0.5, false, 1, 64, 1, Some([empty; 4]), yes);
    run(&equal, 0.25, false, 1, 33, 0, Some(zero), no);
    run(&equal, 0.5, false, 1025, 31, 1, Some(visible), no);
    run(&always, 0.25, false, 1, 31, 1, Some(visible), [0; 3]);
    run(&equal, 0.25, false, 1, 33, 1, None, no);
}
