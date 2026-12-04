//! Bound the size of each metal-tt job *after* Metal has deduplicated the game
//! descriptors. Each script needs its own transitive set of functions and libraries.
//! Including unused descriptors makes metal-tt specialize them again in every job.

use super::NativePipelines;
use crate::json_output::{parse_json, JsonValue as Json};
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    ops::Range,
    path::Path,
};

fn prepare(export: &Path) -> Result<Json> {
    let raw = fs::read_to_string(export.join("pipelines.mtl4-json"))?;
    let mut script = parse_json(&raw).map_err(anyhow::Error::msg)?;
    let libraries = field(&mut script, "libraries")?;
    let Json::Array(libraries) = libraries else {
        bail!("expected a Metal library list");
    };
    // Resolve the file first. Only a file in the capture itself may become a
    // relative reference in the shipped archive.
    for lib in libraries {
        let value = field(lib, "path")?;
        let file =
            Path::new(value.as_str().context("expected a Metal library path")?).canonicalize()?;
        ensure!(
            file.parent() == Some(export)
                && file.is_file()
                && file.extension().is_some_and(|x| x == "metallib"),
            "unexpected Metal library {}",
            file.display()
        );
        let name = file
            .file_name()
            .and_then(|x| x.to_str())
            .context("invalid library name")?;
        *value = Json::Str(format!("./{name}"));
    }
    Ok(script)
}

/// Compile disjoint ranges in order. The Apple GPU backend sometimes reports
/// unreadable temporary files and sometimes exits with only a driver diagnostic.
/// Bisect the failed job and keep every successful archive. A failed singleton
/// or an error outside the GPU backend stops the build.
pub(super) fn build_parts(
    export: &Path,
    target: NativePipelines,
    mut build: impl FnMut(usize, &Path) -> Result<()>,
) -> Result<()> {
    let script = prepare(export)?;
    let n = groups(&script, "pipeline_descriptors")?
        .iter()
        .map(|a| a.len())
        .sum::<usize>();
    ensure!(n > 0, "Metal produced no pipeline descriptors");
    // Prefer one archive for ordinary captures. Large captures are expensive
    // to retry across all target architectures, so bound the initial jobs.
    let batch_size = match (n, target) {
        (1..=1536, _) => n,
        (_, NativePipelines::Host) => 512,
        (_, NativePipelines::Family) => 256,
    };
    let mut pending: VecDeque<_> = (0..n)
        .step_by(batch_size)
        .map(|start| start..(start + batch_size).min(n))
        .collect();
    let mut part = 0;
    while let Some(range) = pending.pop_front() {
        let file = format!("part-{part}.mtl4-json");
        let json = if range.len() == n {
            script.to_json_compact()
        } else {
            subset(&script, range.clone())?.to_json_compact()
        };
        fs::write(export.join(&file), json)?;
        if let Err(e) = build(part, Path::new(&file)) {
            let message = e.to_string();
            let missing_input = message.contains("cannot read")
                && (message.contains(".airp' file") || message.contains("/specialize-"));
            let backend_failed = message.contains("air-tt: applegpu-nt command failed");
            if range.len() == 1 || !(missing_input || backend_failed) {
                return Err(e)
                    .with_context(|| format!("building Metal descriptors {range:?} of {n}"));
            }
            let mid = range.start + range.len() / 2;
            let reason = message
                .lines()
                .find(|line| {
                    line.contains("cannot read") || line.contains("applegpu-nt command failed")
                })
                .unwrap_or("GPU compiler failed");
            eprintln!(
                "metal-tt failed for descriptors {range:?}. Retrying in smaller batches. {reason}"
            );
            pending.push_front(mid..range.end);
            pending.push_front(range.start..mid);
            continue;
        }
        part += 1;
    }
    eprintln!("compiled {n} Metal descriptors into {part} archives");
    Ok(())
}

