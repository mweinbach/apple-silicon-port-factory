//! Paired GPU measurements of one trusted PFCDSP v1 snapshot.
//!
//! See [the measurement protocol](../../MEASUREMENT.md) for the JSON contract,
//! controls and interpretation. No result here selects or promotes a shader.

mod metadata;
mod stats;
mod variants;

use crate::dispatch::{compare, Runner, Snapshot};
use d3d12_metal::metal::dispatch_snapshot::{GpuInterval, SampleComparison, TimedReplay};
use dxil_metal::hash::hash128;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use variants::Candidate;

pub use stats::{Distribution, Pair};

pub const SCHEMA: &str = "pfcdsp-measure/v1";
const RECORDED: &str = "recorded";
const REPEAT: &str = "recorded_repeat";
const DEFAULT: &str = "native_default";
const UNOPTIMIZED: &str = "native_unoptimized";
const LINEAR: &str = "linear_msc";
const CONTROL: &str = "copy_4_bytes";

fn hex(key: u128) -> String {
    format!("{key:032x}")
}

fn hash(bytes: &[u8]) -> String {
    hex(hash128(bytes))
}

#[derive(Clone, Debug, Serialize)]
pub struct Options {
    pub warmup: usize,
    pub trials: usize,
    pub seed: u64,
    pub linear_msc: bool,
    /// Optional operator notes such as build revision and concurrent load.
    pub label: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self { warmup: 3, trials: 30, seed: 1, linear_msc: false, label: None }
    }
}

/// Chronological raw observation. All postimages (or the control copy)
/// matched. Only observations with phase "trial" enter the summaries.
#[derive(Debug, Serialize)]
pub struct Sample {
    pub phase: &'static str,
    pub block: usize,
    pub variant: &'static str,
    pub gpu_start_seconds: f64,
    pub gpu_end_seconds: f64,
    pub duration_ns: f64,
}

/// A complete report means all requested paths ran and matched. A partial
/// report may compare the admitted subset. A fatal error leaves no summaries,
/// even if earlier samples passed. Always inspect error and declines.
#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub scope: &'static str,
    pub timer: &'static str,
    pub options: Options,
    pub host: Value,
    pub capture: Value,
    pub variants: BTreeMap<&'static str, Value>,
    pub preflight: BTreeMap<&'static str, Value>,
    pub declines: BTreeMap<&'static str, String>,
    pub error: Option<String>,
    pub complete: bool,
    pub samples: Vec<Sample>,
    pub distributions_ns: BTreeMap<&'static str, Distribution>,
    pub pairs: Vec<Pair>,
    pub cautions: Vec<String>,
}

/// Compile the private, non-persistent, no-pass control used in measurements,
/// even when a strict mismatch would disqualify timing. Guarded captures
/// authorize only the original production artifact.
pub fn unoptimized_control(
    snapshot: &Snapshot,
) -> Result<std::sync::Arc<dxil_metal::CompiledShader>, String> {
    if snapshot.requires_guarded_replay() {
        return Err("guarded replay requires the exact native artifact".into());
    }
    Candidate::unoptimized(snapshot).map(|candidate| candidate.shader)
}

/// Measure the recorded library, a second run of that same PSO (A/A), strict
/// native, no optional native passes, optionally linear MSC, and a copy control.
/// Setup errors return Err. Once a report exists, operational failures and
/// unavailable variants are recorded in it, with complete set to false.
pub fn measure(snapshot: &Snapshot, options: &Options) -> Result<Report, String> {
    if snapshot.requires_guarded_replay() {
        return Err(
            "paired timing needs recorded execution. This snapshot requires guarded native replay".into()
        );
    }
    if options.warmup == 0 || options.trials == 0 {
        return Err("warmup and trials must both be positive".into());
    }
    let runner = Runner::new(snapshot)?;
    let mut report = Report {
        schema: SCHEMA,
        scope: "isolated_dispatch_only",
        timer: "MTL4CommitFeedback.GPUStartTime/GPUEndTime, one command per commit, no subtraction",
        options: options.clone(),
        host: metadata::host()?,
        capture: metadata::capture(snapshot)?,
        variants: BTreeMap::new(),
        preflight: BTreeMap::new(),
        declines: BTreeMap::new(),
        error: None,
        complete: false,
        samples: Vec::new(),
        distributions_ns: BTreeMap::new(),
        pairs: Vec::new(),
        cautions: Vec::new(),
    };
    if let Err(e) = report.run(snapshot, &runner) {
        report.error = Some(e);
    }
    report.host["after"] = metadata::conditions();
    report.complete = report.error.is_none() && report.declines.is_empty();
    Ok(report)
}

