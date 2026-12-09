//! Both output formats use the same attempts and exit decision. In particular,
//! a skipped reference, a failed dispatch and a completed mismatch are distinct.

mod repeat;

use anyhow::{anyhow, bail, Result};
use d3d12_replay::dispatch::Comparison;
use serde_json::{json, Value};

pub(super) struct Report {
    pub json: Option<Value>,
    differences: Vec<String>,
}

impl Report {
    pub fn new(machine: bool, mode: &str) -> Self {
        Self {
            json: machine.then(|| {
                json!({
                    "schema": "dispatch-comparison.v1",
                    "mode": mode,
                    "capture": null,
                    "replay_device": null,
                    "recorded_skipped": false,
                    "recorded": null,
                    "candidate_artifact": null,
                    "candidate": null,
                })
            }),
            differences: Vec::new(),
        }
    }

    pub fn candidate(&mut self, producer: Option<(&str, u128)>, hash: u128, entry: &str) {
        if let Some(doc) = &mut self.json {
            doc["candidate_artifact"] = json!({
                "producer": producer.map(|p| p.0),
                "key": producer.map(|p| format!("{:032x}", p.1)),
                "metallib": format!("{hash:032x}"),
                "entry": entry,
            });
        } else {
            if let Some((name, key)) = producer {
                print!("producer={name} key={key:032x} ");
            }
            println!("candidate={hash:032x} entry={entry}");
        }
    }

    pub fn recorded(&mut self, result: Result<Comparison, String>) -> Result<bool> {
        self.compare("recorded", "recorded library", result)
    }

    pub fn check_candidate(
        &mut self,
        name: &str,
        result: Result<Comparison, String>,
    ) -> Result<()> {
        self.compare("candidate", name, result).map(|_| ())
    }

    fn compare(
        &mut self,
        field: &str,
        name: &str,
        result: Result<Comparison, String>,
    ) -> Result<bool> {
        let c = result.map_err(|e| anyhow!("{name}: {e}"))?;
        if let Some(doc) = &mut self.json {
            let resources: Vec<_> = c
                .resources
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    json!({
                        "id": i,
                        "bytes": r.bytes,
                        "changed_in_capture": r.changed_in_capture,
                        "capture_extent": r.capture_extent,
                        "mismatches": r.mismatches,
                        "mismatch_extent": r.mismatch_extent,
                        "mismatches_at_unchanged_bytes": r.mismatches_at_unchanged_bytes,
                        "byte_outcomes": r.byte_outcomes(),
                        "actual_hash": format!("{:032x}", r.actual_hash),
                        "first": r.first.as_ref().map(|d| json!({
                            "offset": d.offset, "expected": d.expected, "actual": d.actual
                        })),
                    })
                })
                .collect();
            doc[field] = json!({
                "matched": c.passed(),
                "retained_bytes": c.resources.iter().map(|r| r.bytes).sum::<usize>(),
                "changed_in_capture": c.resources.iter().map(|r| r.changed_in_capture).sum::<usize>(),
                "total_mismatches": c.resources.iter().map(|r| r.mismatches).sum::<usize>(),
                "resources": resources,
            });
        } else {
            print!("{name}\n{c}");
        }
        let matched = c.passed();
        if !matched {
            self.differences.push(format!("{name} readback mismatch"));
        }
        Ok(matched)
    }

    pub fn finish(self, execution: Result<()>) -> Result<()> {
        let status = if execution.is_err() {
            "error"
        } else if self.differences.is_empty() {
            "match"
        } else {
            "mismatch"
        };
        if let Some(mut doc) = self.json {
            doc["status"] = json!(status);
            doc["error"] = json!(execution.as_ref().err().map(|e| format!("{e:#}")));
            println!("{doc}");
        }
        execution?;
        if !self.differences.is_empty() {
            bail!("{}", self.differences.join(", "));
        }
        Ok(())
    }
}
