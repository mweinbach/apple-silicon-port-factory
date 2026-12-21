//! Print the expected device key sequence for each portable recipe. Write
//! only after the full inventory and every stage have been resolved.
use anyhow::{anyhow, bail, Context, Result};
use d3d12_metal::metal::pso_manifest::{sealed_recipe_keys, ExpectedCacheKey, RecipeKeys};
use dxil_metal::precompiled;
use dxil_metal::pso_cache::{DevicePipelineIndex, PipelineCacheConfig};
use serde::Serialize;
use std::collections::HashSet;
use std::io::Write;
use std::path::PathBuf;

#[derive(Serialize)]
struct Report<'a> {
    schema_version: u32,
    namespace: &'a str,
    manifest_records: usize,
    unique_recipes: usize,
    pipeline_requests: usize,
    unique_pipelines: usize,
    recipes: Vec<Row>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_index: Option<IndexReport>,
}

#[derive(Serialize)]
struct Row {
    recipe: String,
    kind: &'static str,
    pipelines: Vec<Pipeline>,
}

#[derive(Serialize)]
struct Pipeline {
    kind: &'static str,
    key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    indexed: Option<bool>,
}

#[derive(Serialize)]
struct IndexReport {
    archives: usize,
    legacy_indexes: usize,
    archives_with_unkeyed_pipelines: usize,
    index_entries: usize,
    unique_compute: usize,
    unique_render: usize,
    missing_unique: usize,
    additional_unique: usize,
}

fn report<'a>(
    namespace: &'a str,
    manifest_records: usize,
    entries: Vec<RecipeKeys>,
    index: Option<&DevicePipelineIndex>,
) -> Report<'a> {
    let mut missing = HashSet::new();
    let mut unique = HashSet::new();
    let mut pipeline_requests = 0;
    let mut recipes = Vec::with_capacity(entries.len());
    for row in entries {
        let mut pipelines = Vec::with_capacity(row.pipelines.len());
        for pipeline in row.pipelines {
            unique.insert(pipeline);
            let (kind, key) = match pipeline {
                ExpectedCacheKey::Compute(k) => ("compute", k),
                ExpectedCacheKey::Render(k) => ("render", k),
            };
            let indexed = index.map(|i| match pipeline {
                ExpectedCacheKey::Compute(k) => i.compute.contains(&k),
                ExpectedCacheKey::Render(k) => i.render.contains(&k),
            });
            if indexed == Some(false) {
                missing.insert(pipeline);
            }
            pipelines.push(Pipeline {
                indexed,
                kind,
                key: format!("{key:032x}"),
            });
        }
        pipeline_requests += pipelines.len();
        recipes.push(Row {
            recipe: format!("{:032x}", row.recipe),
            kind: row.kind,
            pipelines,
        });
    }
    Report {
        schema_version: 1,
        namespace,
        manifest_records,
        unique_recipes: recipes.len(),
        pipeline_requests,
        unique_pipelines: unique.len(),
        device_index: index.map(|i| IndexReport {
            archives: i.archives,
            legacy_indexes: i.legacy_indexes,
            archives_with_unkeyed_pipelines: i.archives_with_unkeyed_pipelines,
            index_entries: i.entries,
            unique_compute: i.compute.len(),
            unique_render: i.render.len(),
            missing_unique: missing.len(),
            additional_unique: i.compute.len() + i.render.len() - (unique.len() - missing.len()),
        }),
        recipes,
    }
}

