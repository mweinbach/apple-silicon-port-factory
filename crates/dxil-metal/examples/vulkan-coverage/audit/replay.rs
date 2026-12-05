//! Rebuild the audit's device probes from a verified package. The report
//! provides requested identities, paths for partner ranking and expected
//! results. The package supplies every function and its actual interface.

mod reference;

use super::{
    device::{Device, Functions, Interface, PatchVertex},
    input::sha256,
    report::{probe_counts, Check, Counts, Evidence, Status},
};
use dxil_metal::{
    cache::run_cache_only, vulkan_shader::program::Group, vulkan_store::programs::Package,
};
use objc2::rc::autoreleasepool;
use reference::Reference;
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, ffi::OsString, fs, path::PathBuf};

struct Options {
    package: PathBuf,
    report: PathBuf,
    id: String,
    report_digest: Option<String>,
    json: bool,
    strict: bool,
}

fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
    let mut args = args.into_iter();
    let package = args.next().ok_or("missing package directory")?.into();
    let mut report = None;
    let mut id = None;
    let mut report_digest = None;
    let mut json = false;
    let mut strict = false;
    let digest = |arg: Option<OsString>| {
        arg.and_then(|s| s.into_string().ok())
            .filter(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
            .ok_or("expected a lowercase SHA-256")
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--report") if report.is_none() => {
                report = Some(args.next().ok_or("missing --report path")?.into())
            }
            Some("--id") if id.is_none() => id = Some(digest(args.next())?),
            Some("--report-sha256") if report_digest.is_none() => {
                report_digest = Some(digest(args.next())?)
            }
            Some("--strict") => strict = true,
            Some("--json") => json = true,
            _ => return Err(format!("unexpected replay argument {arg:?}")),
        }
    }
    Ok(Options {
        package,
        report: report.ok_or("replay needs --report")?,
        id: id.ok_or("replay needs --id")?,
        report_digest,
        json,
        strict,
    })
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Origin {
    Entry { module: usize, entry: usize },
    Program(usize),
}

#[derive(Serialize)]
struct Row {
    origin: Origin,
    group: Group,
    metallib_sha256: String,
    expected_load: Check,
    expected_link: Check,
    load: Check,
    link: Check,
}

impl Row {
    fn open(
        &mut self,
        package: &Package,
        device: &Device,
        reference: &mut Reference,
        functions: &mut Functions,
        patches: &mut Vec<PatchVertex>,
    ) -> Result<(), String> {
        let (stored, _) = package.lookup(&self.group).map_err(|e| e.to_string())?;
        let lib = package
            .load(&device.raw, &self.group)
            .map_err(|e| e.to_string())?;
        match self.origin {
            Origin::Program(i) => {
                let p = &mut reference.programs[i];
                let patch = p.probe(i, device, lib, &stored.functions, &stored.interface);
                self.load = p.device_functions.clone();
                self.link = p.link.clone();
                if let Some(patch) = patch? {
                    patches.push(patch);
                }
            }
            Origin::Entry { module, entry } => {
                let m = &mut reference.modules[module];
                let e = &mut m.entries[entry];
                let stage = e.point.stage().ok_or("missing ordinary stage")?;
                let [function] = stored.functions.as_slice() else {
                    return Err("expected one ordinary export".into());
                };
                let name = &function.name;
                let io = Interface::reflect(stage, &stored.interface["reflection"]);
                let f = Device::resolved(lib, name, stage, io)?;
                functions.insert((m.sha256.clone(), entry), f);
                self.load =
                    Check::passed().with(json!({"metal_entry":name,"stage":format!("{stage:?}")}));
                e.device_function = self.load.clone();
            }
        }
        Ok(())
    }
}

/// Recompute entry participation from fresh results. Paths and counts here
/// refer to the supplied report. No original file is read or revalidated.
fn participation(r: &Reference, errors: &mut Vec<String>) -> Value {
    let mut entries = Vec::new();
    let (mut distinct, mut occurrences) = (0usize, 0usize);
    for (i, m) in r.modules.iter().enumerate() {
        for (j, e) in m.entries.iter().enumerate() {
            let actual = Evidence::for_entry(e, &r.programs);
            if actual != e.default_direct {
                errors.push(format!("entry evidence differs for module {i}, entry {j}"));
            }
            if actual.metal_link.is_some() {
                distinct += 1;
                occurrences += m.paths.len();
            }
            entries.push(
                json!({"sha256":m.sha256,"module_index":i,"entry_index":j,"execution_model":e.point.execution_model,
                "name":e.point.name,"report_occurrences":m.paths.len(),
                "device_function":actual.device_function,"metal_link":actual.metal_link}),
            );
        }
    }
    for (key, n) in [("files", occurrences), ("unique", distinct)] {
        if r.summary[key]["all"]["default_direct"]["metal_link"] != n {
            errors.push(format!("default {key} link count differs"));
        }
    }
    json!({"linked_distinct_entries":distinct,"linked_report_occurrences":occurrences,"entries":entries})
}

