//! Run each kernel on a fresh restoration. A direct byte comparison
//! between executions is independent of parity with the saved postimage.
use super::{json, Report, Value};
use anyhow::{anyhow, ensure, Context, Result};
use d3d12_replay::dispatch::{compare, readback_drift, Comparison, Snapshot};

const MAX_DETAILS: usize = 64;

impl Report {
    pub(in crate::dispatch_cli) fn start_repetitions(&mut self, count: usize) {
        let doc = self.json.as_mut().expect("repetitions require JSON");
        doc["schema"] = json!("dispatch-repetitions.v1");
        doc["repetitions"] = json!({"requested": count, "recorded": null, "candidate": null});
    }

    pub(in crate::dispatch_cli) fn repeat_recorded(
        &mut self,
        snapshot: &Snapshot,
        count: usize,
        read: impl FnMut() -> Result<Vec<Vec<u8>>, String>,
    ) -> Result<()> {
        self.repeated("recorded", "recorded library", count, read, |bytes| {
            compare(snapshot, bytes)
        })
    }

    pub(in crate::dispatch_cli) fn repeat_native(
        &mut self,
        snapshot: &Snapshot,
        count: usize,
        read: impl FnMut() -> Result<Vec<Vec<u8>>, String>,
    ) -> Result<()> {
        self.repeated("candidate", "native DXIL", count, read, |bytes| {
            compare(snapshot, bytes)
        })
    }

    fn repeated(
        &mut self,
        field: &str,
        name: &str,
        count: usize,
        mut read: impl FnMut() -> Result<Vec<Vec<u8>>, String>,
        check: impl Fn(&[Vec<u8>]) -> Result<Comparison, String>,
    ) -> Result<()> {
        let mut first: Option<Vec<Vec<u8>>> = None;
        let mut stable = true;
        let mut matches_capture = true;
        let report = self.json.as_mut().expect("repetitions require JSON");
        report["repetitions"][field] = json!({
            "complete": false, "stable": null, "matches_capture": null, "runs": []
        });
        for index in 1..=count {
            let attempt = || format!("{name} execution {index}/{count}");
            let bytes = read().map_err(|e| anyhow!(e)).with_context(attempt)?;
            let c = check(&bytes)
                .map_err(|e| anyhow!(e))
                .with_context(attempt)?;
            let mut item = json!({
                "index": index,
                "matches_capture": c.passed(),
                "mismatches": c.resources.iter().map(|r| r.mismatches).sum::<usize>(),
                "drift_from_first": null,
            });
            if let Some(initial) = &first {
                let drift = changes(initial, &bytes, &c).with_context(attempt)?;
                stable &= drift["bytes"] == 0;
                item["drift_from_first"] = drift;
                if !c.passed() && matches_capture {
                    self.differences
                        .push(format!("{name} readback mismatch on execution {index}"));
                }
                matches_capture &= c.passed();
            } else {
                // Keep the first strict report even when a later restoration
                // fails. A runner error never becomes a completed comparison.
                matches_capture = self.compare(field, name, Ok(c))?;
                first = Some(bytes);
            }
            let series = &mut self.json.as_mut().unwrap()["repetitions"][field];
            series["runs"].as_array_mut().unwrap().push(item);
        }
        let series = &mut self.json.as_mut().unwrap()["repetitions"][field];
        series["complete"] = json!(true);
        series["stable"] = json!(stable);
        series["matches_capture"] = json!(matches_capture);
        Ok(())
    }
}

