//! Print the expected device key sequence for each portable recipe. Write
//! only after the full inventory and every stage have been resolved.
use anyhow::{anyhow, bail, Context, Result};
use d3d12_metal::metal::pso_manifest::{sealed_recipe_keys, ExpectedCacheKey, RecipeKeys};
use dxil_metal::precompiled;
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
}

fn report(namespace: &str, manifest_records: usize, entries: Vec<RecipeKeys>) -> Report<'_> {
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
            pipelines.push(Pipeline {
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
        recipes,
    }
}

pub fn run(mut args: impl Iterator<Item = String>) -> Result<()> {
    let root = PathBuf::from(
        args.next()
            .context("--pipeline-keys needs a ShaderCache directory")?,
    );
    if root.as_os_str().is_empty() || args.next().is_some() {
        bail!("expected only --pipeline-keys <ShaderCache>");
    }
    precompiled::activate_for_replay(&root, None).context("verify precompiled shader inventory")?;
    let bundle = precompiled::active().context("no active precompiled inventory")?;
    let entries = sealed_recipe_keys().map_err(|e| anyhow!(e))?;
    let doc = report(&bundle.namespace, bundle.recipes, entries);
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    serde_json::to_writer(&mut out, &doc)?;
    writeln!(out)?;
    out.flush()?;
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
        let doc = serde_json::to_value(report("sealed-test", 4, records)).unwrap();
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
    fn require_a_sealed_inventory_before_resolving_keys() {
        assert!(sealed_recipe_keys()
            .unwrap_err()
            .contains("no active precompiled shader bundle"));
    }

    #[test]
    fn reject_missing_and_extra_arguments_before_activation() {
        for args in [vec![], vec![""], vec!["cache", "--native"]] {
            assert!(run(args.into_iter().map(str::to_owned)).is_err());
        }
    }
}
