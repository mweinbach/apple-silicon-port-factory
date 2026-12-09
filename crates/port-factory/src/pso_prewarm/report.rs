//! Typed parsing of port-runner prewarm reports. Counters for the build
//! and the fresh verifier deliberately share names. Never search descendants
//! or infer a zero for an absent counter when certifying an export.
use super::RunnerPrewarmStats;
use crate::json_output::{parse_json, JsonValue, SCHEMA_VERSION};
use dxil_metal::cache::MslReuseStats;
use std::{collections::HashSet, path::PathBuf};

/// Missing metrics in old reports are allowed for display only. A present
/// field always has to have the declared type.
pub fn parse_runner_prewarm_json(stdout: &str) -> Option<RunnerPrewarmStats> {
    parse(stdout, false)
}

/// A successful package build or sealed player must produce a complete,
/// successful runner envelope, including counters whose expected value is zero.
pub(crate) fn checked_runner_prewarm_json(
    stdout: &str,
    verify_only: bool,
) -> Option<RunnerPrewarmStats> {
    let st = parse(stdout, true)?;
    if st.tier1_compiled != st.tier1_total || st.pso_compiled != st.pso_total {
        return None;
    }
    // The separate verifier starts with an empty PrewarmReport. A nested
    // success cannot certify work reported in the outer build phase.
    if verify_only
        && (!st.verify_ran
            || st.shader_backend != "cache-only"
            || st.tier1_total != 0
            || st.tier1_new_compiles != 0
            || st.pso_total != 0
            || st.pso_new_compiles != 0
            || st.archive_written.is_some()
            || st.msl_reuse.is_some())
    {
        return None;
    }
    Some(st)
}

fn object(value: &JsonValue) -> Option<&JsonValue> {
    let mut keys = HashSet::new();
    value
        .as_object()?
        .iter()
        .all(|(key, _)| keys.insert(key))
        .then_some(value)
}

struct Fields<'a> {
    data: &'a JsonValue,
    checked: bool,
}

impl Fields<'_> {
    fn field<T: Default>(
        &self,
        name: &str,
        read: impl FnOnce(&JsonValue) -> Option<T>,
    ) -> Option<T> {
        match self.data.get(name) {
            Some(value) => read(value),
            None if !self.checked => Some(T::default()),
            None => None,
        }
    }

    fn string(&self, name: &str) -> Option<String> {
        self.field(name, |v| v.as_str().map(str::to_owned))
    }

    fn number(&self, name: &str) -> Option<u64> {
        self.field(name, JsonValue::as_u64)
    }

    fn count(&self, name: &str) -> Option<usize> {
        self.number(name)?.try_into().ok()
    }
}

fn library_stats(value: &JsonValue) -> Option<MslReuseStats> {
    let report = Fields {
        data: object(value)?,
        checked: true,
    };
    let stats = MslReuseStats {
        limit_bytes: report.number("limit_bytes")?,
        resident_bytes: report.number("resident_bytes")?,
        entries: report.count("entries")?,
        build_attempts: report.number("build_attempts")?,
        build_failures: report.number("build_failures")?,
        reuses: report.number("reuses")?,
        shared_failures: report.number("shared_failures")?,
    };
    let completed = stats.build_attempts.checked_sub(stats.build_failures)?;
    if !((1u64 << 20)..=(1u64 << 30)).contains(&stats.limit_bytes)
        || stats.limit_bytes % (1 << 20) != 0
        || stats.resident_bytes > stats.limit_bytes
        || stats.entries as u64 > completed
        || (stats.entries == 0) != (stats.resident_bytes == 0)
        || (stats.reuses != 0 && completed == 0)
        || (stats.shared_failures != 0 && stats.build_failures == 0)
    {
        return None;
    }
    Some(stats)
}

