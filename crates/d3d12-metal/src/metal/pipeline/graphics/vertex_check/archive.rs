//! A cache with both raster variants still needs the reporting pipeline.
use super::*;
use crate::metal::pso_manifest::{
    prewarm_into_cache, prewarm_selective_into_cache_with_progress, verify_cache_hits_in_dir,
    warm_launch_prewarm_needed_in_cache, PsoManifestWriter,
};
use dxil_metal::{
    pso_cache::PipelineCacheConfig, DescriptorRange, DescriptorRangeType, RootParameter,
    RootParameterKind as Param, RootSignatureDesc, RootSignatureVersion,
};

fn signature() -> Arc<RootSignature> {
    let table = |range_type, register_space, num_descriptors| {
        Param::DescriptorTable(vec![DescriptorRange {
            range_type,
            num_descriptors,
            base_shader_register: 0,
            register_space,
            flags: 0,
            offset_in_descriptors_from_table_start: 0,
        }])
    };
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        parameters: [
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
            table(DescriptorRangeType::Srv, 0, 1),
            table(DescriptorRangeType::Srv, 2, 65),
            table(DescriptorRangeType::Srv, 1, 65),
            table(DescriptorRangeType::Sampler, 0, 1),
        ]
        .into_iter()
        .map(|kind| RootParameter {
            visibility: 0,
            kind,
        })
        .collect(),
        static_samplers: vec![],
    })
}

#[test]
#[ignore = "requires a native shader cache, offline Metal and a Metal 4 device"]
fn requires_the_vertex_check_even_with_both_raster_variants() {
    for color in [false, true] {
        exercise(color);
    }
}

fn exercise(color: bool) {
    use MTL4IndirectCommandBufferSupportState as Icb;
    let device = crate::metal::device().unwrap();
    let rs = signature();
    let ps: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../dxil-metal/src/native_dxil/fixtures/indexed_draw.ps.dxil"
    ));
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let gd = GraphicsDesc {
        vs: include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../dxil-metal/src/native_dxil/fixtures/indexed_draw.checked.dxil"
        )),
        ps: color.then_some(ps),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState::default(),
        depth_stencil: DepthStencilState::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: if color { vec![2] } else { vec![] },
        dsv_format: 40,
        sample_count: 1,
    };
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let root = std::env::temp_dir().join(format!(
        "pf-vertex-{}-{}",
        std::process::id(),
        nonce.as_nanos()
    ));
    let open = |name: &str| {
        PipelineCache::open(
            &device.dev,
            &PipelineCacheConfig {
                dir: Some(root.join(name)),
                max_archives: 16,
                flush_on_drop: false,
            },
        )
        .unwrap()
    };
    let manifests = [root.join("manifest")];
    let writer = PsoManifestWriter::open(&manifests[0]).unwrap();
    assert!(writer
        .record_graphics_with_icb(&rs, &gd, true, true, true, false, None)
        .unwrap());
    drop(writer);

    let cold = open("full");
    let report = prewarm_into_cache(&cold, &manifests, 1).unwrap();
    assert_eq!(
        (report.pso_compiled, report.pso_failed),
        (1, 0),
        "{report:?}"
    );
    assert_eq!(cold.stats().compiles, 3);
    drop(cold);
    let verify = |name: &str| verify_cache_hits_in_dir(&root.join(name), &manifests, 1).unwrap();
    let full = open("full");
    let strict = |cache: &PipelineCache| {
        ShaderPipeline::global().unwrap().cache().clear_memory();
        dxil_metal::cache::run_cache_only(|| {
            dxil_metal::pso_cache::run_archive_only(|| {
                GraphicsPipeline::new_in_cache(cache, rs.clone(), &gd, "checked", true, true, false)
            })
        })
    };
    let gp = strict(&full).unwrap();
    let report = verify("full");
    assert!(report.passed(), "{report:?}");
    assert_eq!((report.archive_hits, report.compiles), (3, 0));
    let keys = |lazy, with_icb| {
        GraphicsPipeline::expected_cache_keys(&rs, &gd, lazy, with_icb, true, false).unwrap()
    };
    let all = keys(true, true);
    let [primary, icb, check] = *all.as_slice() else {
        panic!("{all:?}")
    };
    assert_eq!(keys(true, false), [primary, check]);
    assert!(all.iter().all(|k| full.has_indexed_render_key(*k)));
    assert!(!warm_launch_prewarm_needed_in_cache(
        &full, &manifests, true, 1
    ));
    assert_eq!(key(&gp.vs, primary), Some(check));
    let (desc, lazy_key, _) = gp.icb_desc.unwrap();
    assert_eq!(lazy_key, icb);

    // Construct a real incomplete archive from the two raster descriptors.
    // No reporting pipeline is built here. Its omission must be visible to
    // both the key inventory and strict replay with compilation forbidden.
    let partial = open("partial");
    for (k, state) in [(primary, Icb::Disabled), (icb, Icb::Enabled)] {
        desc.setSupportIndirectCommandBuffers(state);
        partial.render_pipeline(Some(k), &desc).unwrap();
    }
    partial.flush().unwrap().unwrap();
    drop(partial);
    let miss = verify("partial");
    assert!(
        !miss.passed() && miss.pso_misses == 1 && miss.compiles == 0,
        "{miss:?}"
    );
    let partial = open("partial");
    assert!(partial.has_indexed_render_key(primary) && partial.has_indexed_render_key(icb));
    assert!(!partial.has_indexed_render_key(check));
    let reason = strict(&partial).err().expect("missing checker must fail");
    assert!(
        reason.contains(&format!("indexed vertex check {check:032x}")),
        "{reason}"
    );
    eprintln!("Omitted checker rejected. {reason}");
    assert!(warm_launch_prewarm_needed_in_cache(
        &partial, &manifests, true, 1
    ));
    let repaired =
        prewarm_selective_into_cache_with_progress(&partial, &manifests, 1, true, |_| {}).unwrap();
    assert_eq!(
        (repaired.pso_compiled, repaired.pso_failed),
        (1, 0),
        "{repaired:?}"
    );
    assert_eq!(partial.stats().compiles, 1);
    drop(partial);
    let repaired = verify("partial");
    assert!(repaired.passed(), "{repaired:?}");
    assert_eq!((repaired.archive_hits, repaired.compiles), (3, 0));

    // Eager ICB support requires exactly one raster and one checker key.
    let eager = open("eager");
    let expected = keys(false, true);
    assert_eq!(expected.len(), 2);
    assert_eq!(expected, keys(false, false));
    GraphicsPipeline::new_in_cache(&eager, rs.clone(), &gd, "eager", false, true, false).unwrap();
    eager.flush().unwrap().unwrap();
    drop(eager);
    let eager = open("eager");
    assert!(expected.iter().all(|k| eager.has_indexed_render_key(*k)));
    dxil_metal::cache::run_cache_only(|| {
        dxil_metal::pso_cache::run_archive_only(|| {
            GraphicsPipeline::new_in_cache(&eager, rs, &gd, "eager", false, true, false)
        })
    })
    .unwrap();
    assert_eq!(eager.stats().compiles, 0);
    assert_eq!(eager.stats().archive_hits, 2);
    eprintln!("color={color}, lazy 3 hits, repaired 3 hits, eager 2 hits, strict compiles 0");
    drop(eager);
    std::fs::remove_dir_all(root).unwrap();
}