fn compare(opts: &Options) -> Result<(u8, Value), String> {
    let bytes = fs::read(&opts.report).map_err(|e| format!("reading source report: {e}"))?;
    let report_digest = sha256(&bytes);
    if opts
        .report_digest
        .as_ref()
        .is_some_and(|s| s != &report_digest)
    {
        return Err("source report SHA-256 mismatch".into());
    }
    let mut reference: Reference =
        serde_json::from_slice(&bytes).map_err(|e| format!("source report: {e}"))?;
    let package = Package::open(&opts.package).map_err(|e| format!("opening package: {e}"))?;
    if package.id() != opts.id {
        return Err("package inventory ID mismatch".into());
    }
    let mut rows = reference.take_requests(&package)?;
    let device = Device::open()?;
    let mut functions = Functions::new();
    let mut patches = Vec::new();
    let mut errors = Vec::new();
    for row in &mut rows {
        if let Err(e) = autoreleasepool(|_| {
            row.open(
                &package,
                &device,
                &mut reference,
                &mut functions,
                &mut patches,
            )
        }) {
            if row.load.status == Status::Passed {
                errors.push(format!(
                    "post-tessellation interface for {:?}: {e}",
                    row.group.label
                ));
            } else {
                row.load = Check::error(e);
            }
        }
    }
    let probes = device.link(&mut reference.modules, &functions, &patches);
    let mut loaded = Counts::default();
    let mut linked = Counts::default();
    for row in &mut rows {
        if let Origin::Entry { module, entry } = row.origin {
            row.link = reference.modules[module].entries[entry]
                .synthetic_link
                .clone();
        }
        loaded.add(&row.load, 1);
        linked.add(&row.link, 1);
        if row.load.status != Status::Passed
            || !matches!(row.link.status, Status::Passed | Status::Unsupported)
        {
            errors.push(format!("device failure for {:?}", row.group.label));
        }
        if row.load != row.expected_load || row.link != row.expected_link {
            errors.push(format!("device evidence differs for {:?}", row.group.label));
        }
    }
    let (counts, post) = probe_counts(&probes);
    for (i, probe) in probes.iter().enumerate() {
        if reference.ordinary_probes.get(i) != Some(probe) {
            errors.push(format!("ordinary probe {i} differs"));
        }
    }
    let identity = device.identity();
    if probes.len() != reference.ordinary_probes.len()
        || reference.device["ordinary_pipeline_builds"] != identity["ordinary_pipeline_builds"]
        || reference.summary["ordinary_probes"] != json!(counts)
        || reference.summary["post_tessellation_probes"] != json!(post)
        || counts.error != 0
    {
        errors.push("ordinary probe counts differ or a build failed".into());
    }
    let entries = participation(&reference, &mut errors);
    let distinct_libraries = rows
        .iter()
        .map(|r| &r.metallib_sha256)
        .collect::<BTreeSet<_>>()
        .len();
    let complete = linked.passed == rows.len();
    let code = if !errors.is_empty() {
        4
    } else if opts.strict && !complete {
        5
    } else {
        0
    };
    eprintln!("{} package requests loaded, {} participated in links, {} unsupported. {} ordinary probes linked, including {} post-tessellation.",
        loaded.passed,linked.passed,linked.unsupported,counts.passed,post.passed);
    Ok((
        code,
        json!({
            "inventory_sha256":package.id(),"report_sha256":report_digest,
            "compiler":package.inventory().compiler,"target":package.inventory().target,"device":identity,
            "original_validation":"not_run","translation":"not_run","offline_build":"not_run",
            "vulkan":super::untested_vulkan(),
            "requests":rows,"ordinary_probes":probes,"default_direct":entries,"errors":errors,
            "summary":{"exit_code":code,"matched":errors.is_empty(),"all_requests_linked":complete,
                "package_requests":rows.len(),"distinct_libraries":distinct_libraries,"load":loaded,"link":linked,
                "ordinary_probes":counts,"post_tessellation_probes":post}
        }),
    ))
}

fn collect(opts: &Options) -> (u8, Value) {
    let (code, mut result) = run_cache_only(|| compare(opts)).unwrap_or_else(|e| {
        (
            4,
            json!({"errors":[e],"summary":{"exit_code":4,"matched":false}}),
        )
    });
    result["schema_version"] = json!(1);
    result["mode"] = json!("package_replay");
    result["strict"] = json!(opts.strict);
    (code, result)
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> Result<u8, String> {
    let opts = parse(args)?;
    let (code, result) = collect(&opts);
    for e in result["errors"].as_array().unwrap() {
        eprintln!("{}", e.as_str().unwrap());
    }
    eprintln!("Package replay matched = {}. No original validation, source build, Vulkan pipeline, draw or dispatch. Exit {code}.",result["summary"]["matched"]);
    if opts.json {
        super::write_report(&result)?;
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_requires_exact_identity_and_rejects_source_options() {
        let id = "a".repeat(64);
        let args = ["package", "--report", "prior.json", "--id", id.as_str()];
        let parse_args = |args: Vec<&str>| parse(args.into_iter().map(OsString::from));
        assert!(parse_args(args.to_vec()).is_ok());
        assert!(parse_args(args[..3].to_vec()).is_err());
        assert!(parse_args(vec!["package", "--id", &id]).is_err());
        for tail in [
            vec!["--id", &id],
            vec!["--report-sha256", "short"],
            vec!["--spirv-val", "tool"],
            vec!["--metallib"],
        ] {
            assert!(parse_args(args.into_iter().chain(tail).collect()).is_err());
        }
    }
}
