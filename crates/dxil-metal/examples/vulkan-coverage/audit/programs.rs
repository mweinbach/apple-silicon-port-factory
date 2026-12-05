//! Explicit, ordered programs and independent probes for extension stages.
//! Keep the exact validated words alive. Reopening a path later could compile
//! different bytes under the original digest.

use super::{
    device::{Device, PatchVertex},
    input::{sha256, Binary},
    report::{Check, Module, Status},
};
use dxil_metal::{
    cache::run_cache_only,
    pso_cache::Library,
    spirv_metal::MetalToolchain,
    vulkan_shader::{
        program::{self, Group, Input, Stage},
        Failure,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

#[derive(Default)]
pub struct Programs {
    pub manifests: Vec<Value>,
    pub rows: Vec<Program>,
    selected: BTreeSet<String>,
    singletons: BTreeSet<(String, Option<u32>, String)>,
    words: BTreeMap<String, Vec<u32>>,
}

#[derive(Serialize, Deserialize)]
pub struct Program {
    // None identifies an automatic singleton. Otherwise (manifest, array index).
    pub source: Option<(usize, usize)>,
    pub group: Group,
    pub inputs: Check,
    pub msl: Check,
    pub metallib: Check,
    pub device_functions: Check,
    pub link: Check,
}

impl Program {
    fn new(source: Option<(usize, usize)>, group: Group) -> Self {
        Self {
            source,
            group,
            inputs: Check::default(),
            msl: Check::default(),
            metallib: Check::default(),
            device_functions: Check::default(),
            link: Check::default(),
        }
    }

    pub fn uses_defaults(&self) -> bool {
        self.group
            .stages
            .iter()
            .all(|i| i.specialization.is_empty())
    }

    /// The caller has loaded the exact bytes and checked all exports. Keep
    /// the backend link separate from any optional cross-library descriptor.
    pub fn probe(
        &mut self,
        index: usize,
        device: &Device,
        lib: Library,
        functions: &[program::Function],
        interface: &Value,
    ) -> Result<Option<PatchVertex>, String> {
        self.device_functions = Check::passed().with(json!({"count":functions.len()}));
        self.link = match self
            .group
            .link_model()
            .and_then(|model| program::link(&device.raw, &lib, model, functions, interface))
        {
            Ok(()) => Check::passed(),
            Err(e) => failure(e),
        };
        if self.link.status != Status::Passed {
            return Ok(None);
        }
        PatchVertex::from_linked(index, self, functions, interface, lib)
    }
}

impl Programs {
    pub fn read(files: &[PathBuf], errors: &mut Vec<String>) -> Self {
        let mut out = Self::default();
        for path in files {
            let mut record = json!({"path":path.display().to_string()});
            let mut parse = || -> Result<(), String> {
                let bytes = fs::read(path).map_err(|e| e.to_string())?;
                record["sha256"] = json!(sha256(&bytes));
                let groups: Vec<Group> =
                    serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                if groups.is_empty() {
                    return Err("empty program list".into());
                }
                record["groups"] = json!(groups.len());
                for (index, group) in groups.into_iter().enumerate() {
                    out.selected
                        .extend(group.stages.iter().map(|i| i.sha256.clone()));
                    if let [i] = group.stages.as_slice() {
                        if i.specialization.is_empty() && group.validate().is_ok() {
                            out.singletons
                                .insert((i.sha256.clone(), i.model, i.entry.clone()));
                        }
                    }
                    out.rows
                        .push(Program::new(Some((out.manifests.len(), index)), group));
                }
                Ok(())
            };
            if let Err(e) = parse() {
                errors.push(format!("program list {}: {e}", path.display()));
                record["error"] = json!(e);
            }
            out.manifests.push(record);
        }
        out
    }

    pub fn retain(&mut self, digest: &str, binary: Binary) {
        let mut needed = self.selected.contains(digest);
        for p in &binary.points {
            if p.ordinary() {
                continue;
            }
            needed = true;
            // A complete group may link even when an isolated stage cannot.
            // Keep both experiments. An explicit identical singleton suffices.
            let key = (digest.to_owned(), p.execution_model, p.name.clone());
            if !self.singletons.contains(&key) {
                let group = Group {
                    label: format!("{} {:?} ({digest})", p.model, p.name),
                    stages: vec![Input {
                        sha256: key.0,
                        model: key.1,
                        entry: key.2,
                        specialization: vec![],
                    }],
                };
                self.rows.push(Program::new(None, group));
            }
        }
        if needed {
            self.words.insert(digest.to_owned(), binary.words);
        }
    }

    pub fn run(
        &mut self,
        modules: &mut [Module],
        tools: Option<&MetalToolchain>,
        device: Option<&Device>,
        errors: &mut Vec<String>,
    ) -> Vec<PatchVertex> {
        let mut patches = Vec::new();
        let indices: BTreeMap<_, _> = modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m.sha256.clone(), i))
            .collect();
        for (index, row) in self.rows.iter_mut().enumerate() {
            row.inputs = resolve(&row.group, index, &indices, modules);
            if row.inputs.status != Status::Passed {
                continue;
            }
            let stages = row
                .group
                .stages
                .iter()
                .map(|i| {
                    Ok(Stage {
                        words: self
                            .words
                            .get(&i.sha256)
                            .ok_or_else(|| Failure::Compiler("lost validated input".into()))?,
                        model: i.execution_model()?,
                        entry: &i.entry,
                        specialization: &i.specialization,
                    })
                })
                .collect::<Result<Vec<_>, Failure>>();
            let translation = stages.and_then(|stages| program::translate(&stages));
            let t = match translation {
                Ok(t) => t,
                // A group can be invalid even when each original passes
                // spirv-val, for example incompatible ray payloads.
                Err(e @ Failure::Invalid(_)) => {
                    row.msl = Check::new(Status::Invalid, e);
                    continue;
                }
                Err(e) => {
                    row.msl = failure(e);
                    continue;
                }
            };
            row.msl = Check::passed().with(json!({
                "sha256":sha256(t.msl.as_bytes()), "bytes":t.msl.len(),
                "functions":t.functions, "interface":t.interface,
            }));
            let Some(tools) = tools else { continue };
            let bytes = match tools.compile(&t.msl) {
                Ok(bytes) => bytes,
                Err(e) => {
                    row.metallib = Check::error(e);
                    continue;
                }
            };
            let Some(target) = tools.target() else {
                row.metallib = Check::error("missing offline deployment target");
                continue;
            };
            if let Err(e) = target.check_deployment(&bytes) {
                row.metallib = Check::error(e);
                continue;
            }
            row.metallib = Check::passed().with(json!({
                "sha256":sha256(&bytes), "bytes":bytes.len(),
                "msl_key":format!("{:032x}",tools.key(&t.msl)),
            }));
            let Some(device) = device else { continue };
            objc2::rc::autoreleasepool(|_| {
                run_cache_only(|| {
                    let lib = match program::load_library(&device.raw, &bytes).and_then(|lib| {
                        program::check_functions(&lib, &t.functions)?;
                        Ok(lib)
                    }) {
                        Ok(lib) => lib,
                        Err(e) => {
                            row.device_functions = failure(e);
                            return;
                        }
                    };
                    match row.probe(index, device, lib, &t.functions, &t.interface) {
                        Ok(Some(p)) => patches.push(p),
                        Ok(None) => (),
                        Err(e) => errors.push(format!("program {index} patch interface: {e}")),
                    }
                })
            });
        }
        patches
    }
}