pub fn run(mut args: impl Iterator<Item = String>) -> Result<()> {
    let root = PathBuf::from(
        args.next()
            .context("--pipeline-keys needs a ShaderCache directory")?,
    );
    if root.as_os_str().is_empty() {
        bail!("empty shader cache directory");
    }
    let cache = match (args.next().as_deref(), args.next(), args.next()) {
        (None, None, None) => None,
        (Some("--pso-cache"), Some(dir), None) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => bail!("expected --pipeline-keys <ShaderCache> [--pso-cache <root>]"),
    };
    precompiled::activate_for_replay(&root, cache.as_deref())
        .context("verify precompiled shader inventory")?;
    let bundle = precompiled::active().context("no active precompiled inventory")?;
    #[cfg(target_os = "macos")]
    {
        sm13_metal::register_pso_hooks();
        opengl_metal::register_pso_hooks();
        vulkan_metal::register_pso_hooks();
    }
    let entries = sealed_recipe_keys().map_err(|e| anyhow!(e))?;
    let index = if cache.is_some() {
        // Activation scopes this directory to the sealed inventory hash.
        let root = PipelineCacheConfig::from_env()
            .dir
            .context("no device cache for this inventory")?;
        let device = objc2_metal::MTLCreateSystemDefaultDevice().context("no Metal device")?;
        Some(
            DevicePipelineIndex::read(&root, &device)
                .with_context(|| format!("inspect device index under {}", root.display()))?,
        )
    } else {
        None
    };
    let doc = report(&bundle.namespace, bundle.recipes, entries, index.as_ref());
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    serde_json::to_writer(&mut out, &doc)?;
    writeln!(out)?;
    out.flush()?;
    if let Some(index) = doc.device_index {
        if index.missing_unique != 0 {
            bail!(
                "{} unique pipeline keys absent from the device index",
                index.missing_unique
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ExpectedCacheKey::{Compute, Render};

    #[test]
    fn count_companions_and_aliases_across_distinct_recipes() {
        let records = vec![
            RecipeKeys {
                recipe: 9,
                kind: "graphics",
                pipelines: vec![Render(7), Render(8)],
            },
            RecipeKeys {
                recipe: 11,
                kind: "graphics",
                pipelines: vec![Render(7), Render(8)],
            },
            RecipeKeys {
                recipe: 12,
                kind: "compute",
                pipelines: vec![Compute(7)],
            },
        ];
        let doc = serde_json::to_value(report("sealed-test", 4, records, None)).unwrap();
        assert!(doc.get("device_index").is_none());
        assert!(doc["recipes"][0]["pipelines"][1].get("indexed").is_none());
        assert_eq!(doc["manifest_records"], 4);
        assert_eq!(doc["unique_recipes"], 3);
        assert_eq!(doc["pipeline_requests"], 5);
        assert_eq!(doc["unique_pipelines"], 3);
        assert_eq!(doc["recipes"][1]["recipe"], format!("{:032x}", 11));
        assert_eq!(
            doc["recipes"][0]["pipelines"],
            doc["recipes"][1]["pipelines"]
        );
        assert_eq!(
            doc["recipes"][0]["pipelines"][1]["key"],
            format!("{:032x}", 8)
        );
        assert_eq!(doc["recipes"][2]["pipelines"][0]["kind"], "compute");
    }

    #[test]
    fn missing_companions_count_once_and_never_match_compute_keys() {
        let index = DevicePipelineIndex {
            compute: HashSet::from([8]),
            render: HashSet::from([7]),
            ..Default::default()
        };
        let entries = [9, 10]
            .into_iter()
            .map(|recipe| RecipeKeys {
                recipe,
                kind: "graphics",
                pipelines: vec![Render(7), Render(8)],
            })
            .collect();
        let doc = report("sealed-test", 2, entries, Some(&index));
        let summary = doc.device_index.unwrap();
        assert_eq!(summary.missing_unique, 1);
        assert_eq!(summary.additional_unique, 1);
        for row in doc.recipes {
            assert_eq!(row.pipelines[0].indexed, Some(true));
            assert_eq!(row.pipelines[1].indexed, Some(false));
        }
    }

    #[test]
    fn require_a_sealed_inventory_before_resolving_keys() {
        assert!(sealed_recipe_keys()
            .unwrap_err()
            .contains("no active precompiled shader bundle"));
    }

    #[test]
    fn reject_missing_and_extra_arguments_before_activation() {
        for args in [
            vec![],
            vec![""],
            vec!["cache", "--native"],
            vec!["cache", "--pso-cache"],
            vec!["cache", "--pso-cache", ""],
            vec!["cache", "--pso-cache", "dir", "extra"],
        ] {
            assert!(run(args.into_iter().map(str::to_owned)).is_err());
        }
    }
}