fn changes(first: &[Vec<u8>], current: &[Vec<u8>], checked: &Comparison) -> Result<Value> {
    ensure!(
        first.len() == current.len() && current.len() == checked.resources.len(),
        "wrong resource count between executions"
    );
    let mut bytes = 0usize;
    let mut resources = 0usize;
    let mut details = Vec::new();
    for (id, (a, b)) in first.iter().zip(current).enumerate() {
        let r = &checked.resources[id];
        ensure!(
            r.bytes == b.len(),
            "wrong comparison size for resource {id}"
        );
        if let Some(d) = readback_drift(a, b).map_err(|e| anyhow!("resource {id}: {e}"))? {
            bytes += d.count;
            resources += 1;
            if details.len() < MAX_DETAILS {
                details.push(json!({
                    "id": id,
                    "bytes": d.count,
                    "extent": d.extent,
                    "first": {"offset": d.first.offset, "initial": d.first.expected, "actual": d.first.actual},
                    "actual_hash": format!("{:032x}", r.actual_hash),
                    "mismatches_vs_capture": r.mismatches,
                }));
            }
        }
    }
    Ok(json!({
        "bytes": bytes, "resources": resources,
        "omitted_details": resources - details.len(), "details": details,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use d3d12_replay::dispatch::ResourceComparison;

    // The captured payload for this one-byte fixture is zero.
    fn checked(values: &[Vec<u8>]) -> Result<Comparison, String> {
        if values.iter().any(|v| v.len() != 1) {
            return Err("size mismatch".into());
        }
        Ok(Comparison {
            resources: values
                .iter()
                .map(|v| {
                    let n = usize::from(v[0] != 0);
                    let delta = readback_drift(&[0], v).unwrap();
                    ResourceComparison {
                        bytes: 1,
                        changed_in_capture: 0,
                        capture_extent: None,
                        mismatches: n,
                        mismatches_at_unchanged_bytes: n,
                        mismatches_retaining_input: 0,
                        mismatch_extent: delta.as_ref().map(|d| d.extent.clone()),
                        first: delta.map(|d| d.first),
                        actual_hash: dxil_metal::hash::hash128(v),
                    }
                })
                .collect(),
        })
    }

    #[test]
    fn identical_mismatch_counts_do_not_hide_unstable_outputs() {
        for (data, stable, passed) in [
            ([0, 0, 0], true, true),
            ([1, 1, 1], true, false),
            ([1, 2, 1], false, false),
            ([0, 1, 0], false, false),
        ] {
            let mut report = Report::new(true, "native");
            report.start_repetitions(3);
            let mut it = data.into_iter();
            report
                .repeated(
                    "candidate",
                    "native",
                    3,
                    || Ok(vec![vec![it.next().unwrap()]]),
                    checked,
                )
                .unwrap();
            assert_eq!(report.differences.is_empty(), passed);
            let doc = report.json.unwrap();
            assert_eq!(doc["schema"], "dispatch-repetitions.v1");
            let s = &doc["repetitions"]["candidate"];
            assert_eq!(s["complete"], true);
            assert_eq!(s["stable"], stable);
            assert_eq!(s["matches_capture"], passed);
            assert_eq!(
                s["runs"][1]["drift_from_first"]["bytes"],
                usize::from(!stable)
            );
            assert_eq!(s["runs"][2]["drift_from_first"]["bytes"], 0);
            assert!(s["runs"][0]["drift_from_first"].is_null());
            if !stable {
                assert_eq!(
                    s["runs"][1]["drift_from_first"]["details"][0]["first"],
                    json!({"initial":data[0],"actual":data[1],"offset":0})
                );
            }
        }
    }

    #[test]
    fn errors_retain_previous_comparisons_without_claiming_completion() {
        for failure in [Err("dispatch failed".into()), Ok(vec![vec![0, 0]])] {
            let mut it = [Ok(vec![vec![0]]), failure].into_iter();
            let mut report = Report::new(true, "recorded");
            report.start_repetitions(3);
            let e = report
                .repeated("recorded", "reference", 3, || it.next().unwrap(), checked)
                .unwrap_err();
            assert!(e.to_string().contains("execution 2/3"));
            let doc = report.json.unwrap();
            assert_eq!(doc["recorded"]["matched"], true);
            let s = &doc["repetitions"]["recorded"];
            assert_eq!(s["complete"], false);
            assert_eq!(s["runs"].as_array().unwrap().len(), 1);
            assert!(s["stable"].is_null() && s["matches_capture"].is_null());
        }
    }

    #[test]
    fn detail_limit_never_truncates_counts_or_hides_a_resource() {
        let n = MAX_DETAILS + 1;
        let a = vec![vec![0]; n];
        let b = vec![vec![1]; n];
        let c = checked(&b).unwrap();
        let d = changes(&a, &b, &c).unwrap();
        assert_eq!(d["bytes"], n);
        assert_eq!(d["resources"], n);
        assert_eq!(d["details"].as_array().unwrap().len(), MAX_DETAILS);
        assert_eq!(d["omitted_details"], 1);
        assert!(changes(&a[..n - 1], &b, &c).is_err());
        assert!(changes(&a, &b[..n - 1], &c).is_err());
        assert!(changes(&[vec![1, 2]], &[vec![1]], &checked(&[vec![1]]).unwrap()).is_err());
    }
}
