//! Run explicitly with PORT_SHADER_COMPILER=native or prefer-native. Run
//! again with the same caches and PORT_SHADER_BACKEND=cache-only.
use super::*;
use d3d12_metal::metal::pipeline::{preflight_native_tessellation, TessellationRequests};

const PATCH_GS: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/patch.gs.dxil");
const LINES: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/line.hs.dxil");
const POINTS: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/point.hs.dxil");
const ISOLINE: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/line.ds.dxil");

const PATCH_PS: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/line.ps.dxil");

fn native() {
    assert!(ready());
    assert_ne!(
        ShaderPipeline::global().unwrap().policy(),
        CompilerPolicy::Msc
    );
}

#[test]
fn mismatched_stages_and_missing_attributes_decline_before_metal() {
    let mut d = graphics_desc(VS_TRI, Some(PS_COLOR), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    preflight_native_tessellation(&d, HS_TRI, DS_TRI, Some(GS_SWIZZLE)).unwrap();
    assert!(preflight_native_tessellation(&d, HS_QUAD, DS_TRI, None).is_err());
    assert!(preflight_native_tessellation(&d, LINES, ISOLINE, Some(GS_SWIZZLE)).is_err());
    d.input_layout.pop();
    assert!(preflight_native_tessellation(&d, HS_TRI, DS_TRI, None).is_err());
}

#[test]
fn mixed_key_includes_native_link_options_and_preserves_reference_requests() {
    let d = graphics_desc(VS_TRI, Some(PATCH_PS), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    let rs = RootSignature::new_deferred(dxil_metal::RootSignatureDesc::from_blob(VS_TRI).unwrap());
    let blend = d3d12_metal::state::blend_state(&d.blend);
    let reference = TessellationRequests::new(&d, LINES, ISOLINE, None, &rs, &blend, false);
    let native = TessellationRequests::new(&d, LINES, ISOLINE, None, &rs, &blend, true);
    let mut variants = reference.variants(&native);
    let key = variants.mixed_key(9, "test").unwrap();
    let ps = variants.pixel.unwrap();
    assert!(ps.reference.options.native_fragment.is_none());
    assert!(ps.native_options.native_fragment.is_some());
    let fingerprint = "pf2-mixed-00000000000000000000000000000000";
    let mut old_pixel = ps.native_options.clone();
    old_pixel.native_fragment = None;
    let mut old = reference.variants(&native);
    old.pixel.as_mut().unwrap().native_options = &old_pixel;
    assert_ne!(
        variants.mixed_key(9, fingerprint).unwrap(),
        old.mixed_key(9, fingerprint).unwrap()
    );
    assert!(!ps.reference.options.geometry_tessellation_emulation);
    assert!(ps.reference.options.metal_function_name.is_none());
    let (hs, ds) = variants.tessellation.as_mut().unwrap();
    assert!(hs.reference.options.metal_function_name.is_none());
    assert_eq!(
        ds.native_options.metal_function_name.as_deref(),
        Some(dxil_metal::native_dxil::tessellation::DOMAIN_ENTRY)
    );
    ds.native_options = ds.reference.options;
    assert_ne!(variants.mixed_key(9, "test").unwrap(), key);

    let d = layer_desc(LAYER_VS, ROUTE_PS);
    let requests =
        |native| TessellationRequests::new(&d, LAYER_HS, ROUTE_DS, None, &rs, &blend, native);
    let (reference, native) = (requests(false), requests(true));
    let mut variants = reference.variants(&native);
    let routed = variants.mixed_key(9, fingerprint).unwrap();
    let pixel = variants.pixel.as_mut().unwrap();
    assert_eq!(
        pixel.native_options.metal_function_name.as_deref(),
        Some(dxil_metal::native_dxil::geometry::ROUTED_FRAGMENT_ENTRY)
    );
    assert!(!pixel.reference.options.geometry_tessellation_emulation);
    let mut ordinary = pixel.native_options.clone();
    ordinary.metal_function_name = None;
    ordinary.geometry_tessellation_emulation = false;
    pixel.native_options = &ordinary;
    assert_ne!(variants.mixed_key(9, fingerprint).unwrap(), routed);
}

#[test]
#[ignore = "requires native or prefer-native and a physical Metal 4 device"]
fn patch_constants_lines_and_points() {
    native();
    let rs = root_signature();
    let (vs, ds, ps, id) = (
        signed(VS_TRI),
        signed(ISOLINE),
        signed(PS_COLOR),
        signed(PATCH_PS),
    );
    let mut d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    d.input_layout[1].semantic_name = "cOLor".into();
    d.input_layout[1].aligned_byte_offset = u32::MAX;
    let colors = [
        [0.25, 0., 0.0625, 1.],
        [0.5, 0.25, 0., 1.],
        [0.75, 0., 0., 1.],
        [0.5, 0.125, 0.25, 1.],
    ];
    let verts = colors.map(|col| Vertex {
        pos: [0., 0., 0., 1.],
        col,
    });
    let vb = upload_buf(&verts, "patch controls");
    let rt = rt_texture("isoline");
    let rb = readback_buf((ROW_PITCH * SIZE) as u64, "isoline result");
    for (hs, points) in [(LINES, false), (POINTS, true)] {
        for patch_id in [false, true] {
            d.ps = Some(if patch_id { &id } else { &ps });
            let p = Arc::new(
                GraphicsPipeline::new_with_tessellation(
                    rs.clone(),
                    &d,
                    &signed(hs),
                    &ds,
                    None,
                    "patch",
                )
                .unwrap(),
            );
            assert!(p.vs.producer.is_native());
            run(|l| {
                setup_rt_pass(l, &rt, &p, &rs);
                l.gfx.vbs[0] = (
                    vb.gpu_va,
                    size_of_val(&verts) as u32,
                    size_of::<Vertex>() as u32,
                );
                l.gfx_root
                    .set_constants(0, 0, &f32s_to_u32s([1.25, 2.5, 0., 0., 0.5, 0., 0., 0.]))
                    .unwrap();
                l.gfx.topology = topo::PATCHLIST_1 + 2;
                assert!(l.draw(4, 1, 0, 0).unwrap_err().contains("control points"));
                l.gfx.topology = topo::PATCHLIST_1 + 1;
                // Two patches and a trailing, incomplete control point.
                l.draw(5, 1, 0, 0).unwrap();
                copy_back_rgba(l, &rb, &rt);
            });
            // CPU evaluation of patch.hlsl. The first patch reads transformed
            // output 2 and the second reads output 1. The original fractional
            // factors reach DS, including the density rounded up by tessellation.
            let expected = [[0.375f32, 0.3125, 0.28125], [0.5, 0.375, 0.5625]];
            for y in 0..SIZE {
                let mut covered = [0; 2];
                for x in 0..SIZE {
                    let got = read_rgba(&rb, x, y);
                    assert_eq!(got[3], 255);
                    if got[..3] == [0, 0, 0] {
                        continue;
                    }
                    assert!(matches!(y, 8 | 24), "unexpected pixel {x},{y}: {got:?}");
                    let patch = (x / 16) as usize;
                    covered[patch] += 1;
                    let [r, g, b] = expected[patch];
                    let r = if patch_id {
                        0.25 + 0.5 * patch as f32
                    } else {
                        r
                    };
                    let want = [r, g, b + if y == 8 { 0. } else { 0.5 }]
                        .map(|f| (f.clamp(0., 1.) * 255.).round() as u8);
                    assert!(
                        got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1),
                        "{x},{y}: {got:?} vs {want:?}"
                    );
                }
                if matches!(y, 8 | 24) {
                    // Four points per patch. The shared endpoint is overwritten
                    // by patch 1. Its final endpoint is outside the viewport.
                    assert_eq!(covered, if points { [3, 3] } else { [16, 16] }, "row {y}");
                }
            }
        }
    }
}

#[test]
#[ignore = "requires native or prefer-native and a physical Metal 4 device"]
fn full_quad_geometry_batches_direct_and_counted() {
    native();
    let rs = root_signature();
    let (vs, hs, ds, gs, ps) = (
        signed(VS_QUAD),
        signed(HS_QUAD),
        signed(DS_QUAD),
        signed(GS_SWIZZLE),
        signed(PS_COLOR),
    );
    let d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    let p = Arc::new(
        GraphicsPipeline::new_with_tessellation(rs.clone(), &d, &hs, &ds, Some(&gs), "full quad")
            .unwrap(),
    );
    let verts = [[-1., 1.], [1., 1.], [-1., -1.], [1., -1.]].map(|[x, y]| Vertex {
        pos: [x, y, 0.5, 1.],
        col: [(x + 1.) * 0.5, (1. - y) * 0.5, 0.25, 1.],
    });
    let vb = upload_buf(&verts, "quad corners");
    let rt = rt_texture("full quad");
    let rb = readback_buf((ROW_PITCH * SIZE) as u64, "full quad result");
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    let commands = upload_buf(&[4u32, 1, 0, 0, 4, 1, 0, 0], "quad commands");
    let count = upload_buf(&[1u32], "quad count");
    for indirect in [false, true] {
        run(|l| {
            setup_rt_pass(l, &rt, &p, &rs);
            l.gfx.vbs[0] = (
                vb.gpu_va,
                size_of_val(&verts) as u32,
                size_of::<Vertex>() as u32,
            );
            l.gfx.topology = topo::PATCHLIST_1 + 3;
            l.gfx_root
                .set_constants(0, 0, &f32s_to_u32s([64., 64., 64., 64., 1., 1., 1., 0.]))
                .unwrap();
            if indirect {
                l.execute_indirect(&layout, 2, commands.gpu_va, None, Some(count.gpu_va))
                    .unwrap();
            } else {
                l.draw(4, 1, 0, 0).unwrap();
            }
            copy_back_rgba(l, &rb, &rt);
        });
        // The last patches of the interior exercise the eighth object.
        // A dropped range leaves black pixels in this continuous gradient.
        for y in 0..SIZE {
            for x in 0..SIZE {
                let unorm = |v: u32| (((v as f32 + 0.5) * 255.) / SIZE as f32).round() as u8;
                let want = [64, unorm(y), unorm(x), 255];
                let got = read_rgba(&rb, x, y);
                assert!(
                    got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1),
                    "indirect={indirect} {x},{y}: {got:?} vs {want:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and a private persistent shader cache"]
fn exact_prewarm_and_archive_reopen() {
    use d3d12_metal::metal::pso_manifest::{
        prewarm_into_cache, verify_cache_hits_in_dir, PsoManifestWriter,
    };
    use dxil_metal::pso_cache::{PipelineCache, PipelineCacheConfig};
    assert!(ready());
    let rs = root_signature();
    let (vs, hs, ds, gs, ps) = (
        signed(VS_TRI),
        signed(HS_TRI),
        signed(DS_TRI),
        signed(GS_SWIZZLE),
        signed(PS_COLOR),
    );
    let d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    let tmp = std::env::temp_dir().join(format!(
        "tess-archive-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&tmp).unwrap();
    let manifest = tmp.join("recipes");
    let archive = tmp.join("device");
    let writer = PsoManifestWriter::open(&manifest).unwrap();
    for geometry in [None, Some(gs.as_slice())] {
        assert!(writer
            .record_tessellation(&rs, &d, &hs, &ds, geometry, true, true)
            .unwrap());
    }
    let policy = ShaderPipeline::global().unwrap().policy();
    let mut count = 2;
    if policy != CompilerPolicy::Msc {
        let patch = signed(PATCH_PS);
        let d = graphics_desc(&vs, Some(&patch), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
        assert!(writer
            .record_tessellation(&rs, &d, &signed(LINES), &signed(ISOLINE), None, true, true)
            .unwrap());
        count += 1;

        let (vs, hs, ps, gs) = (
            signed(LAYER_VS),
            signed(LAYER_HS),
            signed(ROUTE_PS),
            signed(ROUTE_GS),
        );
        let d = layer_desc(&vs, &ps);
        for (ds, geometry) in [
            (signed(ROUTE_DS), None),
            (signed(TRANSIT_DS), Some(gs.as_slice())),
        ] {
            assert!(writer
                .record_tessellation(&rs, &d, &hs, &ds, geometry, true, true)
                .unwrap());
            count += 1;
        }
    }
    if policy == CompilerPolicy::PreferNative {
        // A legal packed IA format unsupported by native fetch must select
        // the entire reference group, including stages shared with the first PSO.
        let mut d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
        d.input_layout[1].format = 24; // R10G10B10A2_UNORM
        assert!(preflight_native_tessellation(&d, &hs, &ds, None)
            .unwrap_err()
            .to_string()
            .contains("format"));
        let p = GraphicsPipeline::new_with_tessellation(
            rs.clone(),
            &d,
            &hs,
            &ds,
            None,
            "packed control",
        )
        .unwrap();
        check_producers(&p);
        assert_eq!(p.vs.producer, dxil_metal::ShaderProducer::Msc);
        draw_reference_packed(&rs, Arc::new(p));
        assert!(writer
            .record_tessellation(&rs, &d, &hs, &ds, None, true, true)
            .unwrap());
        count += 1;
    }
    drop(writer);
    let device = MTLCreateSystemDefaultDevice().unwrap();
    let cfg = PipelineCacheConfig {
        dir: Some(archive.clone()),
        max_archives: 8,
        flush_on_drop: false,
    };
    let cache = PipelineCache::open(&device, &cfg).unwrap();
    let dirs = [manifest];
    let report = prewarm_into_cache(&cache, &dirs, 1).unwrap();
    assert_eq!(
        (
            report.pso_compiled,
            report.pso_failed,
            report.pso_new_compiles
        ),
        (count, 0, count),
        "{report:?}"
    );
    if policy == CompilerPolicy::PreferNative {
        // The same shaders are already resident under both a native and
        // an MSC group. A third, legal IA layout needs its own decision.
        // Replay must miss even though every individual stage is available.
        let mut other = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
        other.input_layout[1].aligned_byte_offset += 4;
        preflight_native_tessellation(&other, &hs, &ds, None).unwrap();
        let error = dxil_metal::cache::run_cache_only(|| {
            GraphicsPipeline::new_tessellation_in_cache(
                &cache,
                rs.clone(),
                &other,
                &hs,
                &ds,
                None,
                "unrecorded layout",
                true,
                true,
            )
        })
        .err()
        .expect("mixed replay reused another layout's stages");
        assert!(error.contains("miss for key"), "{error}");
    }
    let instrumented = dxil_metal::pso_cache::shader_validation_requested(&device);
    if instrumented {
        // Validation pipelines must stay in this cache's memory. Replaying
        // the same recipes here should reuse every pipeline without a build.
        assert!(cache.dir().is_none() && report.archive_written.is_none());
        let warm = prewarm_into_cache(&cache, &dirs, 1).unwrap();
        assert_eq!(
            (warm.pso_memory_hits, warm.pso_new_compiles, warm.pso_failed),
            (count, 0, 0),
            "{warm:?}"
        );
    }
    drop(cache);
    let hits = verify_cache_hits_in_dir(&archive, &dirs, 1).unwrap();
    assert_eq!(hits.pso_total, count);
    assert_eq!(hits.compiles, 0, "{hits:?}");
    if instrumented {
        // A fresh cache cannot recover instrumented PSOs from disk.
        assert!(!archive.exists());
        assert_eq!(
            (
                hits.archives_loaded,
                hits.indexed_keys,
                hits.pso_hits,
                hits.pso_misses
            ),
            (0, 0, 0, count),
            "{hits:?}"
        );
    } else {
        assert!(hits.passed(), "{hits:?}");
        assert_eq!((hits.pso_hits, hits.archive_hits), (count, count as u64));
    }
    std::fs::remove_dir_all(tmp).unwrap();
}

fn draw_reference_packed(rs: &Arc<RootSignature>, p: Arc<GraphicsPipeline>) {
    let verts = [(-1f32, -1f32), (-1., 3.), (3., -1.)].map(|(x, y)| {
        [
            x.to_bits(),
            y.to_bits(),
            0.5f32.to_bits(),
            1f32.to_bits(),
            0xc00f_fc00,
        ]
    });
    let vb = upload_buf(&verts, "packed green");
    let srv = upload_buf(&[0u32; 4], "zero");
    let rt = rt_texture("mixed fallback");
    let rb = readback_buf((ROW_PITCH * SIZE) as u64, "mixed fallback result");
    run(|l| {
        setup_rt_pass(l, &rt, &p, rs);
        l.gfx.vbs[0] = (vb.gpu_va, size_of_val(&verts) as u32, 20);
        l.gfx.topology = topo::PATCHLIST_1 + 2;
        l.gfx_root
            .set_constants(0, 0, &f32s_to_u32s([3., 3., 3., 3., 1., 1., 1., 0.]))
            .unwrap();
        l.gfx_root.set_descriptor(1, srv.gpu_va).unwrap();
        l.draw(3, 1, 0, 0).unwrap();
        copy_back_rgba(l, &rb, &rt);
    });
    for y in 0..SIZE {
        for x in 0..SIZE {
            assert_eq!(
                read_rgba(&rb, x, y),
                [0, 255, 0, 255],
                "mixed fallback at {x},{y}"
            );
        }
    }
}

#[test]
#[ignore = "requires native or prefer-native and a physical Metal 4 device"]
fn domain_contract_is_checked_on_direct_and_indirect_submission() {
    native();
    let rs = root_signature();
    let (vs, hs, ds, gs, ps) = (
        signed(VS_TRI),
        signed(HS_TRI),
        signed(DS_TRI),
        signed(GS_SWIZZLE),
        signed(PS_COLOR),
    );
    let d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    let contract = preflight_native_tessellation(&d, &hs, &ds, Some(&gs)).unwrap();
    let p = Arc::new(
        GraphicsPipeline::new_with_tessellation(
            rs.clone(),
            &d,
            &hs,
            &ds,
            Some(&gs),
            "checked tessellation",
        )
        .unwrap(),
    );
    let t = p.tess_emu.as_ref().unwrap();
    assert!(contract
        .validate(&p.vs, &t.hs, &t.ds, None, p.ps.as_deref())
        .is_err());
    let mut stale = (*t.ds).clone();
    stale.function_name = "old_domain".into();
    stale.reflection.function_name = stale.function_name.clone();
    assert!(contract
        .validate(&p.vs, &t.hs, &stale, t.gs.as_deref(), p.ps.as_deref())
        .is_err());
    let mut bad_hull = (*t.hs).clone();
    let dxil_metal::StageInfo::Hull {
        max_object_threads_per_patch,
        ..
    } = &mut bad_hull.reflection.info
    else {
        unreachable!()
    };
    *max_object_threads_per_patch -= 1;
    assert!(contract
        .validate(&p.vs, &bad_hull, &t.ds, t.gs.as_deref(), p.ps.as_deref())
        .is_err());
    let q = Queue::new(ListType::Direct, "tessellation binding checks").unwrap();
    let rt = rt_texture("contract");
    let vb = upload_buf(&[0u32; 24], "controls");
    let args = upload_buf(&[3u32, 1, 0, 0, 0, 0], "arguments");
    for indirect in [false, true] {
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&a).unwrap();
        setup_rt_pass(&mut l, &rt, &p, &rs);
        l.gfx.topology = topo::PATCHLIST_1 + 2;
        l.gfx.vbs[0] = (vb.gpu_va, 96, 32);
        l.gfx_root.set_constants(0, 0, &[0; 8]).unwrap();
        // Only the domain shader uses this root SRV. Even if factors cull
        // every patch, admission must reject a null root address.
        l.gfx_root.set_descriptor(1, 0).unwrap();
        if indirect {
            let change = IndirectLayout::new(
                24,
                &[(arg::SHADER_RESOURCE_VIEW, [1, 0, 0]), (arg::DRAW, [0; 3])],
            )
            .unwrap();
            let e = l
                .execute_indirect(&change, 1, args.gpu_va, None, None)
                .unwrap_err();
            assert!(e.contains("root address"), "{e}");
            let draw = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
            l.execute_indirect(&draw, 1, args.gpu_va, None, None)
                .unwrap();
        } else {
            l.draw(3, 1, 0, 0).unwrap();
        }
        l.close().unwrap();
        let e = q.try_submit(&[&l.cb]).unwrap_err();
        assert!(
            e.contains("admission for Domain") && e.contains("root address"),
            "{e}"
        );
    }
}

const LAYER_VS: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/layer.vs.dxil");
const LAYER_HS: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/layer.hs.dxil");
const ROUTE_DS: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/routing.ds.dxil");
const TRANSIT_DS: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/transit.ds.dxil");
const ROUTE_GS: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/routing.gs.dxil");
const ROUTE_PS: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/tessellation/routing.ps.dxil");

fn layer_desc<'a>(vs: &'a [u8], ps: &'a [u8]) -> GraphicsDesc<'a> {
    let mut d = graphics_desc(vs, Some(ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    d.input_layout[1] = InputElement {
        semantic_name: "tag".into(),
        semantic_index: 0,
        format: DXGI_FORMAT_R32_UINT,
        input_slot: 23,
        aligned_byte_offset: 0,
        input_slot_class: 1,
        instance_data_step_rate: 2,
    };
    d
}
fn layer_targets() -> (Resource, Resource) {
    let rt = Resource::new_committed(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: SIZE as u64,
            Height: SIZE,
            DepthOrArraySize: 2,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        MTLTextureUsage::empty(),
        "layers",
    )
    .unwrap();
    let rb = readback_buf((2 * ROW_PITCH * SIZE) as u64, "both layers");
    (rt, rb)
}
fn two_viewports(l: &mut CommandList) {
    l.set_viewports(
        (0..2)
            .map(|i| MTLViewport {
                originX: (i * SIZE / 2) as f64,
                originY: 0.,
                width: (SIZE / 2) as f64,
                height: SIZE as f64,
                znear: 0.,
                zfar: 1.,
            })
            .collect(),
    );
    l.set_scissors(vec![
        Rect {
            left: 0,
            top: 0,
            right: SIZE as i32,
            bottom: SIZE as i32
        };
        2
    ]);
}
fn copy_layers(l: &mut CommandList, rt: &Resource, rb: &Resource) {
    for layer in 0..2 {
        let fp = PlacedFootprint {
            offset: (layer * ROW_PITCH * SIZE) as u64,
            format: DXGI_FORMAT_R8G8B8A8_UNORM,
            width: SIZE,
            height: SIZE,
            depth: 1,
            row_pitch: ROW_PITCH,
            _pad: 0,
        };
        l.copy_texture_region(
            CopyLoc::Footprint(rb, fp),
            [0; 3],
            CopyLoc::Subresource(rt, layer),
            None,
        )
        .unwrap();
    }
}

#[test]
#[ignore = "requires native or prefer-native and a physical Metal 4 device"]
fn raw_indices_routing_bounds_and_disabled_viewports() {
    native();
    let rs = root_signature();
    let (vs, hs, ps, gs) = (
        signed(LAYER_VS),
        signed(LAYER_HS),
        signed(ROUTE_PS),
        signed(ROUTE_GS),
    );
    let d = layer_desc(&vs, &ps);
    let (rt, rb) = layer_targets();
    let vertices = [
        [-1f32, -1., 0.5, 1.],
        [-1., 3., 0.5, 1.],
        [3., -1., 0.5, 1.],
    ];
    let vb = upload_buf(&vertices, "routing positions");
    let tags = upload_buf(&[0u32; 2], "routing tags");
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    let args = upload_buf(&[3u32, 4, 0, 0], "routing draw");
    for (ds, geometry) in [
        (signed(ROUTE_DS), None),
        (signed(TRANSIT_DS), Some(gs.as_slice())),
    ] {
        let p = Arc::new(
            GraphicsPipeline::new_with_tessellation(
                rs.clone(),
                &d,
                &hs,
                &ds,
                geometry,
                "routing bounds",
            )
            .unwrap(),
        );
        assert!(p.vs.producer.is_native());
        assert_eq!(
            p.ps.as_ref().unwrap().function_name,
            dxil_metal::native_dxil::geometry::ROUTED_FRAGMENT_ENTRY
        );
        for indirect in [false, true] {
            run(|l| {
                setup_rt_pass(l, &rt, &p, &rs);
                two_viewports(l);
                l.gfx.vbs[0] = (vb.gpu_va, 48, 16);
                l.gfx.vbs[23] = (tags.gpu_va, 8, 4);
                l.gfx.topology = topo::PATCHLIST_1 + 2;
                if indirect {
                    l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                        .unwrap();
                } else {
                    l.draw(3, 4, 0, 0).unwrap();
                }
                copy_layers(l, &rt, &rb);
            });
            for layer in 0..2 {
                for y in 0..SIZE {
                    for x in 0..SIZE {
                        let expected = match (layer, x < SIZE / 2) {
                            // View 3 is disabled. It must not overwrite the
                            // primitive that folded its two large indices to zero.
                            (0, true) => [1, 3, 3, 255],
                            (0, false) => [2, 1, 0, 255],
                            (1, false) => [1, 1, 0, 255],
                            _ => [0, 0, 0, 255],
                        };
                        assert_eq!(
                            read_rgba(&rb, x, layer * SIZE + y),
                            expected,
                            "GS={} indirect={indirect}, layer {layer} ({x},{y})",
                            geometry.is_some()
                        );
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn layers_viewports_and_flat_leading_vertex() {
    assert!(ready());
    let rs = root_signature();
    let vs = signed(LAYER_VS);
    let hs = signed(LAYER_HS);
    let ds = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/tessellation/layer.ds.dxil"
    ));
    let ps = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/tessellation/layer.ps.dxil"
    ));
    let mut d = layer_desc(&vs, &ps);
    // With CCW winding the generated triangle uses corners 1, 0, 2.
    d.raster.winding = MTLWinding::CounterClockwise;
    d.raster.cull = MTLCullMode::Back;
    let p = Arc::new(
        GraphicsPipeline::new_with_tessellation(rs.clone(), &d, &hs, &ds, None, "layers").unwrap(),
    );
    // Perspective division produces the same screen triangle as the basic
    // test. Unequal w distinguishes no-perspective from perspective UVs.
    let vb = upload_buf(
        &[[-1f32, -1., 0.5, 1.], [-2., 6., 1., 2.], [12., -4., 2., 4.]],
        "positions",
    );
    let ib = upload_buf(&[99u16, 2, 3, 4], "indices");
    let tags = upload_buf(&[201u32, 202, 203, 37, 89], "stepped tags");
    let (rt, rb) = layer_targets();
    // D3D 11.3 section 11.7.9 permits any repeatable leading corner.
    // The native order agrees with the Microsoft CPU tessellator. Check
    // repeatability and the exact draw ID range on the reference path too.
    let mut leading = [None; 4];
    for _ in 0..2 {
        run(|l| {
            setup_rt_pass(l, &rt, &p, &rs);
            two_viewports(l);
            l.gfx.vbs[0] = (vb.gpu_va, 48, 16);
            l.gfx.vbs[23] = (tags.gpu_va, 20, 4);
            l.gfx.ib = Some((ib.gpu_va, 8, DXGI_FORMAT_R16_UINT));
            l.gfx.topology = topo::PATCHLIST_1 + 2;
            l.draw_indexed(3, 4, 1, -2, 3).unwrap();
            copy_layers(l, &rt, &rb);
        });
        for layer in 0..2 {
            for y in 0..SIZE {
                for x in 0..SIZE {
                    let view = x / (SIZE / 2);
                    let instance = 2 * layer + view;
                    let tag = [37, 89][layer as usize];
                    let u = ((x % (SIZE / 2)) as f32 + 0.5) / (SIZE / 2) as f32;
                    let got = read_rgba(&rb, x, layer * SIZE + y);
                    let id = *leading[instance as usize].get_or_insert(u32::from(got[0]));
                    assert!((2 + 8 * instance..=4 + 8 * instance).contains(&id));
                    if p.vs.producer.is_native() {
                        assert_eq!(id, 3 + 8 * instance);
                    }
                    let expected = [
                        id as u8,
                        (tag + 10 * layer + view) as u8,
                        (255. * u).round() as u8,
                        255,
                    ];
                    assert_eq!(got, expected, "layer {layer} pixel ({x},{y})");
                }
            }
        }
    }
}

#[test]
#[ignore = "requires native or prefer-native and a physical Metal 4 device"]
fn direct_heap_covers_patch_candidates_and_linked_domain() {
    use d3d12_metal::metal::{
        descriptor::{self, heap_kind, DescriptorHeap},
        views,
    };
    native();
    let hs = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/tessellation/heaps.hs.dxil"
    ));
    let ds = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/tessellation/heaps.ds.dxil"
    ));
    let vs = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/tessellation/heaps.vs.dxil"
    ));
    let gs = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/tessellation/heaps.gs.dxil"
    ));
    let ps = signed(PS_COLOR);
    let rs = ShaderPipeline::global()
        .unwrap()
        .root_signature(&hs)
        .unwrap();
    let d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    let verts = [[-1., -1.], [-1., 3.], [3., -1.]].map(|[x, y]| Vertex {
        pos: [x, y, 0.5, 1.],
        col: [0.; 4],
    });
    let vb = upload_buf(&verts, "positions");
    let values = [[0.25f32, 0.], [1., 0.5], [2., 1.], [0.75, 0.], [0.5, 0.]]
        .map(|v| upload_buf(&v, "heap data"));
    let (_texture, texel) = capture::sampled_texel([0.5, 0., 0., 1.]);
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 1, true, "vertex sampler heap").unwrap();
    unsafe { (samplers.cpu_base as *mut views::Entry).write_unaligned(capture::sampler()) };
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 6, true, "patch heap").unwrap();
    let put = |i: usize, slot: views::Entry| {
        assert!(i < heap.count as usize);
        // No GPU work can consume this descriptor while the CPU updates it.
        unsafe {
            (heap.cpu_base as *mut views::Entry)
                .add(i)
                .write_unaligned(slot)
        };
        descriptor::bump_desc_heap_gen();
    };
    // Two dwords in a raw R32_TYPELESS SRV.
    let mut desc = [0; 40];
    for (dst, word) in desc
        .chunks_exact_mut(4)
        .zip([39u32, 1, 0x1688, 0, 0, 0, 2, 0, 1])
    {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    let raw = values
        .each_ref()
        .map(|r| views::srv_entry(Some(r), Some(&desc)).unwrap());
    let entries = [raw[0], raw[1], raw[2], raw[3], texel, raw[4]];
    for (i, entry) in entries.iter().enumerate() {
        put(i, *entry);
    }
    let rt = rt_texture("heap result");
    let rb = readback_buf((ROW_PITCH * SIZE) as u64, "heap readback");
    let q = Queue::new(ListType::Direct, "linked heap checks").unwrap();
    let layout =
        IndirectLayout::new(20, &[(arg::CONSTANT, [0, 0, 1]), (arg::DRAW, [0; 3])]).unwrap();
    for (geometry, indirect) in [(false, false), (true, false), (false, true), (true, true)] {
        let commands = upload_buf(
            &[u32::from(geometry), 3, 1, 0, 0],
            "patch selector and draw",
        );
        let p = Arc::new(
            GraphicsPipeline::new_with_tessellation(
                rs.clone(),
                &d,
                &hs,
                &ds,
                geometry.then_some(gs.as_slice()),
                "heap",
            )
            .unwrap(),
        );
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&a).unwrap();
        setup_rt_pass(&mut l, &rt, &p, &rs);
        l.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
        l.gfx_root
            .set_constants(0, 0, &[u32::from(geometry ^ indirect)])
            .unwrap();
        l.gfx.vbs[0] = (vb.gpu_va, size_of_val(&verts) as u32, 32);
        l.gfx.topology = topo::PATCHLIST_1 + 2;
        if indirect {
            l.execute_indirect(&layout, 1, commands.gpu_va, None, None)
                .unwrap();
        } else {
            l.draw(3, 1, 0, 0).unwrap();
        }
        copy_back_rgba(&mut l, &rb, &rt);
        l.close().unwrap();

        // Corrupt one selected descriptor at a time after recording. Every
        // phase must participate, even the patch function inside the HS.
        let selected = 1 + usize::from(geometry);
        for (slot, stage) in [
            (4, "Vertex"),
            (0, "Hull"),
            (selected, "Hull"),
            (3, "Domain"),
            (5, "Geometry"),
        ] {
            if !geometry && slot == 5 {
                continue;
            }
            put(slot, [0xff; 24]);
            let e = q.try_submit(&[&l.cb]).unwrap_err();
            assert!(
                e.contains(&format!("admission for {stage}"))
                    && e.contains(&format!("slot {slot}")),
                "{e}"
            );
            put(slot, entries[slot]);
        }
        // Only a direct draw has an immutable selector. The indirect command
        // overwrites the recorded word and must cover both candidates.
        let other = 3 - selected;
        put(other, [0xff; 24]);
        if indirect {
            let e = q.try_submit(&[&l.cb]).unwrap_err();
            assert!(
                e.contains("admission for Hull") && e.contains(&format!("slot {other}")),
                "{e}"
            );
            put(other, entries[other]);
        }
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        put(other, entries[other]);
        let expected = if geometry {
            [96, 255, 64, 128]
        } else {
            [64, 128, 191, 128]
        };
        for y in 0..SIZE {
            for x in 0..SIZE {
                assert_eq!(
                    read_rgba(&rb, x, y),
                    expected,
                    "geometry={geometry}, indirect={indirect} ({x},{y})"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires native or prefer-native and a physical Metal 4 device"]
fn patch_id_across_mesh_groups_and_geometry_instances() {
    native();
    let rs = root_signature();
    let (vs, hs, ds, gs, ps) = (
        signed(VS_QUAD),
        signed(HS_QUAD),
        signed(DS_QUAD),
        signed(PATCH_GS),
        signed(PATCH_PS),
    );
    let d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    let verts = [
        (-1., 1.),
        (0., 1.),
        (-1., -1.),
        (0., -1.),
        (0., 1.),
        (1., 1.),
        (0., -1.),
        (1., -1.),
    ]
    .map(|(x, y)| Vertex {
        pos: [x, y, 0.5, 1.],
        col: [0., 0., 1., 1.],
    });
    let vb = upload_buf(&verts, "two quads");
    let rt = rt_texture("patch ID");
    let rb = readback_buf((ROW_PITCH * SIZE) as u64, "patch ID result");
    for geometry in [None, Some(gs.as_slice())] {
        let p = Arc::new(
            GraphicsPipeline::new_with_tessellation(rs.clone(), &d, &hs, &ds, geometry, "patch ID")
                .unwrap(),
        );
        assert!(p.vs.producer.is_native());
        run(|l| {
            setup_rt_pass(l, &rt, &p, &rs);
            l.gfx.vbs[0] = (
                vb.gpu_va,
                size_of_val(&verts) as u32,
                size_of::<Vertex>() as u32,
            );
            l.gfx.topology = topo::PATCHLIST_1 + 3;
            // 800 triangles per patch. Two GS instances cross the 1024
            // mesh group boundary and share the same original patch ID.
            l.gfx_root
                .set_constants(0, 0, &f32s_to_u32s([20., 20., 20., 20., 1., 1., 1., 1.]))
                .unwrap();
            l.draw(8, 1, 0, 0).unwrap();
            copy_back_rgba(l, &rb, &rt);
        });
        for y in 0..SIZE {
            for x in 0..SIZE {
                let high_id = (x >= SIZE / 2) ^ geometry.is_some();
                let r = if high_id { 191 } else { 64 };
                let g = if geometry.is_some() && y >= SIZE / 2 {
                    255
                } else {
                    0
                };
                assert_eq!(
                    read_rgba(&rb, x, y),
                    [r, g, 255, 255],
                    "GS={} at {x},{y}",
                    geometry.is_some()
                );
            }
        }
    }
}

#[cfg(feature = "experimental-compact-tessellation")]
#[test]
#[ignore = "requires native or prefer-native and a physical Metal 4 device"]
fn compact_quad_rejects_stale_stage_pairs() {
    use dxil_metal::{native_dxil::tessellation as tess, ShaderStage, StageInfo};
    native();
    let (vs, hs, ds, ps) = (
        signed(VS_QUAD),
        signed(HS_QUAD),
        signed(DS_QUAD),
        signed(PS_COLOR),
    );
    let d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    let rs = root_signature();
    let blend = d3d12_metal::state::blend_state(&d.blend);
    let reference = TessellationRequests::new(&d, &hs, &ds, None, &rs, &blend, false);
    let requests = TessellationRequests::new(&d, &hs, &ds, None, &rs, &blend, true);
    let key = reference.variants(&requests).mixed_key(9, "test").unwrap();
    for stage in [ShaderStage::Hull, ShaderStage::Domain] {
        let mut mixed = reference.variants(&requests);
        let (h, d) = mixed.tessellation.as_mut().unwrap();
        let options = tess::stage_options(stage);
        if stage == ShaderStage::Hull {
            h.native_options = &options;
        } else {
            d.native_options = &options;
        }
        assert_ne!(mixed.mixed_key(9, "test").unwrap(), key);
    }
    let contract = preflight_native_tessellation(&d, &hs, &ds, None).unwrap();
    let p = GraphicsPipeline::new_with_tessellation(rs.clone(), &d, &hs, &ds, None, "compact quad")
        .unwrap();
    let t = p.tess_emu.as_ref().unwrap();
    let validate = |h: &dxil_metal::CompiledShader, d: &dxil_metal::CompiledShader| {
        contract.validate(&p.vs, h, d, None, p.ps.as_deref())
    };
    validate(&t.hs, &t.ds).unwrap();
    let mut h = (*t.hs).clone();
    let mut d = (*t.ds).clone();
    let StageInfo::Hull {
        payload_size_per_patch,
        ..
    } = &mut h.reflection.info
    else {
        unreachable!()
    };
    assert_eq!(*payload_size_per_patch, 816);
    *payload_size_per_patch = tess::PAYLOAD_BYTES;
    assert!(validate(&h, &t.ds).is_err());
    let StageInfo::Domain {
        max_input_prims_per_mesh_threadgroup: n,
        ..
    } = &mut d.reflection.info
    else {
        unreachable!()
    };
    assert_eq!(*n, 32);
    *n = 8;
    assert!(validate(&t.hs, &d).is_err());
    h.function_name = tess::OBJECT_ENTRY.into();
    h.reflection.function_name = h.function_name.clone();
    d.function_name = tess::DOMAIN_ENTRY.into();
    d.reflection.function_name = d.function_name.clone();
    assert!(validate(&h, &t.ds).is_err());
    assert!(validate(&t.hs, &d).is_err());
}
