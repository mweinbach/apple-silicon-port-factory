//! Compare the standalone requests shared by two verified inventories.
//! Library keys include the compiler namespace, so a key is local to one side.
use super::{load, parse, write_report, Library, Report};
use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Serialize)]
struct Inventory<'a> {
    namespace: &'a str,
    inventory_hash: &'a str,
    unique_standalone_keys: usize,
    persisted_libraries: usize,
}

impl<'a> From<&'a Report> for Inventory<'a> {
    fn from(r: &'a Report) -> Self {
        Self {
            namespace: &r.namespace,
            inventory_hash: &r.inventory_hash,
            unique_standalone_keys: r.unique_standalone_keys,
            persisted_libraries: r.persisted_libraries,
        }
    }
}

#[derive(Serialize)]
struct Comparison<'a> {
    schema_version: u32,
    platform: &'static str,
    minimum_os: &'a str,
    gpu_family: u32,
    manifest_hash: &'a str,
    baseline: Inventory<'a>,
    candidate: Inventory<'a>,
    standalone_requests: usize,
    rekeyed_requests: usize,
    library_pairs: usize,
    changed_library_pairs: usize,
    changed_requests: usize,
    differences: Vec<Difference<'a>>,
}

#[derive(Serialize)]
struct Difference<'a> {
    request: &'a str,
    input: &'a str,
    baseline_key: &'a str,
    candidate_key: &'a str,
    fields: Vec<&'static str>,
}

fn changes(a: &Library, b: &Library) -> Vec<&'static str> {
    let mut out = Vec::new();
    for (field, changed) in [
        ("producer", a.producer != b.producer),
        ("stage", a.stage != b.stage),
        ("function", a.function_hash != b.function_hash),
        ("reflection", a.reflection_hash != b.reflection_hash),
        ("bindings", a.bindings_hash != b.bindings_hash),
        (
            "metallib",
            a.metallib_hash != b.metallib_hash || a.metallib_bytes != b.metallib_bytes,
        ),
        ("entry_version", a.entry_version != b.entry_version),
    ] {
        if changed {
            out.push(field);
        }
    }
    // A raw entry also contains the key and its checksum. An unexplained
    // change at a fixed key must still be visible.
    if out.is_empty() && a.key == b.key && a.entry_hash != b.entry_hash {
        out.push("entry_encoding");
    }
    out
}

fn lookup<'a>(r: &'a Report, key: &str) -> Result<&'a Library> {
    // Both arrays are emitted in key order from the verifier's BTreeMaps.
    let i = r
        .libraries
        .binary_search_by(|s| s.key.as_str().cmp(key))
        .map_err(|_| anyhow::anyhow!("missing verified library {key}"))?;
    Ok(&r.libraries[i])
}

fn compare<'a>(a: &'a Report, b: &'a Report) -> Result<Comparison<'a>> {
    ensure!(
        a.platform == b.platform && a.gpu_family == b.gpu_family && a.minimum_os == b.minimum_os,
        "different library targets"
    );
    ensure!(
        a.manifest_hash == b.manifest_hash && a.requests.len() == b.requests.len(),
        "different standalone request manifests"
    );
    let mut pairs = BTreeSet::new();
    let mut changed = BTreeSet::new();
    let mut differences = Vec::new();
    let mut rekeyed_requests = 0;
    for (old, new) in a.requests.iter().zip(&b.requests) {
        ensure!(
            old.request == new.request
                && old.input == new.input
                && old.expected_stage == new.expected_stage,
            "inconsistent standalone request"
        );
        let before = lookup(a, &old.library_key)?;
        let after = lookup(b, &new.library_key)?;
        let pair = (&before.key, &after.key);
        pairs.insert(pair);
        rekeyed_requests += usize::from(before.key != after.key);
        let fields = changes(before, after);
        if !fields.is_empty() {
            changed.insert(pair);
            differences.push(Difference {
                request: &old.request,
                input: &old.input,
                baseline_key: &before.key,
                candidate_key: &after.key,
                fields,
            });
        }
    }
    Ok(Comparison {
        schema_version: 1,
        platform: a.platform,
        minimum_os: &a.minimum_os,
        gpu_family: a.gpu_family,
        manifest_hash: &a.manifest_hash,
        baseline: a.into(),
        candidate: b.into(),
        standalone_requests: a.requests.len(),
        rekeyed_requests,
        library_pairs: pairs.len(),
        changed_library_pairs: changed.len(),
        changed_requests: differences.len(),
        differences,
    })
}

