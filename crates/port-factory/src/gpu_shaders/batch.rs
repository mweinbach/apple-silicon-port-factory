use super::*;
use crate::json_output::{JsonObj, JsonValue};

/// Controls the offline scanner. The export limit selects a prefix in
/// deterministic order. The worker limit changes only the scheduling.
#[derive(Debug, Default, Clone, Copy)]
pub struct PrecompileOptions {
    pub limit: Option<usize>,
    pub jobs: Option<std::num::NonZeroUsize>,
    pub strict: bool,
}

pub(super) fn worker_count(requested: Option<usize>, capacity: usize, jobs: usize) -> usize {
    requested
        .filter(|&n| n != 0)
        .unwrap_or(capacity.max(1))
        .min(capacity.max(1))
        .min(jobs)
}

impl ShaderPrecompileSummary {
    /// This is an inventory of discovered exports only. It cannot certify
    /// reflection, whole-pipeline linking or execution in a guest.
    pub fn complete(&self) -> bool {
        self.active_wave32_exports > 0
            && self.active_wave32_converted == self.active_wave32_exports
            && self.active_wave32_failed == 0
            && self.wave64_skipped == 0
            && self.omitted_by_limit == 0
            && self.input_issues.is_empty()
    }

    pub fn data_json(&self) -> JsonValue {
        let files = self
            .by_binary
            .iter()
            .map(|(name, &(containers, converted, selected))| {
                JsonObj::new()
                    .str("name", name.clone())
                    .usize("containers", containers)
                    .usize("selected", selected)
                    .usize("converted", converted)
                    .build()
            })
            .collect();
        let mut stages = JsonObj::new();
        for (stage, count) in &self.by_stage {
            stages = stages.usize(stage, *count);
        }
        JsonObj::new()
            .bool("complete", self.complete())
            .usize("workers", self.workers)
            .usize("files_examined", self.files_scanned)
            .usize("files_with_shaders", self.files_with_shaders)
            .usize("containers", self.total_containers)
            .usize("unique_containers", self.unique_containers)
            .usize("dxil", self.dxil_containers)
            .usize("dxbc", self.sm4_5_containers)
            .usize("spirv", self.spirv_containers)
            .usize("selected", self.active_wave32_exports)
            .usize("converted", self.active_wave32_converted)
            .usize("failed", self.active_wave32_failed)
            .usize("wave64_skipped", self.wave64_skipped)
            .usize("omitted_by_limit", self.omitted_by_limit)
            .usize("metallib_bytes", self.total_metallib_bytes)
            .u64("disk_hits", self.disk_hits)
            .u64("new_compiles", self.new_compiles)
            .opt_str(
                "direct3d_namespace",
                (!self.converter_fingerprint.is_empty())
                    .then(|| self.converter_fingerprint.clone()),
            )
            .opt_str("portable_namespace", self.portable_namespace.clone())
            .f64("elapsed_seconds", self.elapsed_secs)
            .val("by_file", JsonValue::Array(files))
            .val("by_stage", stages.build())
            .str_array("input_issues", self.input_issues.iter().cloned())
            .str_array("failures", self.failures.iter().cloned())
            .build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_limit_only_the_number_of_workers() {
        for (requested, capacity, jobs, expected) in [
            (None, 32, 50, 32),
            (Some(0), 32, 50, 32),
            (Some(2), 32, 50, 2),
            (Some(128), 32, 50, 32),
            (Some(8), 32, 3, 3),
            (Some(1), 32, 0, 0),
            (None, 0, 1, 1),
        ] {
            assert_eq!(worker_count(requested, capacity, jobs), expected);
        }
    }

    #[test]
    fn same_leaf_names_keep_distinct_rows_and_stable_order() {
        let root = crate::bundle_common::TempDirGuard::create_unique("shader-names").unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        let spv = dxil_metal::spirv_metal::sample_vulkan_compute_spirv();
        for dir in [&a, &b] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("main.spv"), &spv).unwrap();
        }
        let scan = discover_shaders_for_paths(&[b, a]);
        assert!(scan.input_issues.is_empty());
        assert_eq!(scan.by_binary.len(), 2);
        assert_eq!(scan.spirv[0].binary_name, "[1] main.spv");
        assert_eq!(scan.spirv[1].binary_name, "[2] main.spv");
    }

    #[test]
    fn truncated_or_empty_portable_inputs_never_report_ready() {
        let root = crate::bundle_common::TempDirGuard::create_unique("shader-scan").unwrap();
        let spv = dxil_metal::spirv_metal::sample_vulkan_compute_spirv();
        let bad = root.path().join("bad.spv");
        let mut unaligned = spv.clone();
        unaligned.push(4);
        // The PE scanner could find a valid prefix. A loose shader file
        // must be parsed in full, including the final instruction.
        std::fs::write(&bad, unaligned).unwrap();
        let empty = root.path().join("empty.spv");
        std::fs::write(&empty, []).unwrap();
        let good = root.path().join("valid.spv");
        std::fs::write(&good, spv).unwrap();
        let r = precompile_shaders_with_options(
            &[bad, empty, good, root.path().join("absent.spv")],
            Some(root.path().join("private")),
            PrecompileOptions {
                limit: Some(0),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.input_issues.len(), 3);
        assert_eq!(r.workers, 0);
        assert_eq!(r.total_containers, 1);
        assert_eq!(r.omitted_by_limit, 1);
        assert_eq!(r.new_compiles, 0);
        assert!(r.portable_namespace.is_none() && r.converter_fingerprint.is_empty());
        assert!(!r.complete());
        let report = r.format_report();
        assert!(!report.contains("100%"));
        assert!(report.contains("UNTESTED"));
        assert_eq!(
            r.data_json().get("complete").unwrap().as_bool(),
            Some(false)
        );
    }
}
