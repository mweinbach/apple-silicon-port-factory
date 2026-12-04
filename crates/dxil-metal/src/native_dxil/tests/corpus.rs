//! Explicit read-only corpus tests. Supply the portable PSO recipes directory.
//! Count unique recipes, including declines. Never substitute transformed input.
use super::*;
use crate::pso_manifest::{PortablePsoManifest, PsoRecipe};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn replay(mut check: impl FnMut(&Translation)) {
    replay_selected(|_| true, |_, t| check(t));
}

pub(super) fn replay_selected(
    mut select: impl FnMut(&[u8]) -> bool,
    mut check: impl FnMut(&[u8], &Translation),
) {
    let dir = std::env::var_os("PORT_NATIVE_DXIL_MANIFEST")
        .expect("set the directory containing records.p2m and blobs/");
    let m = PortablePsoManifest::load(dir).unwrap();
    let summary = m.inspect(true);
    assert!(summary.clean_tail && summary.missing_blobs == 0 && summary.corrupt_blobs == 0);
    let opts = CompileOptions::default();
    let mut seen = BTreeSet::new();
    let mut ok = 0;
    let mut skipped = 0;
    let mut errors = 0;
    let mut declines = BTreeMap::new();
    let mut changes = BTreeMap::new();
    let mut changed = 0;
    for e in &m.entries {
        let PsoRecipe::Compute {
            cs_hash, rs_hash, ..
        } = e.recipe
        else {
            continue;
        };
        if !seen.insert(e.key) {
            continue;
        }
        let bytes = m.read_blob(cs_hash).unwrap();
        if !select(&bytes) {
            skipped += 1;
            continue;
        }
        let desc = RootSignatureDesc::from_blob(&m.read_blob(rs_hash).unwrap()).unwrap();
        let rs = RootSignature::new_deferred(desc);
        let req = CompileRequest::new(&bytes, Some(&rs), &opts);
        match translate(&req) {
            Ok(t) => {
                assert_eq!(
                    t,
                    translate(&req).unwrap(),
                    "nondeterministic translation of {cs_hash:032x}"
                );
                let baseline = translate_unoptimized(&req).unwrap();
                assert!(baseline.optimizations.is_empty());
                assert_eq!(baseline.source_entry, t.source_entry);
                assert_eq!(baseline.reflection, t.reflection);
                if !t.optimizations.is_empty() {
                    changed += 1;
                }
                for edit in &t.optimizations {
                    *changes.entry(edit.pass).or_insert(0usize) += 1;
                }
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(&bytes, &t)))
                    .is_err()
                {
                    eprintln!("FAIL {cs_hash:032x} root {rs_hash:032x}");
                    errors += 1;
                } else {
                    eprintln!("OK {cs_hash:032x} root {rs_hash:032x}");
                    ok += 1;
                }
            }
            Err(e) if e.is_unsupported() => {
                eprintln!("DECLINE {cs_hash:032x} {e}");
                *declines.entry(e.to_string()).or_insert(0u32) += 1;
            }
            Err(e) => {
                eprintln!("ERROR {cs_hash:032x} {e}");
                errors += 1;
            }
        }
    }
    assert_eq!(seen.len(), summary.compute);
    if skipped != 0 {
        eprintln!(
            "selected {} of {} recipes, skipped {skipped}",
            seen.len() - skipped,
            seen.len()
        );
    }
    for (why, count) in &declines {
        eprintln!("{count} {why}");
    }
    eprintln!("optional passes changed {changed} recipes, edits by pass {changes:?}");
    eprintln!(
        "manifest {:032x}, {} unique compute recipes, {ok} passed, {} declined, {errors} errors",
        summary.content_digest,
        seen.len() - skipped,
        declines.values().sum::<u32>()
    );
    assert_eq!(errors, 0);
    assert!(ok > 0, "no accepted inputs");
}

#[test]
#[ignore = "requires PORT_NATIVE_DXIL_MANIFEST"]
fn translate_manifest() {
    replay(|_| {});
}