pub(crate) fn run(mut args: impl Iterator<Item = String>) -> Result<()> {
    let baseline = args
        .next()
        .filter(|v| !v.is_empty())
        .context("missing baseline ShaderCache")?;
    let (candidate, target) =
        parse(args).context("expected candidate ShaderCache and optional target")?;
    let a = load(baseline.as_ref(), target).context("baseline")?;
    let b = load(&candidate, target).context("candidate")?;
    let diff = compare(&a, &b)?;
    write_report(&diff)?;
    if diff.changed_requests != 0 {
        bail!(
            "library contents or metadata changed for {} standalone requests",
            diff.changed_requests
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::standalone_keys::Request;

    fn fixture(key: &str) -> Report {
        let requests = ["a", "b"]
            .into_iter()
            .map(|request| Request {
                request: request.into(),
                input: "same input".into(),
                expected_stage: None,
                library_key: key.into(),
            })
            .collect();
        let make = |id: &str| Library {
            key: id.into(),
            entry_hash: id.into(),
            entry_version: 4,
            producer: "native-dxil",
            stage: "Compute".into(),
            function_hash: "entry".into(),
            reflection_hash: "reflection".into(),
            bindings_hash: Some("bindings".into()),
            metallib_hash: "library".into(),
            metallib_bytes: 128,
        };
        Report {
            schema_version: 1,
            namespace: key.into(),
            inventory_hash: key.into(),
            manifest_hash: "records".into(),
            platform: "macos",
            gpu_family: 1009,
            minimum_os: "27.0.0".into(),
            standalone_requests: 2,
            unique_standalone_keys: 1,
            persisted_libraries: 2,
            requests,
            libraries: vec![make(key), make("z")],
        }
    }

    #[test]
    fn distinguish_rekeying_aliases_and_changes_to_one_component() {
        let a = fixture("x");
        let mut b = fixture("y");
        b.libraries[1].stage = "Mesh".into(); // Linked-only, never paired.
        let r = compare(&a, &b).unwrap();
        assert_eq!(
            (r.rekeyed_requests, r.library_pairs, r.changed_requests),
            (2, 1, 0)
        );
        b.libraries[0].bindings_hash = None;
        let r = compare(&a, &b).unwrap();
        assert_eq!((r.changed_requests, r.changed_library_pairs), (2, 1));
        assert!(r.differences.iter().all(|d| d.fields == ["bindings"]));
        b.requests[1].library_key = "z".into();
        b.unique_standalone_keys = 2;
        let r = compare(&a, &b).unwrap();
        assert_eq!((r.library_pairs, r.changed_library_pairs), (2, 2));
        assert_eq!(r.differences[1].fields, ["stage"]);
    }

    #[test]
    fn reject_incomparable_inputs_and_surface_raw_encoding_changes() {
        let a = fixture("x");
        let mut b = fixture("x");
        b.libraries[0].entry_hash = "unequal".into();
        assert_eq!(
            compare(&a, &b).unwrap().differences[0].fields,
            ["entry_encoding"]
        );
        b.libraries[0].metallib_bytes += 4;
        b.libraries[0].reflection_hash.clear();
        assert_eq!(
            compare(&a, &b).unwrap().differences[0].fields,
            ["reflection", "metallib"]
        );
        b.gpu_family -= 1;
        assert!(compare(&a, &b).is_err());
        b.gpu_family += 1;
        b.manifest_hash.clear();
        assert!(compare(&a, &b).is_err());
        let mut b = fixture("x");
        b.requests[0].input.clear();
        assert!(compare(&a, &b).is_err());
        let mut b = fixture("x");
        b.libraries.remove(0);
        assert!(compare(&a, &b).is_err());
    }
}
