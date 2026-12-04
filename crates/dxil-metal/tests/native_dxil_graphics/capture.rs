//! Optional read-only survey. Count original shader/root combinations with
//! default compile options. A pair of translations says nothing about whether
//! its layout, state or resources will pass the renderer's linked checks.
use dxil_metal::{
    pso_manifest::{PortablePsoManifest, PsoRecipe},
    *,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
#[ignore = "set PORT_TEST_GRAPHICS_MANIFEST to a local portable PSO manifest directory"]
fn original_graphics() {
    let dir = std::env::var_os("PORT_TEST_GRAPHICS_MANIFEST").expect("manifest directory");
    let m = PortablePsoManifest::load(dir).unwrap();
    assert!(m.clean_tail);
    let compile = std::env::var_os("PORT_TEST_GRAPHICS_LIBRARIES").map(|_| {
        ShaderPipeline::with_policy(
            CacheConfig {
                disk_dir: None,
                memory_limit_bytes: 0,
            },
            BackendKind::InProcess,
            CompilerPolicy::Native,
        )
        .unwrap()
    });
    let opts = CompileOptions::default();
    let mut results = BTreeMap::new();
    let mut reasons = BTreeMap::new();
    let mut optimized = 0;
    let mut passes = BTreeMap::new();
    let mut invalid = 0;
    let mut pairs = BTreeSet::new();
    for e in &m.entries {
        let PsoRecipe::Graphics {
            rs_hash,
            vs_hash,
            ps_hash,
            ..
        } = e.recipe
        else {
            continue;
        };
        if let Some(ps) = ps_hash {
            pairs.insert((rs_hash, vs_hash, ps));
        }
        for (stage, hash) in [
            (ShaderStage::Vertex, Some(vs_hash)),
            (ShaderStage::Fragment, ps_hash),
        ] {
            let Some(hash) = hash else { continue };
            results.entry((stage, rs_hash, hash)).or_insert_with(|| {
                let bytes = m.read_blob(hash).unwrap();
                if dxbc::Container::parse(&bytes).unwrap().is_sm4_bytecode() {
                    return None;
                }
                let root = RootSignature::new_deferred(
                    RootSignatureDesc::from_blob(&m.read_blob(rs_hash).unwrap()).unwrap(),
                );
                let req = CompileRequest::new(&bytes, Some(&root), &opts).stage(stage);
                match native_dxil::translate(&req) {
                    Ok(t) => {
                        if !t.optimizations.is_empty() {
                            optimized += 1;
                            for change in &t.optimizations {
                                *passes.entry(change.pass).or_insert(0usize) += 1;
                            }
                        }
                        if let Some(p) = &compile {
                            let shader = p
                                .compile(&req)
                                .unwrap_or_else(|err| panic!("{hash:032x}: {err}"));
                            assert_eq!(shader.producer, ShaderProducer::NativeDxil);
                            assert_eq!(shader.reflection, t.reflection);
                        }
                        Some(true)
                    }
                    Err(e) => {
                        if !e.is_unsupported() {
                            if invalid < 5 {
                                eprintln!("invalid {hash:032x} {e}");
                            }
                            invalid += 1;
                        }
                        *reasons.entry(e.to_string()).or_insert(0usize) += 1;
                        Some(false)
                    }
                }
            });
        }
    }
    eprintln!(
        "manifest {:032x}, built libraries = {}",
        m.content_digest(),
        compile.is_some()
    );
    for stage in [ShaderStage::Vertex, ShaderStage::Fragment] {
        let mut count = [0usize; 3];
        for ((s, _, _), result) in &results {
            if *s == stage {
                count[match result {
                    Some(true) => 0,
                    Some(false) => 1,
                    None => 2,
                }] += 1;
            }
        }
        eprintln!(
            "{stage:?} translated {}, declined or invalid {}, legacy {} (distinct shader and root)",
            count[0], count[1], count[2]
        );
    }
    let both = pairs
        .iter()
        .filter(|&&(r, v, p)| {
            results[&(ShaderStage::Vertex, r, v)] == Some(true)
                && results[&(ShaderStage::Fragment, r, p)] == Some(true)
        })
        .count();
    eprintln!(
        "{both}/{} unique VS, PS and root triples translated, no link or draw attempted",
        pairs.len()
    );
    eprintln!(
        "{optimized} translated stage and root combinations changed by optional passes {passes:?}"
    );
    let mut reasons = reasons.into_iter().collect::<Vec<_>>();
    reasons.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (reason, n) in reasons.iter().take(12) {
        eprintln!("{n:5} {reason}");
    }
    assert!(!results.is_empty(), "no graphics recipes");
    assert_eq!(invalid, 0, "invalid original inputs need investigation");
}