fn field<'a>(object: &'a mut Json, key: &str) -> Result<&'a mut Json> {
    let Json::Object(fields) = object else {
        bail!("expected object for {key}")
    };
    fields
        .iter_mut()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .with_context(|| format!("missing Metal field {key}"))
}

fn groups<'a>(script: &'a Json, key: &str) -> Result<Vec<&'a [Json]>> {
    script
        .get(key)
        .and_then(Json::as_object)
        .with_context(|| format!("missing Metal {key}"))?
        .iter()
        .map(|(name, a)| {
            a.as_array()
                .with_context(|| format!("invalid Metal {name}"))
        })
        .collect()
}

fn filter_groups(value: &mut Json, mut keep: impl FnMut(&Json) -> bool) -> Result<()> {
    let Json::Object(groups) = value else {
        bail!("expected Metal descriptor groups")
    };
    for (_, group) in &mut *groups {
        let Json::Array(items) = group else {
            bail!("expected Metal descriptor array")
        };
        items.retain(&mut keep);
    }
    groups.retain(|(_, group)| group.as_array().is_some_and(|a| !a.is_empty()));
    Ok(())
}

fn label(item: &Json) -> Result<&str> {
    item.get("label")
        .and_then(Json::as_str)
        .context("missing Metal descriptor label")
}

// References can be bare library labels or typed strings such as fnd:<label>.
// Walk nested descriptors too, including function specializations.
fn references<'a>(value: &'a Json, queue: &mut Vec<&'a str>) {
    match value {
        Json::Str(s) => queue.push(s.rsplit(':').next().unwrap()),
        Json::Array(items) => items.iter().for_each(|v| references(v, queue)),
        Json::Object(items) => items.iter().for_each(|(_, v)| references(v, queue)),
        _ => {}
    }
}

