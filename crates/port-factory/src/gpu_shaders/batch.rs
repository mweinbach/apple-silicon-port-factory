use super::*;
use crate::json_output::{JsonObj, JsonValue};
use dxil_metal::{
    spirv_metal::{self, MetalToolchain, MslCompileOptions, ShaderOptions, ShaderSource},
    ShaderStage,
};

/// One loose D3D8/9 function. Token streams don't carry a byte length,
/// so decode instruction boundaries before selecting a prefix of jobs.
/// A literal END in a comment or immediate is not a terminator.
pub(super) struct TokenInput {
    pub name: String,
    pub version: dxil_metal::native_sm13::Version,
    pub hash: u128,
    pub(super) bytes: Vec<u8>,
}

impl TokenInput {
    pub fn read(file: &Path, name: String, bytes: Vec<u8>) -> Result<Self> {
        use dxil_metal::native_sm13;
        let version = native_sm13::detect(&bytes)
            .ok_or_else(|| anyhow::anyhow!("invalid SM1–3 version token"))?;
        let suffix = file.extension().unwrap_or_default().to_string_lossy();
        if (suffix.eq_ignore_ascii_case("vso") && version.stage != ShaderStage::Vertex)
            || (suffix.eq_ignore_ascii_case("pso") && version.stage != ShaderStage::Fragment)
        {
            anyhow::bail!("SM1–3 profile {version} contradicts the .{suffix} extension");
        }
        let words = native_sm13::collect_tokens(|i| {
            let start = i.checked_mul(4)?;
            Some(u32::from_le_bytes(
                bytes.get(start..start.checked_add(4)?)?.try_into().ok()?,
            ))
        })
        .map_err(|e| anyhow::anyhow!("{version}: {e}"))?;
        if words.len() * 4 != bytes.len() {
            anyhow::bail!("{version}: trailing bytes after the shader END token");
        }
        Ok(Self {
            name,
            version,
            hash: dxil_metal::hash::hash128(&bytes),
            bytes,
        })
    }

    pub fn compile(
        &self,
        pipeline: Option<&ShaderPipeline>,
        target: Option<spirv_metal::MetalTarget>,
    ) -> Result<std::sync::Arc<dxil_metal::CompiledShader>> {
        let pipeline = pipeline
            .filter(|p| p.policy() != dxil_metal::CompilerPolicy::Msc)
            .ok_or_else(|| {
                anyhow::anyhow!("SM1–3 requires --native-target or a native compiler policy")
            })?;
        // Use the same optimize flag and input bytes as runtime stage creation.
        // compile_sm13 also verifies the typed bindings and request identity.
        let shader = pipeline.compile_sm13(&self.bytes, self.version.stage, true)?;
        if let Some(target) = target {
            target.check_deployment(&shader.metallib)?;
        }
        Ok(shader)
    }
}

pub(super) struct TextInput {
    pub name: String,
    pub(super) text: String,
    pub(super) glsl: Option<ShaderStage>,
    pub entries: Vec<(String, ShaderStage)>,
}

impl TextInput {
    pub fn read(file: &Path, name: String, bytes: Vec<u8>, format: ShaderFormatId) -> Result<Self> {
        let glsl = if format == ShaderFormatId::GlslSource {
            Some(
                dxil_metal::formats::glsl_stage(Some(file))
                    .context("GLSL needs a .vert, .frag or .comp stage suffix")?,
            )
        } else {
            None
        };
        let mut shader = Self {
            name,
            text: String::from_utf8(bytes)?,
            glsl,
            entries: Vec::new(),
        };
        shader.entries = spirv_metal::entry_points(shader.source())?;
        anyhow::ensure!(!shader.entries.is_empty(), "shader has no entry points");
        Ok(shader)
    }

    pub fn source(&self) -> ShaderSource<'_> {
        match self.glsl {
            Some(stage) => ShaderSource::Glsl {
                source: &self.text,
                stage,
            },
            None => ShaderSource::Wgsl(&self.text),
        }
    }

    pub fn key(&self) -> (Option<ShaderStage>, u128) {
        (self.glsl, dxil_metal::hash::hash128(self.text.as_bytes()))
    }
}