impl Report {
    fn run(&mut self, s: &Snapshot, runner: &Runner<'_>) -> Result<(), String> {
        let k = &s.kernel;
        let mut recorded =
            variants::kernel(&k.metallib, &k.entry, k.needs_constants, &k.constants, k.tbuf_masks);
        recorded["layout"] = json!("compatible");
        recorded["library_id"] = json!(RECORDED);
        self.variants.insert(RECORDED, recorded);
        if s.resources.iter().all(|r| r.before == r.after) {
            return Err("no observable writes in capture, a no-op could match".into());
        }
        let mut gpu = TimedReplay::new(s)?;
        // Finalize the shared binding image before executing even the reference.
        // Compare bytes, independent of cache keys and hashes. Two different
        // MSL programs may produce the very same library.
        let mut libraries = BTreeMap::from([(k.metallib.clone(), RECORDED)]);
        let mut prepared = Vec::new();
        for name in [DEFAULT, UNOPTIMIZED, LINEAR] {
            if name == LINEAR && !self.options.linear_msc {
                continue;
            }
            let candidate = match name {
                DEFAULT => Candidate::default_native(runner, s),
                UNOPTIMIZED => Candidate::unoptimized(s),
                LINEAR => Candidate::linear(runner, s),
                _ => unreachable!(),
            };
            let index = candidate.and_then(|mut c| {
                c.identity["layout"] = json!(if name == LINEAR { "linear" } else { "compatible" });
                let id = libraries.entry(c.shader.metallib.clone()).or_insert(name);
                c.identity["library_id"] = json!(*id);
                if let Some(rebuild) = c.identity["build"].get("rebuild") {
                    if rebuild["matches_production"] != true {
                        self.cautions
                            .push("local rebuild did not reproduce the production artifact".into());
                    }
                }
                self.variants.insert(name, c.identity);
                if name == LINEAR {
                    gpu.prepare_linear(&c.shader)
                } else {
                    gpu.prepare_native(c.shader)
                }
            });
            match index {
                Ok(index) => prepared.push((name, index)),
                Err(e) => {
                    self.declines.insert(name, format!("preparation: {e}"));
                }
            }
        }
        drop(libraries);

        let reference = TimedReplay::RECORDED;
        self.preflight(s, &mut gpu, RECORDED, reference).map_err(|e| format!("recorded preflight: {e}"))?;
        // A/A uses the very same PSO, root and allocations. Only the slot in
        // the random order differs. None is the independent copy control.
        let mut order = vec![(RECORDED, Some(reference)), (REPEAT, Some(reference)), (CONTROL, None)];
        for (name, index) in prepared {
            match self.preflight(s, &mut gpu, name, index) {
                Ok(()) => order.push((name, Some(index))),
                Err(e) => {
                    self.declines.insert(name, format!("preflight: {e}"));
                }
            }
        }

        let expected: Vec<_> = s.resources.iter().map(|r| r.after.as_slice()).collect();
        let mut rng = stats::Order::new(self.options.seed);
        let mut times = BTreeMap::<_, Vec<_>>::new();
        for (phase, count) in [("warmup", self.options.warmup), ("trial", self.options.trials)] {
            for block in 0..count {
                rng.arrange(block, &mut order);
                for &(name, index) in &order {
                    let time = match index {
                        None => gpu.control(),
                        Some(i) => gpu.sample_checked(i, &expected).and_then(|r| checked_time(s, r)),
                    }
                    .map_err(|e| format!("{phase} block {block}, {name}: {e}"))?;
                    let ns = self.push(phase, block, name, time);
                    if phase == "trial" {
                        times.entry(name).or_default().push(ns);
                    }
                }
            }
        }
        self.summarize(times);
        Ok(())
    }