fn subset(script: &Json, range: Range<usize>) -> Result<Json> {
    let mut batch = script.clone();
    let pipelines = field(&mut batch, "pipeline_descriptors")?;
    let mut i = 0;
    filter_groups(pipelines, |_| {
        i += 1;
        range.contains(&(i - 1))
    })?;
    let libraries = script
        .get("libraries")
        .and_then(Json::as_array)
        .context("missing Metal libraries")?;
    let mut records = HashMap::new();
    for item in libraries.iter().chain(
        groups(script, "function_descriptors")?
            .into_iter()
            .flatten(),
    ) {
        let id = label(item)?;
        ensure!(
            records.insert(id, item).is_none(),
            "duplicate Metal label {id}"
        );
    }
    let mut queue = Vec::new();
    references(pipelines, &mut queue);
    let mut used = HashSet::new();
    while let Some(id) = queue.pop() {
        if let Some((id, item)) = records.get_key_value(id) {
            if used.insert(*id) {
                references(item, &mut queue);
            }
        }
    }
    let keep = |item: &Json| label(item).is_ok_and(|id| used.contains(id));
    filter_groups(field(&mut batch, "function_descriptors")?, keep)?;
    let Json::Array(libs) = field(&mut batch, "libraries")? else {
        bail!("missing Metal libraries")
    };
    libs.retain(keep);
    ensure!(!libs.is_empty(), "no referenced Metal libraries in batch");
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_common::TempDirGuard;

    #[test]
    fn parts_cover_every_pipeline_and_its_specializations() {
        let original = parse_json(r#"{
            "version": 4,
            "libraries": [{"label":"a"},{"label":"b"}],
            "function_descriptors":{
                "library_function_descriptors":[{"label":"f","library":"a"},{"label":"g","library":"b"}],
                "specialized_function_descriptors":[{"label":"s","function_descriptor":"fnd:f",
                    "constant_values":[{"value":18446744073709551615}]}]
            },
            "pipeline_descriptors":{
                "compute":[{"function":"fnd:s"},{"function":"fnd:g"}],
                "render":[{"nested":[{"function":"fnd:s"}]}]
            }
        }"#).unwrap();
        let first = subset(&original, 0..1).unwrap();
        let last = subset(&original, 1..3).unwrap();
        assert_eq!(first.get("version"), original.get("version"));
        assert_eq!(parse_json(&first.to_json_compact()).unwrap(), first);
        assert!(first.to_json_compact().contains("18446744073709551615"));
        assert_eq!(
            first.get("libraries").unwrap().to_json_compact(),
            r#"[{"label":"a"}]"#
        );
        let functions = groups(&first, "function_descriptors").unwrap();
        assert_eq!(
            functions.iter().map(|g| g.len()).collect::<Vec<_>>(),
            [1, 1]
        );
        assert_eq!(
            last.get("function_descriptors"),
            original.get("function_descriptors")
        );
        assert_eq!(last.get("libraries"), original.get("libraries"));
        let all = |j: &Json| {
            groups(j, "pipeline_descriptors")
                .unwrap()
                .into_iter()
                .flatten()
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!([all(&first), all(&last)].concat(), all(&original));
    }

    #[test]
    fn scripts_only_reference_libraries_inside_the_export() {
        let tmp = TempDirGuard::create_unique("port-metal-script-test").unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let export = root.join("capture");
        fs::create_dir(&export).unwrap();
        let file = export.join("pipelines.mtl4-json");
        let library = root.join("foreign.metallib");
        fs::write(&library, []).unwrap();
        let write = |lib: &Path| {
            fs::write(&file,format!(
            r#"{{"libraries":[{{"path":"{}"}}],"pipeline_descriptors":{{"compute":[{{}}]}}}}"#,lib.display()
        )).unwrap()
        };
        write(&library);
        assert!(prepare(&export)
            .unwrap_err()
            .to_string()
            .contains("unexpected Metal library"));
        let local = export.join("local.metallib");
        fs::write(&local, []).unwrap();
        write(&local);
        assert!(prepare(&export)
            .unwrap()
            .to_json_compact()
            .contains("\"./local.metallib\""));
    }

    #[test]
    fn backend_failures_split_and_every_descriptor_is_required() {
        let tmp = TempDirGuard::create_unique("port-metal-retry-test").unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let lib = dir.join("local.metallib");
        fs::write(&lib, []).unwrap();
        fs::write(
            dir.join("pipelines.mtl4-json"),
            format!(
                r#"{{
            "libraries":[{{"label":"lib","path":"{}"}}],
            "function_descriptors":{{"functions":[{{"label":"f","library":"lib"}}]}},
            "pipeline_descriptors":{{"compute":[
                {{"fn":"fnd:f","id":1}},{{"fn":"fnd:f","id":2}},{{"fn":"fnd:f","id":3}}
            ]}}
        }}"#,
                lib.display()
            ),
        )
        .unwrap();
        let mut seen = Vec::new();
        build_parts(&dir, NativePipelines::Family, |part, file| {
            let j = parse_json(&fs::read_to_string(dir.join(file))?).unwrap();
            let entries = groups(&j, "pipeline_descriptors")?[0];
            if entries.len() == 3 {
                bail!("air-tt: applegpu-nt command failed\nair-tt: air-tt command failed");
            }
            if entries.len() > 1 {
                bail!("cannot read '/tmp/render-123.airp' file");
            }
            assert_eq!(part, seen.len());
            seen.push(entries[0].get("id").unwrap().to_json_compact());
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, ["1", "2", "3"]);
        let mut calls = 0;
        assert!(build_parts(&dir, NativePipelines::Family, |_, _| {
            calls += 1;
            bail!("invalid descriptor")
        })
        .is_err());
        assert_eq!(calls, 1);
        let err = build_parts(&dir, NativePipelines::Family, |_, _| {
            bail!("cannot read '/tmp/specialize-1.metallib' file")
        })
        .unwrap_err();
        assert!(err.to_string().contains("0..1 of 3"));
    }
}
