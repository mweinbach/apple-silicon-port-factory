//! Health auditor for `port-runner --report-json` boot reports.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::Value;

use super::{AuditReport, Finding, SectionSummary, Severity};
use crate::json_output::JsonValue;

pub fn audit_boot_reports(paths: &[PathBuf], max_samples: usize) -> Result<AuditReport> {
    let mut report = AuditReport::default();
    let mut checked = 0usize;
    let mut total_t1_fail = 0u64;
    let mut total_pso_fail = 0u64;
    let mut total_unimpl = 0u64;

    for p in paths {
        let text = std::fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?;
        let val: Value = serde_json::from_str(&text)
            .with_context(|| format!("parse JSON {}", p.display()))?;
        if val.get("schema_version").and_then(Value::as_u64).is_none()
            || val.get("exit").is_none()
        {
            report
                .notes
                .push(format!("skipped {}: not a port-runner boot report", p.display()));
            continue;
        }
        checked += 1;
        let label = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("report.json");

        let exit_kind = val["exit"]["kind"].as_str().unwrap_or("unknown");
        let exit_code = val["exit"]["code"].as_u64();
        let exit_detail = val["exit"]["detail"].as_str().unwrap_or("");
        if matches!(
            exit_kind,
            "crash" | "stall" | "unimplemented_import" | "startup_error"
        ) || (exit_code.is_some_and(|c| c != 0) && exit_kind != "clean")
        {
            report.findings.push(Finding {
                id: "boot_report_abnormal_exit".into(),
                severity: Severity::Error,
                category: "report",
                title: "Abnormal port-runner exit".into(),
                count: 1,
                mitigated: false,
                detail: format!("{label}: kind={exit_kind} code={exit_code:?} detail={exit_detail}"),
                samples: Vec::new(),
                hint: None,
            });
        }

        if let Some(sh) = val.get("shaders") {
            let t1 = sh["tier1_failures"].as_u64().unwrap_or(0);
            let pso = sh["pso_failures"].as_u64().unwrap_or(0);
            let pso_create = sh["pso_create_failures"].as_u64().unwrap_or(0);
            total_t1_fail += t1;
            total_pso_fail += pso.max(pso_create);
            if t1 > 0 {
                report.findings.push(Finding {
                    id: "boot_report_tier1_failures".into(),
                    severity: Severity::Error,
                    category: "report",
                    title: "Tier-1 shader compile failures in boot report".into(),
                    count: t1,
                    mitigated: false,
                    detail: format!("{label}: {t1} Tier-1 shader compilation failure(s)"),
                    samples: Vec::new(),
                    hint: None,
                });
            }
            if pso > 0 || pso_create > 0 {
                let samples = sh["pso_failure_samples"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .take(max_samples)
                            .map(|item| {
                                format!(
                                    "x{}: {}",
                                    item["count"].as_u64().unwrap_or(1),
                                    item["message"].as_str().unwrap_or("")
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                report.findings.push(Finding {
                    id: "boot_report_pso_failures".into(),
                    severity: Severity::Error,
                    category: "report",
                    title: "PSO creation/compile failures in boot report".into(),
                    count: pso.max(pso_create),
                    mitigated: false,
                    detail: format!(
                        "{label}: pso_failures={pso}, pso_create_failures={pso_create}"
                    ),
                    samples,
                    hint: None,
                });
            }
        }

        if let Some(ha) = val.get("hazard_audit") {
            let uav_uav = ha["same_enc_uav_uav_exact"].as_u64().unwrap_or(0);
            let uav_srv = ha["same_enc_uav_srv_exact"].as_u64().unwrap_or(0);
            if uav_uav > 0 || uav_srv > 0 {
                let samples = ha["top_hazards"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .take(max_samples)
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let knob_on = ha["implicit_uav_barrier_enabled"].as_bool().unwrap_or(false);
                report.findings.push(Finding {
                    id: "boot_report_compute_hazards".into(),
                    severity: Severity::Warn,
                    category: "report",
                    title: "Live compute-encoder barrier hazards captured".into(),
                    count: uav_uav + uav_srv,
                    mitigated: false,
                    detail: format!(
                        "{label}: same_enc_uav_uav_exact={uav_uav} same_enc_uav_srv_exact={uav_srv} on frame #{}",
                        ha["frame"].as_u64().unwrap_or(0)
                    ),
                    samples,
                    hint: (!knob_on).then(|| {
                        "Set `PORT_CS_IMPLICIT_UAV_BARRIER = true` in game.toml `[knobs]`.".into()
                    }),
                });
            }
        }

        let unimpl = val["unimplemented_instructions"]["total_hits"]
            .as_u64()
            .unwrap_or(0);
        total_unimpl += unimpl;
        if unimpl > 0 {
            report.findings.push(Finding {
                id: "boot_report_unimplemented_x86".into(),
                severity: Severity::Warn,
                category: "report",
                title: "Unimplemented x86 instructions continued as no-ops".into(),
                count: unimpl,
                mitigated: false,
                detail: format!("{label}: {unimpl} hit(s)"),
                samples: Vec::new(),
                hint: None,
            });
        }
        let unresolved = val["unresolved_imports"]
            .as_array()
            .map_or(0, Vec::len);
        if unresolved > 0 {
            let samples = val["unresolved_imports"]
                .as_array()
                .unwrap()
                .iter()
                .take(max_samples)
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            report.findings.push(Finding {
                id: "boot_report_unresolved_imports".into(),
                severity: Severity::Warn,
                category: "report",
                title: "Unresolved static PE imports".into(),
                count: unresolved as u64,
                mitigated: false,
                detail: format!("{label}: {unresolved} import(s) bound to trap thunks"),
                samples,
                hint: None,
            });
        }
    }

    let mut metrics = BTreeMap::new();
    metrics.insert("reports_checked".into(), JsonValue::UInt(checked as u64));
    metrics.insert("tier1_failures".into(), JsonValue::UInt(total_t1_fail));
    metrics.insert("pso_failures".into(), JsonValue::UInt(total_pso_fail));
    metrics.insert("unimplemented_x86".into(), JsonValue::UInt(total_unimpl));
    report.sections.push(SectionSummary {
        name: "report-audit",
        headline: format!(
            "{checked} boot report(s) checked: tier1_failures={total_t1_fail} pso_failures={total_pso_fail} unimplemented_x86={total_unimpl}"
        ),
        metrics,
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_pso_failures_and_hazard_audit_in_boot_report() {
        let dir = crate::bundle_common::TempDirGuard::create_private("port-gpu-report").unwrap();
        let p = dir.path().join("report.json");
        std::fs::write(
            &p,
            r#"{
  "schema_version": 1,
  "exit": { "kind": "clean", "code": 0, "detail": "" },
  "shaders": {
    "tier1_failures": 0,
    "pso_failures": 2,
    "pso_create_failures": 2,
    "pso_failure_samples": [
      { "message": "CreatePipelineState: module flag mismatch", "count": 2 }
    ]
  },
  "hazard_audit": {
    "frame": 120,
    "implicit_uav_barrier_enabled": false,
    "same_enc_uav_uav_exact": 3,
    "same_enc_uav_srv_exact": 0,
    "top_hazards": ["same_enc_uav_uav x3: A -> B [tex3d:RG11B10F]"]
  },
  "unimplemented_instructions": { "total_hits": 0 },
  "unresolved_imports": []
}"#,
        )
        .unwrap();
        let rep = audit_boot_reports(&[p], 8).unwrap();
        let has = |id: &str| rep.findings.iter().any(|f| f.id == id);
        assert!(has("boot_report_pso_failures"));
        assert!(has("boot_report_compute_hazards"));
        assert!(rep
            .suggestions()
            .iter()
            .any(|s| s.contains("PORT_CS_IMPLICIT_UAV_BARRIER = true")));
    }
}