pub(super) fn compile_checked(
    source: ShaderSource<'_>,
    cache: &dxil_metal::ShaderCache,
    name: &str,
    stage: ShaderStage,
    resolved: Option<&MetalToolchain>,
) -> Result<std::sync::Arc<dxil_metal::CompiledShader>, dxil_metal::Error> {
    let legacy;
    let tools = match resolved {
        Some(tools) => tools,
        None => {
            legacy = MetalToolchain::discover_legacy(MslCompileOptions::from_env())?;
            &legacy
        }
    };
    let options = ShaderOptions {
        stage: Some(stage),
        entry_point: Some(name.to_owned()),
        ..Default::default()
    };
    let shader = spirv_metal::translate(source, &options, tools.msl_options())?;
    let compiled = shader.compile_cached(cache, tools)?;
    if let Some(target) = tools.target() {
        target.check_deployment(&compiled.metallib)?;
    }
    if compiled.producer != dxil_metal::ShaderProducer::Naga
        || compiled.stage != stage
        || compiled.function_name != shader.translation().metal_function_name
    {
        return Err(dxil_metal::Error::InvalidInput(
            "portable library does not match the selected producer, stage and entry".into(),
        ));
    }
    Ok(compiled)
}

/// Controls the offline scanner. The export limit selects a prefix in
/// deterministic order. The worker limit changes only the scheduling.
#[derive(Debug, Default, Clone, Copy)]
pub struct PrecompileOptions {
    pub limit: Option<usize>,
    pub jobs: Option<std::num::NonZeroUsize>,
    pub strict: bool,
    /// Include per-export input and library identities. Implies strict selection.
    pub artifacts: bool,
    /// One explicit offline toolchain for all inputs. Implies strict selection
    /// and in-process native compilation for Direct3D.
    pub native_target: Option<spirv_metal::MetalTarget>,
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

    /// Count only successful exports whose MTLB header was verified.
    pub fn deployment_checked(&self) -> usize {
        if self.deployment.is_some() {
            self.active_wave32_converted
        } else {
            0
        }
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
        let mut report = JsonObj::new()
            .bool("complete", self.complete())
            .opt_str(
                "target_sdk",
                self.deployment.map(|t| t.platform.sdk().to_owned()),
            )
            .opt_str(
                "minimum_os",
                self.deployment
                    .map(|t| format!("{}.{}", t.min_os.0, t.min_os.1)),
            )
            .usize("deployment_checked", self.deployment_checked())
            .usize("workers", self.workers)
            .usize("files_examined", self.files_scanned)
            .usize("files_with_shaders", self.files_with_shaders)
            .usize("containers", self.total_containers)
            .usize("unique_containers", self.unique_containers)
            .usize("dxil", self.dxil_containers)
            .usize("dxbc", self.sm4_5_containers)
            .usize("sm1_3", self.sm1_3_functions)
            .usize("spirv", self.spirv_containers)
            .usize("text_modules", self.text_modules)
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
            .str_array("failures", self.failures.iter().cloned());
        if let Some(rows) = &self.artifacts {
            report = report.val(
                "artifacts",
                JsonValue::Array(rows.iter().map(BatchArtifact::json).collect()),
            );
        }
        report.build()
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
        let scan = discover_shaders_for_paths(&[b, a], true);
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

    #[test]
    fn every_text_entry_has_an_explicit_origin_and_stage() {
        let root = crate::bundle_common::TempDirGuard::create_unique("shader-text").unwrap();
        let file = root.path().join("stages.wgsl");
        std::fs::write(
            &file,
            "@compute @workgroup_size(1) fn first() {}\n@compute @workgroup_size(2) fn second() {}",
        )
        .unwrap();
        std::fs::write(
            root.path().join("main.frag"),
            "#version 450\nlayout(location=0) out vec4 c; void main() { c=vec4(1); }",
        )
        .unwrap();
        let plan = plan_shader_precompile_jobs(&[root.path().to_path_buf()], usize::MAX);
        let labels: Vec<_> = plan
            .iter()
            .map(|(f, n, s)| (f.as_str(), n.as_str(), s.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                ("main.frag", "main", "Fragment"),
                ("stages.wgsl", "first", "Compute"),
                ("stages.wgsl", "second", "Compute"),
            ]
        );
        let bad = root.path().join("bad.glsl");
        std::fs::write(&bad, "#version 450\nvoid main() {}").unwrap();
        let discovered = discover_shaders_for_paths(&[bad], true);
        assert_eq!(discovered.input_issues.len(), 1);
        assert!(discovered.input_issues[0].contains("stage suffix"));
    }
}
