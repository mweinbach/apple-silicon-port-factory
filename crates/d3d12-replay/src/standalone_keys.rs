//! Resolve a sealed standalone manifest without activating a shader cache.
use anyhow::{bail, Context, Result};
use dxil_metal::precompiled::{Bundle, Platform, StandaloneKeys, VerifiedBundle};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
};

mod diff;
pub(super) use diff::run as compare;

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    platform: &'static str,
    minimum_os: String,
    gpu_family: u32,
    namespace: String,
    inventory_hash: String,
    manifest_hash: String,
    standalone_requests: usize,
    unique_standalone_keys: usize,
    persisted_libraries: usize,
    requests: Vec<Request>,
    libraries: Vec<Library>,
}

#[derive(Serialize)]
struct Request {
    request: String,
    input: String,
    expected_stage: Option<String>,
    library_key: String,
}

#[derive(Serialize)]
struct Library {
    key: String,
    entry_hash: String,
    entry_version: u8,
    producer: &'static str,
    stage: String,
    function_hash: String,
    reflection_hash: String,
    bindings_hash: Option<String>,
    metallib_hash: String,
    metallib_bytes: usize,
}

fn hex(value: u128) -> String {
    format!("{value:032x}")
}

fn report(v: VerifiedBundle, platform: Platform, keys: StandaloneKeys) -> Result<Report> {
    let mut referenced = BTreeSet::new();
    let requests: Vec<_> = keys
        .requests
        .into_iter()
        .map(|(key, r)| {
            referenced.insert(r.library_key);
            Request {
                request: hex(key),
                input: hex(r.input_hash),
                expected_stage: r.expected_stage.map(|s| format!("{s:?}")),
                library_key: hex(r.library_key),
            }
        })
        .collect();
    let libraries: Vec<_> = keys
        .libraries
        .into_iter()
        .map(|(key, s)| Library {
            key: hex(key),
            entry_hash: hex(s.entry_hash),
            entry_version: s.entry_version,
            producer: s.producer.as_str(),
            stage: format!("{:?}", s.stage),
            function_hash: hex(s.function_hash),
            reflection_hash: hex(s.reflection_hash),
            bindings_hash: s.bindings_hash.map(hex),
            metallib_hash: hex(s.metallib_hash),
            metallib_bytes: s.metallib_bytes,
        })
        .collect();
    Ok(Report {
        schema_version: 1,
        platform: platform.as_str(),
        minimum_os: v.minimum_os,
        gpu_family: v.bundle.gpu_family,
        namespace: v.bundle.namespace,
        inventory_hash: hex(v.inventory_hash),
        manifest_hash: hex(keys
            .manifest_hash
            .context("missing standalone manifest hash")?),
        standalone_requests: requests.len(),
        unique_standalone_keys: referenced.len(),
        persisted_libraries: libraries.len(),
        requests,
        libraries,
    })
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<(PathBuf, Platform)> {
    let root = args
        .next()
        .filter(|v| !v.is_empty())
        .context("expected a ShaderCache directory")?;
    let platform = match (args.next().as_deref(), args.next().as_deref(), args.next()) {
        (None, None, None) | (Some("--target"), Some("macos"), None) => Platform::MacOS,
        (Some("--target"), Some("ios"), None) => Platform::Ios,
        (Some("--target"), Some("ios-simulator"), None) => Platform::IosSimulator,
        _ => bail!("expected optional --target macos|ios|ios-simulator"),
    };
    Ok((root.into(), platform))
}

pub fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let (root, platform) = parse(args)?;
    write_report(&load(&root, platform)?)
}

fn load(root: &Path, platform: Platform) -> Result<Report> {
    let (verified, keys) = Bundle::verify_standalone_keys(root, platform)
        .context("verify sealed standalone inventory")?;
    report(verified, platform, keys)
}

fn write_report(doc: &impl Serialize) -> Result<()> {
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    serde_json::to_writer(&mut out, doc)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_keys_separate_targets_and_refuse_ambiguous_arguments() {
        let parse_args = |v: &[&str]| parse(v.iter().map(|s| s.to_string()));
        assert_eq!(parse_args(&["cache"]).unwrap().1, Platform::MacOS);
        for (name, value) in [
            ("macos", Platform::MacOS),
            ("ios", Platform::Ios),
            ("ios-simulator", Platform::IosSimulator),
        ] {
            assert_eq!(
                parse_args(&["dir", "--target", name]).unwrap(),
                (PathBuf::from("dir"), value)
            );
        }
        for args in [
            &[][..],
            &[""],
            &["cache", "--target"],
            &["cache", "--target", "mac"],
            &["cache", "--pso-cache", "cache"],
            &["cache", "--target", "ios", "extra"],
        ] {
            assert!(parse_args(args).is_err());
        }
    }
}