pub fn failure(e: Failure) -> Check {
    // Failure::Invalid here can concern a program, specialization or compiler
    // restriction. It is never an external verdict on the original bytes.
    match e {
        Failure::Unsupported(_) => Check::unsupported(e),
        _ => Check::error(e),
    }
}

fn resolve(
    group: &Group,
    index: usize,
    indices: &BTreeMap<String, usize>,
    modules: &mut [Module],
) -> Check {
    if let Err(e) = group.validate() {
        return failure(e);
    }
    let mut result = Check::passed();
    for i in &group.stages {
        let Some(&module) = indices.get(&i.sha256) else {
            return Check::error(format!("no inventoried module {}", i.sha256));
        };
        let m = &mut modules[module];
        let entry = m
            .entries
            .iter_mut()
            .find(|e| e.point.execution_model == i.model && e.point.name == i.entry);
        if let Some(e) = entry {
            if e.programs.last() != Some(&index) {
                e.programs.push(index);
            }
        } else if m.original.status == Status::Passed {
            return Check::error(format!(
                "{} has no {:?} entry {:?}",
                i.sha256, i.model, i.entry
            ));
        }
        match m.original.status {
            Status::Passed if m.declarations.status == Status::Passed => (),
            Status::Invalid => {
                result = Check::new(Status::Invalid, format!("invalid original {}", i.sha256))
            }
            Status::NotRun => return Check::default(),
            _ => return Check::error(format!("input check failed for {}", i.sha256)),
        }
    }
    result
}
