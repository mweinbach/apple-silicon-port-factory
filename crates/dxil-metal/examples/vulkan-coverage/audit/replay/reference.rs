//! Treat the source report as a comparison target. Only a verified package
//! supplies library bytes, export signatures and host interfaces.

use super::{Origin, Row};
use crate::audit::{
    programs::Program,
    report::{Check, Level, Module, Status},
};
use dxil_metal::{
    vulkan_shader::program::{Group, Input},
    vulkan_store::programs::Package,
    ShaderStage,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem::take,
};

#[derive(Deserialize)]
pub struct Reference {
    schema_version: u32,
    requested: Level,
    validator: Value,
    compiler: Value,
    setup_errors: Vec<String>,
    inventory_errors: Vec<String>,
    pub device: Value,
    pub summary: Value,
    pub modules: Vec<Module>,
    pub programs: Vec<Program>,
    pub ordinary_probes: Vec<Check>,
}

// Return the expected package record without taking any metadata from the
// package itself. This is also the selection rule in package-programs.jq.
fn expected(
    group: &Group,
    msl: &Check,
    lib: &Check,
    functions: Value,
    interface: Value,
) -> Result<Value, String> {
    if msl.status != Status::Passed {
        return Err(format!("missing MSL evidence for {:?}", group.label));
    }
    Ok(
        json!({"request":group,"functions":functions,"interface":interface,
        "msl_sha256":msl.evidence["sha256"], "metallib_sha256":lib.evidence["sha256"]}),
    )
}

fn select(lib: &Check, load: &Check, link: &Check) -> Result<bool, String> {
    if lib.status == Status::Passed {
        return Ok(true);
    }
    if load.status != Status::NotRun || link.status != Status::NotRun {
        return Err("device claim without a library".into());
    }
    Ok(false)
}

impl Reference {
    fn profile(&self, package: &Package) -> Result<(), String> {
        if self.schema_version != 1
            || self.requested != Level::SyntheticLink
            || self.summary["inventory_complete"] != true
            || !self.setup_errors.is_empty()
            || !self.inventory_errors.is_empty()
        {
            return Err(
                "expected a v1 --pso report with a complete file inventory and working tools"
                    .into(),
            );
        }
        let inv = package.inventory();
        let flags = if inv.validation.scalar_block_layout {
            json!(["--scalar-block-layout"])
        } else {
            json!([])
        };
        if self.compiler["build"] != inv.compiler
            || self.compiler["target"] != inv.target
            || self.compiler["metal_toolchain"] != inv.toolchain
            || self.validator["target_env"] != inv.validation.target_env
            || self.validator["flags"] != flags
        {
            return Err(
                "package and report disagree on compiler, target, toolchain or validation profile"
                    .into(),
            );
        }
        Ok(())
    }

    /// Check the complete request set before any device work. Move the
    /// expected results out so no old link can count in the second run.
    pub fn take_requests(&mut self, package: &Package) -> Result<Vec<Row>, String> {
        self.profile(package)?;
        let mut labels = BTreeSet::new();
        let mut rows = Vec::new();
        let mut add = |origin,
                       group: Group,
                       record: Value,
                       load: &mut Check,
                       link: &mut Check|
         -> Result<(), String> {
            if !labels.insert(group.label.clone()) {
                return Err(format!("duplicate request {:?}", group.label));
            }
            let (stored, _) = package.lookup(&group).map_err(|e| e.to_string())?;
            if json!(stored) != record {
                return Err(format!(
                    "package artifacts, functions or interface differ for {:?}",
                    group.label
                ));
            }
            rows.push(Row {
                origin,
                group,
                metallib_sha256: stored.metallib_sha256.clone(),
                expected_load: take(load),
                expected_link: take(link),
                load: Check::default(),
                link: Check::default(),
            });
            Ok(())
        };
        let mut entries = BTreeMap::new();
        let mut digests = BTreeSet::new();
        let mut paths = BTreeSet::new();
        for (i, m) in self.modules.iter_mut().enumerate() {
            if !digests.insert(&m.sha256)
                || m.paths.is_empty()
                || !m.paths.iter().all(|p| paths.insert((p.root, &p.path)))
            {
                return Err("duplicate module or ambiguous file occurrences".into());
            }
            let accepted =
                m.original.status == Status::Passed && m.declarations.status == Status::Passed;
            for (j, e) in m.entries.iter_mut().enumerate() {
                let point = &e.point;
                // Only accepted modules need unambiguous entry identities.
                // Keep recovered declarations in malformed files as reported.
                if accepted
                    && entries
                        .insert((&m.sha256, point.execution_model, &point.name), &e.programs)
                        .is_some()
                {
                    return Err("duplicate accepted entry".into());
                }
                for &p in &e.programs {
                    let row = self.programs.get(p).ok_or("out-of-range program index")?;
                    if !row.group.stages.iter().any(|s| {
                        s.sha256 == m.sha256
                            && s.model == point.execution_model
                            && s.entry == point.name
                    }) {
                        return Err(format!("wrong entry reference to program {p}"));
                    }
                }
                if !select(&e.metallib, &e.device_function, &e.synthetic_link)? {
                    continue;
                }
                if !accepted {
                    return Err("ordinary library from an unvalidated original".into());
                }
                let kind = match point.stage() {
                    Some(ShaderStage::Vertex) => "vertex",
                    Some(ShaderStage::Fragment) => "fragment",
                    Some(ShaderStage::Compute) => "kernel",
                    _ => return Err("unexpected ordinary stage".into()),
                };
                let group = Group {
                    ray_groups: None,
                    label: format!("ordinary/{}/{j}", m.sha256),
                    stages: vec![Input {
                        sha256: m.sha256.clone(),
                        model: point.execution_model,
                        entry: point.name.clone(),
                        specialization: vec![],
                    }],
                };
                let ms = &e.msl.evidence;
                let record = expected(
                    &group,
                    &e.msl,
                    &e.metallib,
                    json!([{"name":ms["metal_entry"],"kind":kind}]),
                    json!({"schema":"vulkan-stage/v1","reflection":ms["reflection"]}),
                )?;
                add(
                    Origin::Entry {
                        module: i,
                        entry: j,
                    },
                    group,
                    record,
                    &mut e.device_function,
                    &mut e.synthetic_link,
                )?;
            }
        }
        if self.summary["files"]["modules"] != paths.len()
            || self.summary["unique"]["modules"] != digests.len()
        {
            return Err("file or module count differs from the report inventory".into());
        }
        for (i, p) in self.programs.iter_mut().enumerate() {
            if !select(&p.metallib, &p.device_functions, &p.link)? {
                continue;
            }
            if p.inputs.status != Status::Passed
                || !p.group.stages.iter().all(|s| {
                    entries
                        .get(&(&s.sha256, s.model, &s.entry))
                        .is_some_and(|refs| refs.contains(&i))
                })
            {
                return Err(format!(
                    "missing validated original or stage association for program {i}"
                ));
            }
            let record = expected(
                &p.group,
                &p.msl,
                &p.metallib,
                p.msl.evidence["functions"].clone(),
                p.msl.evidence["interface"].clone(),
            )?;
            add(
                Origin::Program(i),
                p.group.clone(),
                record,
                &mut p.device_functions,
                &mut p.link,
            )?;
        }
        if rows.is_empty() || labels.len() != package.inventory().programs.len() {
            return Err("package must contain exactly the successful library requests".into());
        }
        Ok(rows)
    }
}
