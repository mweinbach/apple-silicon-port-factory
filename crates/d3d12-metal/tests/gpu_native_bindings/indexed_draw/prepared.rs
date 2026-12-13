//! A late GPU-visible grid, root CBV and texture selectors. Color at each
//! lane is the sum of eight reads of a constant mip, or zero when skipped.
//! The same pipeline remains valid for direct draws and declined routes.
use super::*;
use d3d12_metal::metal::encstats::{self, c};
use dxil_metal::native_dxil::{indexed::draw::prepared::companion, Passes};
use std::sync::atomic::Ordering::Relaxed;

const FILTERS: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.filters.dxil");

// This fixture uses both SampleGrad and SampleLevel. An inline
// endpoint wrapper or the visibility kernel owns the same sites and
// therefore excludes the prepared pair from this particular library.
fn paired_library() -> bool {
    let flags = Passes::default();
    flags.prepared_gradients && !flags.fragment_visibility && !flags.level_endpoints
}

fn counters() -> [u64; 3] {
    [
        c::fragment_filter_preflight.load(Relaxed),
        c::fragment_filter_selected.load(Relaxed),
        c::fragment_filter_ordinary.load(Relaxed),
    ]
}

// Each mesh group emits one oversized triangle. Add to the original
// clear so a repeated grid cannot be hidden by an opaque second draw.
fn additive(f: &Draw) -> Arc<MeshPipeline> {
    use d3d12_metal::state::blend;
    let mut blend = BlendDesc::default();
    let color = &mut blend.RenderTarget[0];
    color.BlendEnable = 1;
    color.RenderTargetWriteMask = 15;
    color.SrcBlend = blend::ONE;
    color.SrcBlendAlpha = blend::ONE;
    color.DestBlend = blend::ONE;
    color.DestBlendAlpha = blend::ONE;
    color.BlendOp = 1;
    color.BlendOpAlpha = 1;
    Arc::new(
        MeshPipeline::new(
            f.rs.clone(),
            &MeshDesc {
                amplification: None,
                mesh: MS,
                pixel: Some(FILTERS),
                blend,
                sample_mask: u32::MAX,
                raster: RasterState {
                    cull: MTLCullMode::None,
                    ..Default::default()
                },
                depth_stencil: DepthStencilState::default(),
                rtv_formats: vec![2],
                dsv_format: 0,
                sample_count: 1,
            },
            "additive mesh grids",
        )
        .unwrap(),
    )
}

// Same constant colors as constant_mips, but mip 0 and mip 1 are
// both square views inside the optional two-tap proof's domain.
fn square_mips(q: &Queue, f: &Draw) -> Resource {
    square_colors(q, f, [[8.; 4], [40., 0., 0., 1.]])
}

fn square_colors(q: &Queue, f: &Draw, colors: [[f32; 4]; 2]) -> Resource {
    let tex = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 2,
            SampleCount: 1,
            Format: 2,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "square filter views",
    )
    .unwrap();
    let first = buffer(&colors[0].map(f32::to_bits).repeat(128));
    let second = buffer(&colors[1].map(f32::to_bits).repeat(64));
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&f.alloc).unwrap();
    for (mip, src, width) in [(0, &first, 8), (1, &second, 4)] {
        list.copy_texture_region(
            CopyLoc::Subresource(&tex, mip),
            [0; 3],
            CopyLoc::Footprint(src, footprint(width, width)),
            None,
        )
        .unwrap();
    }
    list.close().unwrap();
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    tex
}

pub(super) fn run(q: &Queue) {
    exercise(q, Case::Filters);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Filters,
    Sizes,
    Mixed,
    Cutout,
    Loops,
    Neighbors,
    Runs,
    Pair,
    Triple,
}