fn parse(stdout: &str, checked: bool) -> Option<RunnerPrewarmStats> {
    let document = parse_json(stdout).ok()?;
    let root = object(&document)?;
    if checked
        && (root.get("schema_version")?.as_u64()? != u64::from(SCHEMA_VERSION)
            || root.get("command")?.as_str()? != "port-runner"
            || !root.get("ok")?.as_bool()?
            || root.get("exit_code")?.as_u64()? != 0
            || !matches!(root.get("error"), None | Some(JsonValue::Null)))
    {
        return None;
    }
    let data = match root.get("data") {
        Some(d) => object(d)?,
        None if !checked => root,
        None => return None,
    };
    let d = Fields { data, checked };
    // These counters were added later. They are informational, never proof
    // that a verification pass performed no work.
    let extra = Fields {
        data,
        checked: false,
    };
    let mut st = RunnerPrewarmStats {
        device_identity: data.get("device_identity")?.as_str()?.to_owned(),
        shader_namespace: d.string("shader_namespace")?,
        shader_compiler: d.string("shader_compiler")?,
        shader_backend: d.string("shader_backend")?,
        was_cold_device: d.field("was_cold_device", JsonValue::as_bool)?,
        manifests_processed: d.count("manifests_processed")?,
        tier1_total: d.count("tier1_total")?,
        tier1_compiled: d.count("tier1_compiled")?,
        tier1_failed: d.count("tier1_failed")?,
        tier1_cache_hits: d.count("tier1_cache_hits")?,
        tier1_new_compiles: d.count("tier1_new_compiles")?,
        tier1_stage_reuses: extra.count("tier1_stage_reuses")?,
        tier1_native_probes: extra.count("tier1_native_probes")?,
        tier1_native_probe_hits: extra.count("tier1_native_probe_hits")?,
        msl_reuse: match data.get("msl_reuse") {
            Some(v) => Some(library_stats(v)?),
            None => None,
        },
        utility_pipelines: d.count("utility_pipelines")?,
        pso_total: d.count("pso_total")?,
        pso_compiled: d.count("pso_compiled")?,
        pso_failed: d.count("pso_failed")?,
        pso_archive_hits: d.count("pso_archive_hits")?,
        pso_memory_hits: d.count("pso_memory_hits")?,
        pso_new_compiles: d.count("pso_new_compiles")?,
        archive_written: match data.get("archive_written") {
            None | Some(JsonValue::Null) => None,
            Some(v) => Some(PathBuf::from(v.as_str()?)),
        },
        elapsed_ms: d.number("elapsed_ms")?,
        ..Default::default()
    };
    if checked && (st.pso_failed != 0 || st.tier1_failed != 0) {
        return None;
    }
    if let Some(value) = data.get("verify") {
        let v = Fields {
            data: object(value)?,
            checked,
        };
        st.verify_ran = true;
        st.verify_passed = v.data.get("passed")?.as_bool()?;
        st.verify_archives_loaded = v.count("archives_loaded")?;
        st.verify_indexed_keys = v.count("indexed_keys")?;
        st.verify_pso_total = v.count("pso_total")?;
        st.verify_pso_hits = v.count("pso_hits")?;
        st.verify_pso_misses = v.count("pso_misses")?;
        st.verify_archive_hits = v.number("archive_hits")?;
        st.verify_memory_hits = v.number("memory_hits")?;
        st.verify_compiles = v.number("compiles")?;
        st.verify_tier1_total = v.count("tier1_total")?;
        st.verify_tier1_hits = v.count("tier1_hits")?;
        st.verify_tier1_misses = v.count("tier1_misses")?;
        st.verify_tier1_compiles = v.number("tier1_compiles")?;
        st.verify_elapsed_ms = v.number("elapsed_ms")?;
        if checked
            && (!st.verify_passed
                || st.verify_pso_hits != st.verify_pso_total
                || st.verify_pso_misses != 0
                || st.verify_compiles != 0
                || st.verify_tier1_hits != st.verify_tier1_total
                || st.verify_tier1_misses != 0
                || st.verify_tier1_compiles != 0)
        {
            return None;
        }
    }
    Some(st)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json_output::JsonEnvelope;

    fn success() -> String {
        let data = parse_json(
            r#"{
            "device_identity":"test","shader_namespace":"example","shader_compiler":"native",
            "shader_backend":"cache-only","was_cold_device":false,"manifests_processed":1,
            "tier1_total":3,"tier1_compiled":3,"tier1_failed":0,"tier1_cache_hits":3,
            "tier1_new_compiles":0,"utility_pipelines":1,"pso_total":2,"pso_compiled":2,
            "pso_failed":0,"pso_archive_hits":2,"pso_memory_hits":0,"pso_new_compiles":0,
            "archive_written":null,"elapsed_ms":80,
            "verify":{"passed":true,"archives_loaded":1,"indexed_keys":2,"pso_total":2,
                "pso_hits":2,"pso_misses":0,"archive_hits":2,"memory_hits":0,"compiles":0,
                "tier1_total":3,"tier1_hits":3,"tier1_misses":0,"tier1_compiles":0,"elapsed_ms":30}
        }"#,
        )
        .unwrap();
        JsonEnvelope::ok("port-runner", data).to_json_compact()
    }

    #[test]
    fn checked_export_needs_explicit_zeroes_and_a_successful_envelope() {
        let good = success();
        let stats = checked_runner_prewarm_json(&good, false).unwrap();
        assert_eq!(stats.elapsed_ms, 80);
        assert_eq!(stats.verify_elapsed_ms, 30);
        assert!(stats.verify_ran && stats.verify_passed);
        for (old, new) in [
            (r#""ok":true"#, r#""ok":false"#),
            (r#""exit_code":0"#, r#""exit_code":7"#),
            (r#""command":"port-runner""#, r#""command":"other""#),
            (r#""pso_new_compiles":0,"#, ""),
            (r#""tier1_failed":0,"#, ""),
            (r#""tier1_new_compiles":0"#, r#""tier1_new_compiles":0.25"#),
            (r#""tier1_compiles":0,"#, ""),
            (r#""pso_misses":0,"#, ""),
            (r#""pso_hits":2"#, r#""pso_hits":1"#),
            (r#""compiles":0"#, r#""compiles":1"#),
            (r#""compiles":0"#, r#""compiles":0,"compiles":1"#),
            (r#""pso_failed":0"#, r#""pso_failed":1"#),
            (r#""pso_failed":0"#, r#""pso_failed":0,"pso_failed":1"#),
        ] {
            let bad = good.replacen(old, new, 1);
            assert_ne!(good, bad, "{old}");
            assert!(
                checked_runner_prewarm_json(&bad, false).is_none(),
                "{old} -> {new}"
            );
        }
    }

    #[test]
    fn isolated_verify_cannot_hide_a_build_behind_a_nested_success() {
        let combined = success();
        assert!(checked_runner_prewarm_json(&combined, true).is_none());
        let mut verify = combined;
        for key in [
            "tier1_total",
            "tier1_compiled",
            "tier1_cache_hits",
            "pso_total",
            "pso_compiled",
            "pso_archive_hits",
        ] {
            let count = if key.starts_with("tier1_") { 3 } else { 2 };
            verify = verify.replacen(&format!(r#""{key}":{count}"#), &format!(r#""{key}":0"#), 1);
        }
        let stats = checked_runner_prewarm_json(&verify, true).unwrap();
        assert_eq!(stats.verify_tier1_hits, 3);
        assert_eq!(stats.verify_pso_hits, 2);
        for key in [
            "tier1_new_compiles",
            "pso_new_compiles",
            "pso_compiled",
            "tier1_total",
        ] {
            let bad = verify.replacen(&format!(r#""{key}":0"#), &format!(r#""{key}":1"#), 1);
            assert_ne!(bad, verify);
            assert!(checked_runner_prewarm_json(&bad, true).is_none(), "{key}");
        }
        assert!(
            checked_runner_prewarm_json(&verify.replace("cache-only", "inprocess"), true).is_none()
        );
    }

    #[test]
    fn legacy_display_cannot_borrow_verification_counters() {
        let old = r#"{"device_identity":"test","verify":{"passed":true,"tier1_total":123,"elapsed_ms":42}}"#;
        let parsed = parse_runner_prewarm_json(old).unwrap();
        assert_eq!(parsed.tier1_total, 0);
        assert_eq!(parsed.elapsed_ms, 0);
        assert_eq!(parsed.verify_tier1_total, 123);
        assert_eq!(parsed.verify_elapsed_ms, 42);
        assert!(checked_runner_prewarm_json(old, false).is_none());
    }

    #[test]
    fn malformed_metrics_are_never_truncated_or_coerced() {
        for value in ["0.25", "-1", "1e2", "null", "true", r#""0""#, "0to1"] {
            let s = format!(r#"{{"device_identity":"test","tier1_failed":{value}}}"#);
            assert!(parse_runner_prewarm_json(&s).is_none(), "{value}");
        }
        let shadow = r#"{"device_identity":"test","msl_reuse":{"other":{"entries":1}}}"#;
        assert!(parse_runner_prewarm_json(shadow).is_none());
    }
}
