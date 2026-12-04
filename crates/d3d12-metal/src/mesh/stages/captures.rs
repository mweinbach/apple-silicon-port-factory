//! Explicit, read-only audit of original portable recipes. Building a pipeline
//! needs no scene data. Only submit separately identified depth passes for
//! which the caller supplies inputs and an independent expected result.
use super::*;
use crate::{mesh::MeshPipeline, state::DepthStencilState};
use dxil_metal::{
    native::NativeBindings,
    precompiled, preflight_native_mesh,
    pso_manifest::{PortablePsoManifest, PsoRecipe},
    translate_native, Error, RootSignatureDesc,
};
use objc2_metal::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    sync::Arc,
};

mod depth;

#[derive(Default)]
struct Counts {
    stages: [BTreeSet<(u128, u128)>; 3],
    translated: [BTreeSet<(u128, u128)>; 3],
    declined: BTreeMap<String, usize>,
    failures: Vec<String>,
    pipelines: usize,
}

impl Counts {
    fn check(&mut self, key: u128, result: Result<(), Error>) -> bool {
        match result {
            Ok(()) => true,
            Err(Error::Unsupported(s)) => {
                *self.declined.entry(s).or_default() += 1;
                false
            }
            Err(e) => {
                self.failures.push(format!("{key:032x} {e}"));
                false
            }
        }
    }
}

