//! Opt-in replay of original linked recipes from a read-only local corpus.
//! Never open a writer or a device archive under the supplied directory.
use d3d12_metal::{
    metal::{
        pipeline::{
            portable_blend_state, preflight_native_tessellation, GraphicsDesc, NativeGraphicsError,
            NativeTessellation, TessellationRequests,
        },
        pso_manifest::{blend_from_portable, prewarm_into_cache, verify_cache_hits_in_dir},
    },
    state::{DepthStencilState, RasterState},
};
use dxil_metal::{
    pso_cache::{PipelineCache, PipelineCacheConfig},
    pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, write_atomic_once, PortablePsoManifest,
        PsoRecipe, RECORDS_FILE,
    },
    translate_native, CompilerPolicy, RootSignature, RootSignatureDesc, ShaderPipeline,
    ShaderProducer,
};
use objc2_metal::MTLCreateSystemDefaultDevice;
use std::collections::{BTreeMap, BTreeSet};

fn with_requests<T>(
    m: &PortablePsoManifest,
    recipe: &PsoRecipe,
    check: impl FnOnce(
        &TessellationRequests<'_>,
        &TessellationRequests<'_>,
        Result<NativeTessellation, NativeGraphicsError>,
    ) -> T,
) -> T {
    let PsoRecipe::Tessellation {
        rs_hash,
        vs_hash,
        hs_hash,
        ds_hash,
        gs_hash,
        ps_hash,
        blend,
        sample_mask,
        input_layout,
        strip_cut,
        topology_type,
        rtv_formats,
        dsv_format,
        sample_count,
        ..
    } = recipe
    else {
        unreachable!()
    };
    let read = |h| m.read_blob(h).unwrap();
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&read(*rs_hash)).unwrap());
    let (vs, hs, ds) = (read(*vs_hash), read(*hs_hash), read(*ds_hash));
    let (gs, ps) = (gs_hash.map(read), ps_hash.map(read));
    let d = GraphicsDesc {
        vs: &vs,
        ps: ps.as_deref(),
        blend: blend_from_portable(*blend),
        sample_mask: *sample_mask,
        raster: RasterState::default(),
        depth_stencil: DepthStencilState::default(),
        input_layout: input_layout.clone(),
        strip_cut: *strip_cut,
        topology_type: *topology_type,
        rtv_formats: rtv_formats.clone(),
        dsv_format: *dsv_format,
        sample_count: *sample_count,
    };
    let blend = portable_blend_state(&d.blend, &d.rtv_formats, d.sample_count).unwrap();
    let requests =
        |native| TessellationRequests::new(&d, &hs, &ds, gs.as_deref(), &rs, &blend, native);
    check(
        &requests(false),
        &requests(true),
        preflight_native_tessellation(&d, &hs, &ds, gs.as_deref()),
    )
}

// Strict mode surveys the original corpus for admissible recipes. Still
// inspect every stage so a decline cannot hide an invalid later input.
fn admit(m: &PortablePsoManifest, recipe: &PsoRecipe) -> Result<(), String> {
    with_requests(m, recipe, |_, requests, preflight| {
        let mut result = match preflight {
            Ok(_) => Ok(()),
            Err(NativeGraphicsError::Unsupported(e)) => Err(e),
            Err(e) => panic!("invalid original group: {e}"),
        };
        for request in [
            Some(requests.vertex()),
            Some(requests.hull()),
            Some(requests.domain()),
            requests.geometry(),
            requests.fragment(),
        ]
        .into_iter()
        .flatten()
        {
            let stage = request.expected_stage.unwrap();
            match translate_native(&request) {
                Ok(_) => (),
                Err(dxil_metal::Error::Unsupported(e)) => {
                    result = result.and(Err(format!("{stage:?} {e}")));
                }
                Err(e) => panic!("{stage:?} import failed: {e}"),
            }
        }
        result
    })
}

// Read the selected artifacts using the rewritten manifest's real recipe
// keys. This also works for the diagnostic whose original key is no longer
// applicable. Count unbounded static spans separately from draw admission.
fn check_cached_groups(dir: &std::path::Path, policy: CompilerPolicy) {
    let m = PortablePsoManifest::load(dir).unwrap();
    let pipe = ShaderPipeline::global().unwrap();
    let (mut native, mut reference, mut unbounded) = (0, 0, 0);
    for entry in &m.entries {
        with_requests(&m, &entry.recipe, |r, n, preflight| {
            let (stages, contract) = dxil_metal::cache::run_cache_only(|| {
                pipe.compile_emulated_graphics(entry.key, &r.variants(n), || {
                    preflight.map_err(Into::into)
                })
            })
            .unwrap();
            if let Some(contract) = contract {
                let (h, d) = stages.tessellation.as_ref().unwrap();
                contract
                    .validate(
                        &stages.vertex,
                        h,
                        d,
                        stages.geometry.as_deref(),
                        stages.pixel.as_deref(),
                    )
                    .unwrap();
                unbounded += usize::from(stages.iter().any(|s| {
                    matches!(&s.native_bindings, Some(dxil_metal::native::NativeBindings::Dxil(access))
                        if access.iter().any(|a| (a.read || a.write) && a.count.is_none()))
                }));
                native += 1;
            } else {
                assert!(stages.iter().all(|s| s.producer == ShaderProducer::Msc));
                reference += 1;
            }
        });
    }
    assert_eq!(native + reference, m.entries.len());
    match policy {
        CompilerPolicy::Native => assert_eq!(reference, 0),
        CompilerPolicy::Msc => assert_eq!(native, 0),
        CompilerPolicy::PreferNative => (),
    }
    eprintln!("Cache contains {native} native groups ({unbounded} with unbounded descriptor selections) and {reference} MSC groups");
}