fn exercise(q: &Queue, case: Case) {
    const SIZES: &[u8] = include_bytes!(
        "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.filtered_sizes.dxil"
    );
    const MIXED: &[u8] = include_bytes!(
        "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.mixed_lines.dxil"
    );
    const CUTOUT: &[u8] =
        include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.cutout.dxil");
    let shader: &[u8] = match case {
        Case::Pair => include_bytes!(
            "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.checked_pair.dxil"
        ),
        Case::Triple => include_bytes!(
            "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.checked_triple.dxil"
        ),
        Case::Runs => include_bytes!(
            "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.checked_run.dxil"
        ),
        Case::Neighbors => include_bytes!(
            "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.checked_neighbors.dxil"
        ),
        Case::Filters => FILTERS,
        Case::Sizes => SIZES,
        Case::Mixed => MIXED,
        Case::Cutout => CUTOUT,
        Case::Loops => include_bytes!(
            "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.counted_lines.dxil"
        ),
    };
    let f = Draw::with_tables(q, VS, shader, 0, root(RootDescriptorKind::Cbv, 0), 65, 2);
    let flags = Passes::default();
    let gradients = flags.prepared_gradients && !flags.fragment_visibility;
    let library = match case {
        Case::Filters => paired_library(),
        Case::Sizes | Case::Loops | Case::Neighbors | Case::Runs | Case::Pair | Case::Triple => {
            gradients
        }
        Case::Mixed => gradients && flags.prepared_single_lines,
        // A shader with discard cannot have a visibility kernel.
        Case::Cutout => {
            flags.prepared_gradients && flags.prepared_single_lines && flags.prepared_cutouts
        }
    };
    assert_eq!(
        companion(f.mesh.pixel.as_deref().unwrap())
            .unwrap()
            .is_some(),
        library
    );
    let active = library && cfg!(feature = "experimental-prepared-gradients");
    let squares = Passes::default().prepared_squares;
    let colors = matches!(case, Case::Pair | Case::Triple);
    let tiles = if colors {
        square_colors(q, &f, [[8., -16., 24., 64.], [40., -48., 56., 96.]])
    } else if squares || case != Case::Filters {
        square_mips(q, &f)
    } else {
        constant_mips(q, &f)
    };
    f.write(TILE + 31, Some(&tiles), mip(0));
    f.write(TILE + 63, Some(&tiles), mip(1));
    let raw = desc(&[39, 1, 0x1688, 0, 0, 0, 2, 0, 1]);
    f.write(RAW, Some(&f.streams[0]), raw);
    let cb = buffer(&[0; 4]);
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH_MESH, [0; 3])]).unwrap();
    let add = additive(&f);
    let check = |job: u32,
                 jobs: [u32; 2],
                 grid: Option<u32>,
                 ratio: u32,
                 expected: Option<[[f32; 4]; 4]>,
                 counts: [u64; 3],
                 accumulate: bool,
                 params: [u32; 2]| {
        let before = counters();
        let empty_before = c::fragment_filter_no_live_mips.load(Relaxed);
        for (slot, limit) in [1, ratio].into_iter().enumerate() {
            // SAFETY: Two complete sampler records. The previous command
            // list and all of its completion callbacks have retired.
            unsafe {
                samplers::write(
                    f.samplers.cpu_base + slot * size_of::<Entry>(),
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
        }
        let mut list = f.begin_with(true, 4, |l| {
            l.gfx_root.set_descriptor(0, cb.gpu_va).unwrap()
        });
        if accumulate {
            list.set_mesh_pipeline(add.clone());
        }
        if grid.is_some() {
            list.execute_indirect(&layout, 1, f.indirect.gpu_va + 4, None, None)
                .unwrap();
        } else {
            list.dispatch_mesh(1, 1, 1).unwrap();
        }
        let args = [GUARD, grid.unwrap_or(0), 1, 1, GUARD];
        let failure = expected.is_none().then_some(match case {
            Case::Runs => "texture SRV t36",
            _ => "texture SRV t33",
        });
        let words = [job, 0, params[0], params[1]];
        f.submit_with(q, f.end(list), jobs, failure, || {
            write(&cb, &words);
            write(&f.indirect, &args);
        });
        assert_eq!(read::<5>(&f.indirect), args);
        assert_eq!(read::<2>(&f.jobs), jobs);
        assert_eq!(read::<4>(&cb), words);
        if encstats::active() {
            let after = counters();
            let delta: [u64; 3] = std::array::from_fn(|i| after[i] - before[i]);
            if case == Case::Loops {
                let empty = c::fragment_filter_no_live_mips.load(Relaxed) - empty_before;
                let bypass = active && job == 0 && grid.is_some();
                assert_eq!(empty, u64::from(bypass));
                eprintln!("loop preflight no live mips={empty}");
            }
            let want = if active { counts } else { [0; 3] };
            eprintln!("filters grid={grid:?} job={job} tiles={jobs:?} ratio={ratio} encoded/selected/ordinary={delta:?}");
            if failure.is_none() {
                assert_eq!(delta, want);
            } else {
                // A real missing texture can stop report collection.
                assert_eq!(delta[..2], want[..2]);
                assert!(delta[2] <= want[2]);
            }
        }
        if let Some(pixels) = expected {
            f.expect(pixels);
        }
    };
    let run = |job, jobs, grid, ratio, expected, counts| {
        check(job, jobs, grid, ratio, expected, counts, false, [0; 2])
    };
    let yes = [1, 1, 0];
    let no = [1, 0, 1];
    if colors {
        // Four samples of each distinct single-mip view. The pair
        // returns a literal in B. The triple must preserve that lane.
        let expected = |r, g, b| Some([[r, g, if case == Case::Pair { -2. } else { b }, 1.]; 4]);
        let both = expected(192., -256., 320.);
        let second = expected(160., -192., 224.);
        for (grid, outcome) in [(None, [0; 3]), (Some(1), yes)] {
            run(2, [31, 63], grid, 2, both, outcome);
            f.write(TILE + 31, None, mip(0));
            run(2, [31, 63], grid, 2, second, outcome);
            f.write(TILE + 31, Some(&tiles), mip(0));
        }
        run(2, [31, 63], Some(1), 4, both, no);
        run(2, [31, 33], Some(1), 2, None, no);
        run(2, [31, 63], Some(1), 2, both, yes);
        return;
    }
    if case == Case::Runs {
        let dense = flags.prepared_ranges
            && flags.prepared_pages
            && flags.share_texture_base
            && flags.predicated_pages
            && flags.share_pages
            && flags.group_page_slots;
        // Two different pages with distinct preceding rows. Slots zero
        // through five have complementary mip values in the two groups.
        let views = [0, 1, 0, 1, 1, 0];
        f.write(TILE + 7, Some(&tiles), mip(1));
        for (k, &view) in views.iter().enumerate() {
            f.write(TILE + 24 + k, Some(&tiles), mip(view));
            f.write(TILE + 56 + k, Some(&tiles), mip(1 - view));
        }
        let both = Some([[144., 144., 48., 48.]; 4]);
        // The color sums use suffix order 4,2 and 1,5 plus 3 and 0.
        // Removing a single view identifies changes in the packed rank.
        let without = [
            [144., 144., 48., 40.],
            [144., 104., 48., 48.],
            [128., 144., 48., 48.],
            [144., 144., 8., 48.],
            [104., 144., 48., 48.],
            [144., 128., 48., 48.],
        ];
        for (grid, outcome) in [(None, [0; 3]), (Some(1), yes)] {
            run(2, [3, 7], grid, 2, both, outcome);
            // Repeated selectors visit the same six views. Both fragment
            // iterations still contribute, including after a descriptor
            // changes between draws that select the same group.
            let twice = [112., 112., 80., 16.];
            run(2, [3, 3], grid, 2, Some([twice; 4]), outcome);
            run(
                2,
                [7, 7],
                grid,
                2,
                Some([[176., 176., 16., 80.]; 4]),
                outcome,
            );
            for (k, &view) in views.iter().enumerate() {
                f.write(TILE + 24 + k, None, mip(0));
                let result = if dense && k > 0 && grid.is_some() {
                    no
                } else {
                    outcome
                };
                run(2, [3, 7], grid, 2, Some([without[k]; 4]), result);
                let repeated = std::array::from_fn(|i| {
                    twice[i] - 2. * ([144., 144., 48., 48.][i] - without[k][i])
                });
                run(2, [3, 3], grid, 2, Some([repeated; 4]), result);
                f.write(TILE + 24 + k, Some(&tiles), mip(view));
            }
        }
        // Several holes including t33. The first request is t36.
        f.write(TILE + 32, None, mip(0));
        run(1, [4, 7], Some(1), 2, None, no);
        run(2, [3, 7], Some(1), 2, both, yes);
        return;
    }
    if case == Case::Neighbors {
        f.write(TILE + 30, Some(&tiles), mip(0));
        f.write(TILE + 62, Some(&tiles), mip(1));
        // Three loads from each first view. Four explicit gradients
        // from each neighbor. Both sites share the same table range.
        let both = Some([[144., 192., 0., 1.]; 4]);
        let required = flags.prepared_regions
            && flags.prepared_pages
            && flags.null_regions
            && flags.quad_read_loops
            && flags.mip_extents
            && flags.reuse_texture_slots;
        for (grid, outcome) in [(None, [0; 3]), (Some(1), yes)] {
            run(2, [31, 63], grid, 2, both, outcome);
            f.write(TILE + 30, None, mip(0));
            run(
                2,
                [31, 63],
                grid,
                2,
                Some([[144., 160., 0., 1.]; 4]),
                outcome,
            );
            f.write(TILE + 30, Some(&tiles), mip(0));
            f.write(TILE + 31, None, mip(0));
            let fallback = if required && grid.is_some() {
                no
            } else {
                outcome
            };
            run(
                2,
                [31, 63],
                grid,
                2,
                Some([[120., 192., 0., 1.]; 4]),
                fallback,
            );
            f.write(TILE + 31, Some(&tiles), mip(0));
        }
        f.write(TILE + 32, None, mip(0));
        run(1, [32, 7], Some(1), 2, None, no);
        run(2, [31, 63], Some(1), 2, both, yes);
        return;
    }
    if case == Case::Loops {
        f.write(TILE + 30, Some(&tiles), mip(0));
        f.write(TILE + 62, Some(&tiles), mip(1));
        // Lanes stop independently after four samples. Even lanes
        // see alpha 32 and stop on the first trip. Odd lanes take
        // another trip, contributing 160 to both lanes' fine ddx.
        let a = [32., 32., 32., 160.];
        let b = [192., 32., 32., 160.];
        let z = [0.; 4];
        for (grid, outcome) in [(None, [0; 3]), (Some(1), yes)] {
            // The loop is the only source of sampled views. Zero trips
            // leave high == 0, so a nonempty grid must use the ordinary
            // entry with reason 14. No access to the hole at t7 is legal.
            let empty = if grid.is_some() { no } else { [0; 3] };
            run(0, [7, 63], grid, 2, Some([z; 4]), empty);
            run(1, [31, 7], grid, 2, Some([[32., 32., 32., 0.]; 4]), outcome);
            run(2, [31, 63], grid, 2, Some([a, b, a, b]), outcome);
            run(
                2,
                [63, 31],
                grid,
                2,
                Some([
                    [160., 0., 0., 32.],
                    [192., 32., 32., 32.],
                    [160., 0., 0., 32.],
                    [192., 32., 32., 32.],
                ]),
                outcome,
            );
        }
        run(2, [31, 63], Some(1), 4, Some([a, b, a, b]), no);
        // A valid null second site contributes zero and does not
        // prevent the later derivative. A hole fails and a fresh
        // draw must still be able to take the checked path.
        f.write(TILE + 30, None, mip(0));
        let c = [24., 24., 24., 160.];
        let d = [184., 24., 24., 160.];
        run(2, [31, 63], Some(1), 2, Some([c, d, c, d]), yes);
        run(1, [33, 7], Some(1), 2, None, no);
        f.write(TILE + 30, Some(&tiles), mip(0));
        run(2, [31, 63], Some(1), 2, Some([a, b, a, b]), yes);
        return;
    }
    if case == Case::Cutout {
        let clear = [-1.; 4];
        let a = [40.; 4];
        let b = [200., 0., 0., 5.];
        let swapped = [0., 200., 0., 5.];
        let keep = |grid, ratio, counts, threshold: f32, side, pixels| {
            check(
                2,
                [31, 63],
                grid,
                ratio,
                Some(pixels),
                counts,
                false,
                [threshold.to_bits(), side],
            )
        };
        for (grid, ratio, outcome) in [(None, 2, [0; 3]), (Some(1), 2, yes), (Some(1), 4, no)] {
            keep(grid, ratio, outcome, 40., 0, [a, b, a, b]);
            keep(grid, ratio, outcome, 100., 0, [clear, b, clear, b]);
            keep(
                grid,
                ratio,
                outcome,
                200.,
                1,
                [clear, swapped, clear, swapped],
            );
            keep(grid, ratio, outcome, 201., 1, [clear; 4]);
        }
        // A null samples zero. The positive threshold must discard it.
        check(
            2,
            [64, 63],
            Some(1),
            2,
            Some([clear, b, clear, b]),
            yes,
            false,
            [1f32.to_bits(), 0],
        );
        run(1, [33, 7], Some(1), 2, None, no);
        // A skipped lane does not fail just because another draw did.
        keep(Some(1), 2, yes, 100., 1, [clear, swapped, clear, swapped]);
        return;
    }
    if case == Case::Mixed {
        // The first four SampleGrads use the line sampler, the
        // last is isotropic. Each view exposes exactly one mip.
        let a = [40.; 4];
        let b = [200., 0., 0., 5.];
        let z = [0.; 4];
        for (grid, outcome) in [(None, [0; 3]), (Some(1), yes)] {
            run(2, [31, 63], grid, 2, Some([a, b, a, b]), outcome);
            run(2, [64, 63], grid, 2, Some([z, b, z, b]), outcome);
        }
        for ratio in [1, 4] {
            run(2, [31, 63], Some(1), ratio, Some([a, b, a, b]), no);
        }
        run(1, [33, 7], Some(1), 2, None, no);
        run(2, [63, 31], Some(1), 2, Some([b, a, b, a]), yes);
        // Odd lanes have both texel lengths >= 2. Only the fourth
        // gradient is scaled by 1/8 and must see the first mip.
        // Aliasing it to the repeated axes would incorrectly return b.
        f.write(TILE + 62, Some(&tiles), desc(&[2, 4, 0x1688, 0, 0, 2]));
        let split = [168., 8., 8., 12.];
        for (grid, outcome) in [(None, [0; 3]), (Some(1), yes)] {
            run(2, [64, 62], grid, 2, Some([z, split, z, split]), outcome);
        }
        return;
    }
    if case == Case::Sizes {
        // The two single-level views have different base dimensions.
        // A null must stay zero, even next to an admitted live view.
        let small = [132., 132., 33., 160.];
        let base = [264., 264., 33., 32.];
        let z = [0.; 4];
        for (grid, outcome) in [(None, [0; 3]), (Some(1), yes)] {
            run(
                2,
                [31, 63],
                grid,
                2,
                Some([base, small, base, small]),
                outcome,
            );
            run(2, [31, 64], grid, 2, Some([base, z, base, z]), outcome);
        }
        run(
            2,
            [31, 63],
            Some(1),
            4,
            Some([base, small, base, small]),
            no,
        );

        // Let the second descriptor expose both levels. On odd pixels
        // both gradient lengths are >= 2 texels, so all four SampleGrads
        // must choose the last mip. Query that same mip explicitly.
        f.write(TILE + 62, Some(&tiles), desc(&[2, 4, 0x1688, 0, 0, 2]));
        let both = [264., 132., 66., 160.];
        for (grid, outcome) in [(None, [0; 3]), (Some(1), yes)] {
            run(2, [64, 62], grid, 2, Some([z, both, z, both]), outcome);
        }
        run(1, [33, 7], Some(1), 2, None, no);
        return;
    }
    let a = [64.; 4];
    let b = [320., 0., 0., 8.];
    let z = [0.; 4];
    let even = [a, z, a, z];
    run(1, [64, 7], None, 2, Some([z; 4]), [0; 3]);
    run(1, [31, 7], Some(1), 2, Some(even), yes);
    run(2, [31, 63], Some(1), 2, Some([a, b, a, b]), yes);
    run(2, [31, 64], Some(1), 2, Some(even), yes);
    run(1, [64, 7], Some(1), 2, Some([z; 4]), no);
    run(1, [31, 7], Some(1), 4, Some(even), no);
    run(1, [33, 7], Some(0), 2, Some([[-1.; 4]; 4]), no);
    run(1, [31, 7], None, 2, Some(even), [0; 3]);
    run(1, [33, 7], Some(1), 2, None, no);
    run(1, [63, 7], Some(1), 2, Some([b, z, b, z]), yes);

    // Both choices, including a multi-group dispatch and a real empty
    // grid. The companion and ordinary render states have identical blend
    // state. Only one may contribute, even when both samplers are legal.
    for (groups, ratio, counts) in [(1, 2, yes), (2, 2, yes), (1, 4, no), (2, 4, no), (0, 2, no)] {
        let row = [a, b, a, b].map(|pixel| pixel.map(|v| groups as f32 * v - 1.0));
        check(
            2,
            [31, 63],
            Some(groups),
            ratio,
            Some(row),
            counts,
            true,
            [0; 2],
        );
    }
    if squares {
        // Replace only the second view. Do not carry a successful proof
        // across descriptors or reject an unreachable rectangular view.
        // With job=1 the mesh stage reads jobs[1] as a raw-buffer
        // index, independently of the fragment's texture range.
        f.write(RAW + 63, Some(&f.streams[0]), raw);
        let rectangle = constant_mips(q, &f);
        f.write(TILE + 63, Some(&rectangle), mip(1));
        run(1, [31, 63], Some(1), 2, Some(even), yes);
        run(2, [31, 63], Some(1), 2, Some([a, b, a, b]), no);
        f.write(TILE + 63, Some(&tiles), mip(1));
        run(2, [31, 63], Some(1), 2, Some([a, b, a, b]), yes);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn physical() {
    let q = Queue::new(ListType::Direct, "checked filter draws").unwrap();
    run(&q);
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn physical_sizes() {
    let q = Queue::new(ListType::Direct, "checked view sizes").unwrap();
    exercise(&q, Case::Sizes);
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn physical_mixed() {
    let q = Queue::new(ListType::Direct, "checked one-off gradient").unwrap();
    exercise(&q, Case::Mixed);
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn physical_runs() {
    let q = Queue::new(ListType::Direct, "checked consecutive texture records").unwrap();
    exercise(&q, Case::Runs);
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn physical_pair() {
    let q = Queue::new(ListType::Direct, "checked two-channel interpolation").unwrap();
    exercise(&q, Case::Pair);
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn physical_triple() {
    let q = Queue::new(ListType::Direct, "checked three-channel interpolation").unwrap();
    exercise(&q, Case::Triple);
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn physical_neighbors() {
    let q = Queue::new(ListType::Direct, "checked neighboring views").unwrap();
    exercise(&q, Case::Neighbors);
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn physical_loops() {
    let q = Queue::new(ListType::Direct, "checked bounded quad loops").unwrap();
    exercise(&q, Case::Loops);
    converters::assert_no_converters();
}

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn physical_cutout() {
    let q = Queue::new(ListType::Direct, "checked late discard").unwrap();
    exercise(&q, Case::Cutout);
    converters::assert_no_converters();
}

fn archive(replay: bool) {
    use d3d12_metal::metal::pipeline::pso_cache;
    // Each invocation needs a private directory and a fresh process. Never
    // let this test implicitly prepare the machine's normal device cache.
    let cache_dir = std::env::var_os("PORT_PSO_CACHE").expect("set PORT_PSO_CACHE");
    assert!(std::path::Path::new(&cache_dir).is_absolute());
    assert!(
        encstats::active(),
        "set PORT_ENC_STATS=1 to verify actual routing"
    );
    let check = || {
        let q = Queue::new(ListType::Direct, "indirect filter archive").unwrap();
        run(&q);
        converters::assert_no_converters();
    };
    if replay {
        dxil_metal::cache::run_cache_only(|| dxil_metal::pso_cache::run_archive_only(check));
    } else {
        check();
    }
    let cache = pso_cache().unwrap();
    let shader = ShaderPipeline::global().unwrap();
    let stage = shader.stats();
    let device = cache.stats();
    eprintln!(
        "filters namespace {} conversions {} disk hits {} pipelines {} archive hits {}",
        shader.converter_fingerprint(),
        stage.compiles,
        stage.disk_hits,
        device.compiles,
        device.archive_hits
    );
    assert_eq!((device.failures, device.archives_rejected), (0, 0));
    // This fixture also links the same pixel shader with a vertex stage.
    let prepared = cfg!(feature = "experimental-prepared-gradients") && paired_library();
    // Two mesh blends share one compute key. Each has a distinct
    // ordinary and (when prepared) selected render key.
    let min = if prepared { 6 } else { 3 };
    if replay {
        assert_eq!((stage.compiles, device.compiles), (0, 0));
        assert!(stage.disk_hits > 0 && device.archive_hits >= min);
        assert!(cache.flush().unwrap().is_none());
    } else {
        assert!(stage.compiles > 0 && device.compiles >= min);
        assert_eq!((stage.disk_hits, device.archive_hits), (0, 0));
        cache.flush().unwrap().expect("new filter archive");
    }
}

#[test]
#[ignore = "prepare with private empty stage and device caches on Metal 4"]
fn prepare_archive() {
    archive(false);
}

#[test]
#[ignore = "reopen both caches in a fresh process on the same GPU"]
fn replay_archive() {
    archive(true);
}
