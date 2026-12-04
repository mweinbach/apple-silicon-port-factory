//! Read-only bridge to the same codecs and compiler identities used by the player.
//! The Python driver owns the temporary cache used for decoding saved entries.
use dxil_metal::{
    cache::run_cache_only,
    hash::hash128,
    native::{compiler_fingerprint, native_target},
    pso_manifest::{encode_recipe, PortablePsoManifest, PsoRecipe},
    BackendKind, CacheConfig, CompilerPolicy, ShaderCache, ShaderPipeline, ShaderStage,
};
use std::{env, io::BufRead, path::Path};

fn policy_key(recipe: &PsoRecipe) -> Option<u128> {
    let mut normalized = recipe.clone();
    match &mut normalized {
        PsoRecipe::Compute { .. } => (),
        PsoRecipe::Graphics {
            lazy_icb, with_icb, ..
        } => *with_icb = !*lazy_icb,
        _ => return None,
    }
    Some(hash128(&encode_recipe(&normalized)))
}

fn inventory(dir: &Path) -> Result<(), String> {
    let manifest = PortablePsoManifest::load(dir)?;
    let summary = manifest.inspect(true);
    if !summary.clean_tail
        || summary.unique_recipes == 0
        || summary.present_blobs != summary.unique_blobs
    {
        return Err(format!(
            "incomplete manifest (clean tail {}, {} recipes, {} missing and {} corrupt blobs)",
            summary.clean_tail,
            summary.unique_recipes,
            summary.missing_blobs,
            summary.corrupt_blobs
        ));
    }
    println!(
        "manifest {:032x} {} {}",
        summary.content_digest, summary.unique_recipes, summary.unique_blobs
    );
    for entry in manifest.entries {
        let Some(policy) = policy_key(&entry.recipe) else {
            continue;
        };
        let root = entry.recipe.root_sig_hash();
        let (kind, stages) = match entry.recipe {
            PsoRecipe::Compute { cs_hash, .. } => ("compute", format!("cs={cs_hash:032x}")),
            PsoRecipe::Graphics {
                vs_hash, ps_hash, ..
            } => {
                let mut stages = format!("vs={vs_hash:032x}");
                if let Some(ps) = ps_hash {
                    stages.push_str(&format!(" ps={ps:032x}"));
                }
                ("graphics", stages)
            }
            _ => unreachable!(),
        };
        println!(
            "recipe {:032x} {policy:032x} {kind} {root:032x} {stages}",
            entry.key
        );
    }
    Ok(())
}

fn compiler() -> Result<(), String> {
    let target = native_target().map_err(|e| e.to_string())?;
    let (mixed, reference) = if env::var_os("PORT_SHADER_SELECTION").is_some() {
        let pipeline =
            ShaderPipeline::with_backend(CacheConfig::memory_only(), BackendKind::InProcess)
                .map_err(|e| e.to_string())?;
        if pipeline.policy() != CompilerPolicy::PreferNative {
            return Err("a selected trial requires prefer-native".into());
        }
        (pipeline.converter_fingerprint().to_owned(), "-".to_owned())
    } else {
        (
            compiler_fingerprint(CompilerPolicy::PreferNative).map_err(|e| e.to_string())?,
            compiler_fingerprint(CompilerPolicy::Msc).map_err(|e| e.to_string())?,
        )
    };
    // PreferNative only accepts macOS. Reject another platform even if that changes.
    if target.platform != dxil_metal::spirv_metal::ApplePlatform::MacOS {
        return Err("only macOS mixed selection is supported".into());
    }
    println!(
        "macos-{}.{} {mixed} {reference}",
        target.min_os.0, target.min_os.1
    );
    Ok(())
}

fn entries(dir: &Path) -> Result<(), String> {
    // The cache evicts corrupt entries. Decode only private copies in a fresh
    // subdirectory. Never point it at the caller's cache or a packaged game.
    let scratch = dir.join("decode");
    std::fs::create_dir(&scratch).map_err(|e| e.to_string())?;
    let cache = ShaderCache::new(
        CacheConfig {
            disk_dir: Some(scratch),
            memory_limit_bytes: 0,
        },
        "proof",
    );
    if cache.fallback_dir().is_some() {
        return Err("cache fallback must be disabled".into());
    }
    for line in std::io::stdin().lock().lines() {
        let raw = line.map_err(|e| e.to_string())?;
        let key = u128::from_str_radix(&raw, 16).map_err(|e| e.to_string())?;
        let file = cache.entry_path(key).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::copy(dir.join(format!("{key:032x}.aw2s")), file).map_err(|e| e.to_string())?;
        let shader = run_cache_only(|| cache.get_or_compile(key, || unreachable!()))
            .map_err(|e| format!("invalid saved entry {key:032x}: {e}"))?;
        if !shader.metallib.starts_with(b"MTLB") || shader.function_name.is_empty() {
            return Err(format!("missing library or entry point for {key:032x}"));
        }
        let stage = match shader.stage {
            ShaderStage::Compute => "cs",
            ShaderStage::Vertex => "vs",
            ShaderStage::Fragment => "ps",
            _ => return Err(format!("unsupported stage for {key:032x}")),
        };
        println!("{key:032x} {stage} {}", shader.producer.as_str());
    }
    Ok(())
}

fn main() -> Result<(), String> {
    let mut args = env::args_os().skip(1);
    match (args.next().as_deref().and_then(|s| s.to_str()), args.next()) {
        (Some("inventory"), Some(dir)) => inventory(Path::new(&dir)),
        (Some("compiler"), None) => compiler(),
        (Some("entries"), Some(dir)) => entries(Path::new(&dir)),
        _ => Err("expected inventory DIR, compiler or entries SCRATCH".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graphics(lazy_icb: bool, with_icb: bool) -> PsoRecipe {
        PsoRecipe::Graphics {
            rs_hash: 11,
            vs_hash: 22,
            ps_hash: Some(33),
            blend: Default::default(),
            sample_mask: u32::MAX,
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![28],
            dsv_format: 0,
            sample_count: 1,
            lazy_icb,
            with_icb,
            immut_opt: true,
            pso_opt_v2: false,
        }
    }

    #[test]
    fn policy_matches_portable_codec_and_collapses_only_icb_variants() {
        let cs = PsoRecipe::Compute {
            rs_hash: 11,
            cs_hash: 44,
            pin_tg: true,
            immut_opt: true,
        };
        assert_eq!(policy_key(&cs), Some(hash128(&encode_recipe(&cs))));
        for lazy in [true, false] {
            let expected = hash128(&encode_recipe(&graphics(lazy, !lazy)));
            for with_icb in [true, false] {
                assert_eq!(policy_key(&graphics(lazy, with_icb)), Some(expected));
            }
        }
        assert_ne!(
            policy_key(&graphics(true, true)),
            policy_key(&graphics(false, true))
        );
        assert_eq!(
            policy_key(&PsoRecipe::Mesh {
                rs_hash: 11,
                as_hash: None,
                ms_hash: 22,
                ps_hash: None,
                blend: Default::default(),
                sample_mask: 0,
                rtv_formats: vec![],
                dsv_format: 0,
                sample_count: 1,
                with_icb: false,
                immut_opt: true,
                pso_opt_v2: false,
            }),
            None
        );
    }
}
