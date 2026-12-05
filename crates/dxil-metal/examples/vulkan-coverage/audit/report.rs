//! Keep original validation independent of compiler declines and later errors.
//! Counts are available both per distinct module and per path occurrence.

use super::input::{EntryPoint, Location};
use super::programs::Program;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    NotRun,
    Passed,
    Invalid,
    Unsupported,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub status: Status,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub evidence: Value,
}

impl Check {
    pub fn new(status: Status, detail: impl ToString) -> Self {
        Self {
            status,
            detail: detail.to_string(),
            evidence: Value::Null,
        }
    }

    pub fn passed() -> Self {
        Self::new(Status::Passed, "")
    }

    pub fn unsupported(reason: impl ToString) -> Self {
        Self::new(Status::Unsupported, reason)
    }

    pub fn error(reason: impl ToString) -> Self {
        Self::new(Status::Error, reason)
    }

    pub fn with(mut self, evidence: Value) -> Self {
        self.evidence = evidence;
        self
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Module {
    pub sha256: String,
    pub bytes: usize,
    pub paths: Vec<Location>,
    pub original: Check,
    pub declarations: Check,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Entry {
    #[serde(flatten)]
    pub point: EntryPoint,
    pub optimized_spirv: Check,
    pub msl: Check,
    pub metallib: Check,
    pub device_function: Check,
    pub synthetic_link: Check,
    /// Indices into the separate program results, including partial attempts.
    pub programs: Vec<usize>,
    pub(super) default_direct: Evidence,
    // The audit never creates Vulkan objects, records commands or reads back a dispatch.
    pub dispatch: Status,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    #[default]
    Translation,
    Metallib,
    SyntheticLink,
}

#[derive(Debug, Default, Serialize)]
pub struct Counts {
    pub passed: usize,
    pub invalid: usize,
    pub unsupported: usize,
    pub error: usize,
    pub not_run: usize,
}

impl Counts {
    pub(super) fn add(&mut self, check: &Check, weight: usize) {
        *match check.status {
            Status::Passed => &mut self.passed,
            Status::Invalid => &mut self.invalid,
            Status::Unsupported => &mut self.unsupported,
            Status::Error => &mut self.error,
            Status::NotRun => &mut self.not_run,
        } += weight;
    }
}

pub(super) fn probe_counts(probes: &[Check]) -> (Counts, Counts) {
    let mut all = Counts::default();
    let mut post = Counts::default();
    for check in probes {
        all.add(check, 1);
        if check.evidence["kind"] == "post_tessellation_fragment" {
            post.add(check, 1);
        }
    }
    (all, post)
}

/// A source entry can participate in several groups and in its own stage
/// probe. Count it once per phase. A specialized variant cannot fill a gap in
/// the default survey. No claim about unrequested specialization values.
#[derive(Debug, Default, Serialize)]
pub struct Direct {
    pub msl: usize,
    pub metallib: usize,
    pub device_function: usize,
    pub metal_link: usize,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Origin {
    Entry,
    Program(usize),
}

/// Each non-null field points directly to the evidence counted for that step.
/// Prefer the entry itself, then the first successful default program.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Evidence {
    msl: Option<Origin>,
    metallib: Option<Origin>,
    pub(super) device_function: Option<Origin>,
    pub(super) metal_link: Option<Origin>,
}

impl Evidence {
    pub(super) fn for_entry(entry: &Entry, programs: &[Program]) -> Self {
        let first = |own: &Check, phase: fn(&Program) -> &Check| {
            if own.status == Status::Passed {
                return Some(Origin::Entry);
            }
            entry
                .programs
                .iter()
                .copied()
                .find(|&i| {
                    let p = &programs[i];
                    p.uses_defaults() && phase(p).status == Status::Passed
                })
                .map(Origin::Program)
        };
        Self {
            msl: first(&entry.msl, |p| &p.msl),
            metallib: first(&entry.metallib, |p| &p.metallib),
            device_function: first(&entry.device_function, |p| &p.device_functions),
            metal_link: first(&entry.synthetic_link, |p| &p.link),
        }
    }
}

impl Direct {
    fn add(&mut self, e: &Evidence, weight: usize) {
        self.msl += weight * usize::from(e.msl.is_some());
        self.metallib += weight * usize::from(e.metallib.is_some());
        self.device_function += weight * usize::from(e.device_function.is_some());
        self.metal_link += weight * usize::from(e.metal_link.is_some());
    }
}

#[derive(Debug, Default, Serialize)]
pub struct ProgramCounts {
    pub groups: usize,
    pub inputs: Counts,
    pub msl: Counts,
    pub metallib: Counts,
    pub device_functions: Counts,
    pub link: Counts,
}

impl ProgramCounts {
    fn add(&mut self, p: &Program) {
        self.groups += 1;
        self.inputs.add(&p.inputs, 1);
        self.msl.add(&p.msl, 1);
        self.metallib.add(&p.metallib, 1);
        self.device_functions.add(&p.device_functions, 1);
        self.link.add(&p.link, 1);
    }
}

#[derive(Debug, Default, Serialize)]
pub struct EntryCounts {
    pub entries: usize,
    pub original: Counts,
    pub optimized_spirv: Counts,
    pub changed: usize,
    pub unchanged: usize,
    pub rewrites: u64,
    pub msl: Counts,
    pub metallib: Counts,
    pub device_function: Counts,
    pub synthetic_link: Counts,
    pub default_direct: Direct,
}

impl EntryCounts {
    fn add(&mut self, module: &Module, entry: &Entry, weight: usize) {
        self.entries += weight;
        self.original.add(&module.original, weight);
        self.optimized_spirv.add(&entry.optimized_spirv, weight);
        if entry.optimized_spirv.status == Status::Passed {
            let rewrites = entry.optimized_spirv.evidence["rewrites"].as_u64().unwrap();
            self.rewrites += weight as u64 * rewrites;
            if rewrites == 0 {
                self.unchanged += weight;
            } else {
                self.changed += weight;
            }
        }
        self.msl.add(&entry.msl, weight);
        self.metallib.add(&entry.metallib, weight);
        self.device_function.add(&entry.device_function, weight);
        self.synthetic_link.add(&entry.synthetic_link, weight);
        self.default_direct.add(&entry.default_direct, weight);
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Totals {
    pub modules: usize,
    pub original: Counts,
    pub without_entries: usize,
    pub all: EntryCounts,
    pub by_model: BTreeMap<String, EntryCounts>,
}

impl Totals {
    fn add(&mut self, module: &Module, weight: usize) {
        self.modules += weight;
        self.original.add(&module.original, weight);
        if module.entries.is_empty() {
            self.without_entries += weight;
        }
        for entry in &module.entries {
            self.all.add(module, entry, weight);
            self.by_model
                .entry(entry.point.model.clone())
                .or_default()
                .add(module, entry, weight);
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub files: Totals,
    pub unique: Totals,
    pub requested_programs: ProgramCounts,
    pub automatic_programs: ProgramCounts,
    pub ordinary_probes: Counts,
    /// Subset that use a linked program's post-tessellation vertex.
    pub post_tessellation_probes: Counts,
    pub inventory_complete: bool,
    pub entry_inventory_complete: bool,
    pub optimizer_complete: bool,
    pub default_direct_complete: bool,
    pub requested_programs_complete: bool,
    pub coverage_complete: bool,
    pub exit_code: u8,
}

pub fn summarize(
    modules: &mut [Module],
    programs: &[Program],
    probes: &[Check],
    inventory_ok: bool,
    setup_ok: bool,
    level: Level,
    strict: bool,
) -> Summary {
    let mut s = Summary {
        inventory_complete: inventory_ok && !modules.is_empty(),
        ..Summary::default()
    };
    s.entry_inventory_complete = s.inventory_complete;
    let mut error = !s.inventory_complete || !setup_ok;
    for m in modules {
        for entry in &mut m.entries {
            entry.default_direct = Evidence::for_entry(entry, programs);
        }
        s.files.add(m, m.paths.len());
        s.unique.add(m, 1);
        s.entry_inventory_complete &= m.declarations.status == Status::Passed;
        error |= m.declarations.status == Status::Error || m.original.status == Status::Error;
    }
    for p in programs {
        if p.source.is_some() {
            s.requested_programs.add(p);
        } else {
            s.automatic_programs.add(p);
        }
        error |= [&p.inputs, &p.msl, &p.metallib, &p.device_functions, &p.link]
            .into_iter()
            .any(|c| c.status == Status::Error);
    }
    (s.ordinary_probes, s.post_tessellation_probes) = probe_counts(probes);
    error |= s.ordinary_probes.error != 0;
    let u = &s.unique;
    let e = &u.all;
    error |= [
        &e.optimized_spirv,
        &e.msl,
        &e.metallib,
        &e.device_function,
        &e.synthetic_link,
    ]
    .into_iter()
    .any(|counts| counts.error != 0);
    let originals =
        s.entry_inventory_complete && u.original.passed == u.modules && u.without_entries == 0;
    s.optimizer_complete = originals && e.optimized_spirv.passed == e.entries;
    let d = &e.default_direct;
    s.default_direct_complete = originals
        && d.msl == e.entries
        && (level == Level::Translation || d.metallib == e.entries)
        && (level != Level::SyntheticLink
            || (d.device_function == e.entries && d.metal_link == e.entries));
    let p = &s.requested_programs;
    s.requested_programs_complete = setup_ok
        && p.msl.passed == p.groups
        && (level == Level::Translation || p.metallib.passed == p.groups)
        && (level != Level::SyntheticLink
            || (p.device_functions.passed == p.groups && p.link.passed == p.groups));
    let invalid =
        u.original.invalid != 0 || p.msl.invalid != 0 || s.automatic_programs.msl.invalid != 0;
    s.coverage_complete = !error
        && !invalid
        && s.optimizer_complete
        && s.default_direct_complete
        && s.requested_programs_complete;
    s.exit_code = if error {
        4
    } else if invalid {
        3
    } else if strict && !s.coverage_complete {
        5
    } else {
        0
    };
    s
}
