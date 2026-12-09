//! Read the sealed inventory in a fresh process. Resolve the keys with the
//! same descriptor preparation used for selective repair, before opening an
//! archive. This is a logical plan. It cannot establish a device cache hit.
use super::*;

#[derive(Debug)]
pub struct RecipeKeys {
    /// Original portable manifest key, including the captured ICB policy.
    pub recipe: u128,
    pub kind: &'static str,
    /// Primary first. Indirect and indexed-draw companions may follow.
    pub pipelines: Vec<ExpectedCacheKey>,
}

/// Resolve all unique recipes of the active precompiled bundle in capture
/// order. No loose manifests, conversion fallback, disk writes or PSO creation.
/// Call after activating the sealed inventory, before using the shader pipeline.
pub fn sealed_recipe_keys() -> Result<Vec<RecipeKeys>, String> {
    let bundle = dxil_metal::precompiled::active().ok_or("no active precompiled shader bundle")?;
    if bundle.recipes == 0 {
        return Err("sealed inventory has no pipeline recipes".into());
    }
    if ShaderPipeline::backend_if_initialized().is_some() {
        return Err("plan the sealed inventory in a fresh process".into());
    }
    let manifest =
        PsoManifest::load_records(bundle.root.join(dxil_metal::precompiled::RECIPES), true)?;
    if manifest.entries.len() != bundle.recipes {
        return Err("sealed pipeline manifest count changed".into());
    }
    let _guard = PrewarmGuard::enter();
    dxil_metal::cache::run_cache_only(|| {
        let shaders = ShaderPipeline::global().map_err(|e| e.to_string())?;
        if shaders.backend() != dxil_metal::BackendKind::CacheOnly
            || shaders.converter_fingerprint() != bundle.namespace
        {
            return Err("expected an isolated shader pipeline for the sealed namespace".into());
        }
        let before = shaders.stats().compiles;
        let load_rs = |m: &PsoManifest, hash| {
            shaders
                .root_signature(&m.read_blob(hash)?)
                .map_err(|e| e.to_string())
        };
        let mut seen = HashSet::new();
        let mut rows = Vec::with_capacity(bundle.recipes);
        for entry in &manifest.entries {
            if !seen.insert(entry.key) {
                continue;
            }
            let kind = entry.recipe.kind_name();
            let pipelines = expected_keys_for_recipe(&manifest, entry, &load_rs)
                .map_err(|e| format!("{kind} recipe {:032x}: {e}", entry.key))?;
            if pipelines.is_empty() {
                return Err(format!(
                    "no device keys for {kind} recipe {:032x}",
                    entry.key
                ));
            }
            rows.push(RecipeKeys {
                recipe: entry.key,
                kind,
                pipelines,
            });
        }
        if shaders.stats().compiles != before {
            return Err("unexpected compilation while planning sealed pipeline keys".into());
        }
        Ok(rows)
    })
}