#[test]
#[ignore = "set PORT_TEST_TESS_MANIFEST and private caches on a physical Metal 4 device"]
fn original_tessellation_archives() {
    verify(false);
}

#[test]
#[ignore = "diagnostic depth-only links, never counted as original recipe coverage"]
fn pre_raster_libraries_only() {
    verify(true);
}

fn verify(pre_raster: bool) {
    let policy = CompilerPolicy::from_env().unwrap();
    let m = PortablePsoManifest::load(
        std::env::var_os("PORT_TEST_TESS_MANIFEST").expect("read-only manifest"),
    )
    .unwrap();
    let inventory = m.inspect(true);
    assert!(inventory.clean_tail && inventory.missing_blobs + inventory.corrupt_blobs == 0);
    let tmp = std::env::temp_dir().join(format!(
        "pf-tess-replay-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&tmp).unwrap();
    let dir = tmp.join("recipes");
    let mut seen = BTreeSet::new();
    let mut records = vec![];
    let mut declines = BTreeMap::new();
    let mut total = 0;
    let mut accepted = 0;
    for entry in &m.entries {
        let mut recipe = entry.recipe.clone();
        let PsoRecipe::Tessellation {
            ps_hash,
            rtv_formats,
            dsv_format,
            blend,
            ..
        } = &mut recipe
        else {
            continue;
        };
        if pre_raster {
            // Independent static link probe. Preserve every pre-raster byte,
            // root, layout and topology. No replacement fragment program.
            *ps_hash = None;
            rtv_formats.clear();
            *blend = Default::default();
            *dsv_format = 40; // D32_FLOAT
        }
        total += 1;
        if policy == CompilerPolicy::Native {
            if let Err(reason) = admit(&m, &recipe) {
                *declines.entry(reason).or_insert(0usize) += 1;
                continue;
            }
        }
        accepted += 1;
        let bytes = encode_recipe(&recipe);
        if !seen.insert(bytes.clone()) {
            continue;
        }
        for h in recipe.blob_hashes() {
            write_atomic_once(&blob_path(&dir, h), &m.read_blob(h).unwrap()).unwrap();
        }
        records.extend(encode_framed_payload(&bytes));
    }
    let label = if pre_raster {
        "diagnostic depth-only links"
    } else {
        "original complete recipes"
    };
    eprintln!(
        "{label} selected for {policy:?} linking {accepted}/{total}, {} distinct",
        seen.len()
    );
    for (why, n) in declines {
        eprintln!("{n} declined {why}");
    }
    if !seen.is_empty() {
        write_atomic_once(&dir.join(RECORDS_FILE), &records).unwrap();
        let archive = tmp.join("archive");
        let device = MTLCreateSystemDefaultDevice().expect("Metal 4 device");
        let cache = PipelineCache::open(
            &device,
            &PipelineCacheConfig {
                dir: Some(archive.clone()),
                max_archives: 8,
                flush_on_drop: false,
            },
        )
        .unwrap();
        let dirs = [dir];
        let cold = prewarm_into_cache(&cache, &dirs, 1).unwrap();
        assert_eq!(
            (cold.pso_total, cold.pso_failed),
            (seen.len(), 0),
            "{cold:?}"
        );
        drop(cache);
        let hits = verify_cache_hits_in_dir(&archive, &dirs, 1).unwrap();
        assert!(hits.passed() && hits.pso_hits == seen.len(), "{hits:?}");
        assert_eq!(hits.archive_hits as usize, hits.indexed_keys, "{hits:?}");
        assert_eq!(
            hits.archive_hits + hits.memory_hits,
            hits.pso_total as u64,
            "{hits:?}"
        );
        check_cached_groups(&dirs[0], policy);
        eprintln!(
            "{label} linked {}, reopened {} archive hits, {} memory hits, {} compiles. No draw.",
            cold.pso_new_compiles, hits.archive_hits, hits.memory_hits, hits.compiles
        );
    }
    std::fs::remove_dir_all(tmp).unwrap();
}