#[test]
#[ignore = "requires original portable recipes and a physical Metal 4 device"]
fn original_mesh_recipes() {
    let policy = ShaderPipeline::global().unwrap().policy();
    let native = match policy {
        CompilerPolicy::Native => true,
        CompilerPolicy::Msc => false,
        _ => panic!("select a single producer for the capture test"),
    };
    let mut probes = BTreeMap::<u128, Vec<_>>::new();
    if let Some(paths) = env::var_os("PORT_TEST_MESH_PROBES") {
        for dir in env::split_paths(&paths) {
            let text = fs::read_to_string(dir.join("recipe.txt")).unwrap();
            let key = u128::from_str_radix(text.trim(), 16).unwrap();
            probes.entry(key).or_default().push(dir);
        }
    }
    let requested = probes.values().map(Vec::len).sum::<usize>();
    assert!(
        native || requested > 0,
        "MSC is only used for explicit reference probes"
    );
    let mut submitted = 0;
    let mut total = 0;
    let mut failures = vec![];
    for dir in env::split_paths(
        &env::var_os("PORT_TEST_MESH_CACHE").expect("portable ShaderCache directory list"),
    ) {
        let m = PortablePsoManifest::load(dir.join(precompiled::RECIPES)).unwrap();
        let s = m.inspect(true);
        assert!(s.clean_tail && s.missing_blobs == 0 && s.corrupt_blobs == 0);
        let mut counts = Counts::default();
        for entry in &m.entries {
            let PsoRecipe::Mesh {
                rs_hash,
                as_hash,
                ms_hash,
                ps_hash,
                blend,
                sample_mask,
                rtv_formats,
                dsv_format,
                sample_count,
                with_icb,
                immut_opt,
                pso_opt_v2,
            } = &entry.recipe
            else {
                continue;
            };
            let cases = probes.remove(&entry.key).unwrap_or_default();
            let submit = !cases.is_empty();
            if !native && !submit {
                continue;
            }
            total += 1;
            let rs = RootSignature::new_deferred(
                RootSignatureDesc::from_blob(&m.read_blob(*rs_hash).unwrap()).unwrap(),
            );
            let a = as_hash.map(|k| m.read_blob(k).unwrap());
            let b = m.read_blob(*ms_hash).unwrap();
            let p = ps_hash.map(|k| m.read_blob(k).unwrap());
            let mut raster = crate::state::RasterState::default();
            // Raster and depth encoder state are absent from portable recipes.
            let mut depth_stencil = DepthStencilState::default();
            if submit {
                depth_stencil.depth_compare = MTLCompareFunction::Always;
                raster.cull = MTLCullMode::None;
            }
            let d = MeshDesc {
                amplification: a.as_deref(),
                mesh: &b,
                pixel: p.as_deref(),
                blend: pso_manifest::blend_from_portable(*blend),
                sample_mask: *sample_mask,
                raster,
                depth_stencil,
                rtv_formats: rtv_formats.clone(),
                dsv_format: *dsv_format,
                sample_count: *sample_count,
            };
            let (blend, _, _) = pipeline::resolve_render_targets_and_blend(
                &d.blend,
                &d.rtv_formats,
                d.sample_count,
            )
            .unwrap();
            let opts = CompileOptions::default();
            let ps = pipeline::pixel_options(&blend, &d.rtv_formats, d.sample_count, d.sample_mask);
            let mut access = vec![];
            let mut ok = true;
            for (n, (key, bytes, kind, options)) in [
                (*as_hash, d.amplification, ShaderStage::Amplification, &opts),
                (Some(*ms_hash), Some(d.mesh), ShaderStage::Mesh, &opts),
                (*ps_hash, d.pixel, ShaderStage::Fragment, &ps),
            ]
            .into_iter()
            .enumerate()
            {
                let Some(key) = key else { continue };
                counts.stages[n].insert((*rs_hash, key));
                let req = CompileRequest::new(bytes.unwrap(), Some(&rs), options).stage(kind);
                let translated = translate_native(&req).map(|t| {
                    let NativeBindings::Dxil(a) = t.bindings else {
                        panic!("expected original DXIL")
                    };
                    access.extend(a);
                });
                if counts.check(key, translated) {
                    counts.translated[n].insert((*rs_hash, key));
                } else {
                    ok = false;
                }
            }
            ok &= counts.check(
                *ms_hash,
                preflight_native_mesh(d.amplification, d.mesh, d.pixel),
            );
            ok &= counts.check(
                *ms_hash,
                pipeline::preflight_native_fragment(
                    d.pixel,
                    &d.blend,
                    &d.rtv_formats,
                    d.dsv_format,
                    d.sample_count,
                    d.sample_mask,
                )
                .map(drop)
                .map_err(Into::into),
            );
            if !ok {
                continue;
            }
            let pipeline =
                MeshPipeline::new_with_all_opts(rs, &d, "original mesh", *immut_opt, *pso_opt_v2)
                    .and_then(|p| {
                        if *with_icb {
                            p.icb_pso()?;
                        }
                        Ok(p)
                    });
            match pipeline {
                Ok(p) => {
                    assert_eq!(p.mesh.producer.is_native(), native);
                    let p = Arc::new(p);
                    counts.pipelines += 1;
                    for case in cases {
                        depth::run(&p, &access, &case);
                        eprintln!(
                            "{} depth readback matched for recipe {:032x}",
                            policy.as_str(),
                            entry.key
                        );
                        submitted += 1;
                    }
                }
                Err(e) => counts.failures.push(format!(
                    "recipe {:032x} mesh {ms_hash:032x} pipeline {e}",
                    entry.key
                )),
            }
        }
        eprintln!("portable {:032x} AS/MS/PS translated {:?} of {:?}, {} linked {} pipelines (manifest has {} mesh recipes, {} ICB requests)",
            s.content_digest, counts.translated.each_ref().map(BTreeSet::len),
            counts.stages.each_ref().map(BTreeSet::len), policy.as_str(),counts.pipelines,s.mesh,s.mesh_icb);
        for (reason, n) in counts.declined {
            eprintln!("{n} declined checks: {reason}");
        }
        failures.extend(counts.failures);
    }
    assert!(total > 0, "no mesh recipes in supplied captures");
    assert!(
        failures.is_empty(),
        "unexpected import or build failures: {failures:#?}"
    );
    assert_eq!(submitted, requested, "requested depth pass did not run");
    eprintln!("{submitted} depth dispatches checked");
}