    fn preflight(
        &mut self,
        s: &Snapshot,
        gpu: &mut TimedReplay<'_>,
        name: &'static str,
        index: usize,
    ) -> Result<(), String> {
        let (time, bytes) = gpu.sample(index)?;
        let result = compare(s, &bytes)?;
        let resources = result
            .resources
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let image = &s.resources[i];
                let unchanged_mismatches = if r.mismatches == 0 {
                    0
                } else {
                    image
                        .before
                        .iter()
                        .zip(&image.after)
                        .zip(&bytes[i])
                        .filter(|((before, expected), actual)| before == expected && expected != actual)
                        .count()
                };
                json!({
                    "actual_hash": hex(r.actual_hash), "mismatches": r.mismatches,
                    "unchanged_byte_mismatches": unchanged_mismatches,
                    "first": r.first.as_ref().map(|d| json!({
                        "offset": d.offset, "expected": d.expected, "actual": d.actual,
                    })),
                })
            })
            .collect::<Vec<_>>();
        self.preflight.insert(name, json!({"matched": result.passed(), "resources": resources}));
        if !result.passed() {
            return Err(format!("postimage mismatch\n{result}"));
        }
        self.push("preflight", 0, name, time);
        Ok(())
    }

    fn push(&mut self, phase: &'static str, block: usize, variant: &'static str, time: GpuInterval) -> f64 {
        let duration_ns = (time.end_seconds - time.start_seconds) * 1e9;
        self.samples.push(Sample {
            phase,
            block,
            variant,
            duration_ns,
            gpu_start_seconds: time.start_seconds,
            gpu_end_seconds: time.end_seconds,
        });
        duration_ns
    }

    fn summarize(&mut self, times: BTreeMap<&'static str, Vec<f64>>) {
        for (a, b) in [
            (RECORDED, REPEAT),
            (RECORDED, DEFAULT),
            (RECORDED, UNOPTIMIZED),
            (UNOPTIMIZED, DEFAULT),
            (RECORDED, LINEAR),
            (LINEAR, DEFAULT),
        ] {
            if let (Some(x), Some(y)) = (times.get(a), times.get(b)) {
                let same = b == REPEAT || self.variants[a]["library_id"] == self.variants[b]["library_id"];
                if same && b != REPEAT {
                    self.cautions.push(format!("{a} and {b} have byte-identical metallibs"));
                }
                self.pairs.push(Pair::new(a, b, x, y, same));
            }
        }
        self.distributions_ns = times.into_iter().map(|(name, t)| (name, Distribution::of(t))).collect();
        if self.options.trials < 10 {
            self.cautions.push("fewer than ten trial blocks, treat as a smoke test".into());
        }
        for var in ["MTL_DEBUG_LAYER", "MTL_SHADER_VALIDATION"] {
            if self.host[var].as_str().is_some_and(|v| v != "0") {
                self.cautions.push(format!("{var} set, rerun without validation for performance"));
            }
        }
        if self.pairs[0].saved_ns.median_ci95.is_some_and(|[lo, hi]| lo > 0. || hi < 0.) {
            self.cautions.push("A/A median interval excludes zero".into());
        }
        for (name, d) in &self.distributions_ns {
            if *name != CONTROL && d.p50 <= self.distributions_ns[CONTROL].p95 {
                self.cautions.push(format!("{name} median is within the small-copy control's p95"));
            }
        }
    }
}

// Keep the preflight diagnostics, including every differing resource,
// without packing a second copy of each successful timing sample.
fn checked_time(s: &Snapshot, result: SampleComparison) -> Result<GpuInterval, String> {
    match result {
        SampleComparison::Match(time) => Ok(time),
        SampleComparison::Mismatch(bytes) => {
            Err(format!("postimage mismatch\n{}", compare(s, &bytes)?))
        }
    }
}
