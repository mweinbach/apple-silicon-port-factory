//! Generic offline shader & Metal 4 PSO prewarming, manifest inspection, portable bundle
//! export, and strict archive-only cache-hit verification (`cargo opsdb -- pso-prewarm`).
//!
//! `port-factory` intentionally does not depend on `d3d12-metal` or Metal directly. Instead:
//! - Manifest parsing, integrity inspection, deduplication, and portable bundle export run in
//!   pure Rust via [`dxil_metal::pso_manifest`].
//! - GPU compilation into `MTL4Archive` and strict archive-only verification invoke the host
//!   `port-runner` binary (`--prewarm-shaders` / `--verify-pso-cache --json`), keeping Metal 4
//!   calls strictly inside `d3d12-metal` / `dxil-metal`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, ensure, Context, Result};
use dxil_metal::pso_manifest::{
    export_portable_manifests, per_game_manifest_dir, per_game_shader_manifest_dir,
    ExportPsoManifestReport, PortablePsoManifest, PsoManifestSummary, RECORDS_FILE,
};
use dxil_metal::{cache::MslReuseStats, precompiled, CompilerPolicy};
use port_manifest::GameManifest;

use crate::bundle_common::{find_or_build_host_port_runner, find_or_build_release_binary};
use crate::json_output::{exit_codes, JsonObj, JsonValue};
use crate::vfs::WinFs;

pub mod sm13;

/// Options for [`run_pso_prewarm`].
#[derive(Debug, Clone)]
pub struct PsoPrewarmOptions {
    pub workspace_root: PathBuf,
    /// Optional `game.toml` manifest (used for per-game `id` discovery and knobs).
    pub manifest_path: Option<PathBuf>,
    /// Optional game directory or `.app` bundle path.
    pub game_dir: Option<PathBuf>,
    /// Explicit portable PSO manifest director(ies) (`records.p2m` + `blobs/`).
    pub pso_manifest_dirs: Vec<PathBuf>,
    /// Explicit portable Tier-1 shader manifest directory (`records.aw2m` and its input blobs).
    pub shader_manifest_dir: Option<PathBuf>,
    /// Override writable Tier-1 `.aw2s` shader cache root (`PORT_SHADER_CACHE`).
    pub shader_cache_dir: Option<PathBuf>,
    /// Override writable Tier-2 `MTL4Archive` PSO cache root (`PORT_PSO_CACHE`).
    pub pso_cache_dir: Option<PathBuf>,
    /// Worker thread count override (`--prewarm-jobs N`).
    pub jobs: Option<usize>,
    /// After prewarming, re-open a fresh `PipelineCache` and validate 100% archive-only hits.
    pub verify: bool,
    /// Skip compiling; only validate archive-only hits against existing `MTL4Archive`s.
    pub verify_only: bool,
    /// Pure-Rust manifest inspection only (do not invoke `port-runner`).
    pub inspect_only: bool,
    /// Hash-verify every referenced blob during inspection (slower, checks bit-rot).
    pub verify_blob_hashes: bool,
    /// Export deduplicated portable `pso_manifest` (and optional `shader_manifest`) into this
    /// target directory or `.app` bundle's `Contents/Resources/ShaderCache/` (zero `*.mtl4a`).
    pub export_bundle_dir: Option<PathBuf>,
    /// Optional pre-resolved `port-runner` binary path (useful in tests or `steam-convert`).
    pub runner_override: Option<PathBuf>,
}

impl PsoPrewarmOptions {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root,
            manifest_path: None,
            game_dir: None,
            pso_manifest_dirs: Vec::new(),
            shader_manifest_dir: None,
            shader_cache_dir: None,
            pso_cache_dir: None,
            jobs: None,
            verify: false,
            verify_only: false,
            inspect_only: false,
            verify_blob_hashes: false,
            export_bundle_dir: None,
            runner_override: None,
        }
    }
}

/// Parsed JSON payload returned by `port-runner --prewarm-shaders --json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunnerPrewarmStats {
    pub device_identity: String,
    pub shader_namespace: String,
    pub shader_compiler: String,
    pub shader_backend: String,
    pub was_cold_device: bool,
    pub manifests_processed: usize,
    pub tier1_total: usize,
    pub tier1_compiled: usize,
    pub tier1_failed: usize,
    pub tier1_cache_hits: usize,
    pub tier1_new_compiles: usize,
    pub tier1_stage_reuses: usize,
    pub tier1_native_probes: usize,
    pub tier1_native_probe_hits: usize,
    pub msl_reuse: Option<MslReuseStats>,
    pub utility_pipelines: usize,
    pub pso_total: usize,
    pub pso_compiled: usize,
    pub pso_failed: usize,
    pub pso_archive_hits: usize,
    pub pso_memory_hits: usize,
    pub pso_new_compiles: usize,
    pub archive_written: Option<PathBuf>,
    pub elapsed_ms: u64,
    pub verify_ran: bool,
    pub verify_passed: bool,
    pub verify_archives_loaded: usize,
    pub verify_indexed_keys: usize,
    pub verify_pso_total: usize,
    pub verify_pso_hits: usize,
    pub verify_pso_misses: usize,
    pub verify_archive_hits: u64,
    pub verify_memory_hits: u64,
    pub verify_compiles: u64,
    pub verify_tier1_total: usize,
    pub verify_tier1_hits: usize,
    pub verify_tier1_misses: usize,
    pub verify_tier1_compiles: u64,
    pub verify_elapsed_ms: u64,
}

/// Complete result returned by [`run_pso_prewarm`].
#[derive(Debug, Clone, Default)]
pub struct PsoPrewarmReport {
    pub app_id: Option<String>,
    /// Only populated after verifying the complete shader index. Use
    /// `bundle-verify --full` to also check the app signature.
    pub sealed_namespace: Option<String>,
    pub shader_producers: std::collections::BTreeMap<&'static str, usize>,
    pub pso_manifest_dirs: Vec<PathBuf>,
    pub shader_manifest_dir: Option<PathBuf>,
    pub manifest_summaries: Vec<PsoManifestSummary>,
    pub export_report: Option<ExportPsoManifestReport>,
    pub exported_to: Option<PathBuf>,
    pub runner: Option<RunnerPrewarmStats>,
    pub runner_exit_code: i32,
}

impl PsoPrewarmReport {
    pub fn total_unique_recipes(&self) -> usize {
        self.manifest_summaries.iter().map(|s| s.unique_recipes).sum()
    }

    pub fn verification_passed(&self) -> bool {
        let runner_ok = match &self.runner {
            Some(r) if r.verify_ran => r.verify_passed,
            _ => true,
        };
        let export_complete = self
            .export_report
            .as_ref()
            .is_none_or(|e| e.recipes_skipped_missing_blobs == 0);
        runner_ok && export_complete
    }

    /// Reported `(tier1_failed, pso_failed)` counts from the offline prewarm runner.
    pub fn prewarm_failures(&self) -> (usize, usize) {
        self.runner
            .as_ref()
            .map(|r| (r.tier1_failed, r.pso_failed))
            .unwrap_or((0, 0))
    }

    /// True when offline prewarming reported zero Tier-1 shader and zero Metal 4 PSO failures.
    pub fn prewarm_succeeded(&self) -> bool {
        let (t1, pso) = self.prewarm_failures();
        t1 == 0 && pso == 0
    }

    /// Computes the canonical CLI exit code and optional error message for `pso-prewarm` and
    /// `aot-prewarm --with-pso-prewarm`, failing on verification misses, dropped export recipes,
    /// blob integrity errors, Tier-1/PSO compilation failures, or non-zero runner exit codes.
    pub fn exit_status(&self, verify_blob_hashes: bool) -> (i32, Option<String>) {
        let blob_errors: usize = self
            .manifest_summaries
            .iter()
            .map(|m| m.missing_blobs + m.corrupt_blobs)
            .sum();
        let runner_verify_failed = self
            .runner
            .as_ref()
            .is_some_and(|r| r.verify_ran && !r.verify_passed);
        let export_skipped = self
            .export_report
            .as_ref()
            .map(|e| e.recipes_skipped_missing_blobs)
            .unwrap_or(0);
        let failed_blobs = verify_blob_hashes && blob_errors > 0;
        let (t1_failed, pso_failed) = self.prewarm_failures();
        let failed_prewarm = t1_failed > 0 || pso_failed > 0;

        if runner_verify_failed {
            (
                exit_codes::VERIFICATION_FAILED,
                Some("PSO archive cache verification reported misses or compiles".to_string()),
            )
        } else if export_skipped > 0 {
            (
                exit_codes::VERIFICATION_FAILED,
                Some(format!(
                    "portable export dropped {export_skipped} recipe(s) due to missing or corrupt blobs"
                )),
            )
        } else if failed_blobs {
            (
                exit_codes::VERIFICATION_FAILED,
                Some(format!("PSO manifest has {blob_errors} missing/corrupt blob(s)")),
            )
        } else if failed_prewarm {
            let code = if self.runner_exit_code != 0 {
                self.runner_exit_code
            } else {
                exit_codes::RUNTIME_ERROR
            };
            (
                code,
                Some(format!(
                    "shader/PSO prewarm reported {t1_failed} Tier-1 and {pso_failed} PSO failure(s)"
                )),
            )
        } else if self.runner_exit_code != 0 {
            (
                self.runner_exit_code,
                Some(format!("port-runner exited with code {}", self.runner_exit_code)),
            )
        } else {
            (exit_codes::OK, None)
        }
    }

    pub fn to_json_data(&self) -> JsonValue {
        let mut summaries_arr = Vec::with_capacity(self.manifest_summaries.len());
        for s in &self.manifest_summaries {
            summaries_arr.push(
                JsonObj::new()
                    .str("dir", s.dir.display().to_string())
                    .usize("total_records", s.total_records)
                    .usize("unique_recipes", s.unique_recipes)
                    .usize("compute", s.compute)
                    .usize("graphics", s.graphics)
                    .usize("graphics_icb", s.graphics_icb)
                    .usize("mesh", s.mesh)
                    .usize("mesh_icb", s.mesh_icb)
                    .usize("geometry", s.geometry)
                    .usize("tessellation", s.tessellation)
                    .usize("raytracing", s.raytracing)
                    .usize("sm13", s.sm13)
                    .usize("opengl", s.opengl)
                    .usize("unique_blobs", s.unique_blobs)
                    .usize("present_blobs", s.present_blobs)
                    .usize("missing_blobs", s.missing_blobs)
                    .usize("corrupt_blobs", s.corrupt_blobs)
                    .u64("total_blob_bytes", s.total_blob_bytes)
                    .bool("clean_tail", s.clean_tail)
                    .str("content_digest", format!("{:032x}", s.content_digest))
                    .build(),
            );
        }
        let mut obj = JsonObj::new()
            .opt_str("app_id", self.app_id.clone())
            .str_array(
                "pso_manifest_dirs",
                self.pso_manifest_dirs
                    .iter()
                    .map(|p| p.display().to_string()),
            )
            .opt_str(
                "shader_manifest_dir",
                self.shader_manifest_dir
                    .as_ref()
                    .map(|p| p.display().to_string()),
            )
            .val("manifests", JsonValue::Array(summaries_arr));

        if let Some(namespace) = &self.sealed_namespace {
            let mut counts = JsonObj::new();
            for (&name, &count) in &self.shader_producers {
                counts = counts.usize(name, count);
            }
            obj = obj
                .str("sealed_namespace", namespace.clone())
                .val("shader_producers", counts.build());
        }

        if let Some(ref exp) = self.export_report {
            obj = obj.val(
                "export",
                JsonObj::new()
                    .opt_str(
                        "destination",
                        self.exported_to.as_ref().map(|p| p.display().to_string()),
                    )
                    .usize("recipes_written", exp.recipes_written)
                    .usize(
                        "recipes_skipped_missing_blobs",
                        exp.recipes_skipped_missing_blobs,
                    )
                    .usize("blobs_copied", exp.blobs_copied)
                    .u64("bytes_copied", exp.bytes_copied)
                    .str("content_digest", format!("{:032x}", exp.content_digest))
                    .build(),
            );
        }
        if let Some(ref r) = self.runner {
            let mut robj = JsonObj::new()
                .str("device_identity", r.device_identity.clone())
                .str("shader_namespace", r.shader_namespace.clone())
                .str("shader_compiler", r.shader_compiler.clone())
                .str("shader_backend", r.shader_backend.clone())
                .bool("was_cold_device", r.was_cold_device)
                .usize("manifests_processed", r.manifests_processed)
                .usize("tier1_total", r.tier1_total)
                .usize("tier1_compiled", r.tier1_compiled)
                .usize("tier1_failed", r.tier1_failed)
                .usize("tier1_cache_hits", r.tier1_cache_hits)
                .usize("tier1_new_compiles", r.tier1_new_compiles)
                .usize("tier1_stage_reuses", r.tier1_stage_reuses)
                .usize("tier1_native_probes", r.tier1_native_probes)
                .usize("tier1_native_probe_hits", r.tier1_native_probe_hits)
                .usize("utility_pipelines", r.utility_pipelines)
                .usize("pso_total", r.pso_total)
                .usize("pso_compiled", r.pso_compiled)
                .usize("pso_failed", r.pso_failed)
                .usize("pso_archive_hits", r.pso_archive_hits)
                .usize("pso_memory_hits", r.pso_memory_hits)
                .usize("pso_new_compiles", r.pso_new_compiles)
                .opt_str(
                    "archive_written",
                    r.archive_written.as_ref().map(|p| p.display().to_string()),
                )
                .u64("elapsed_ms", r.elapsed_ms);
            if let Some(stats) = r.msl_reuse {
                robj = robj.val("msl_reuse", msl_reuse_json(stats));
            }
            if r.verify_ran {
                robj = robj.val(
                    "verify",
                    JsonObj::new()
                        .bool("passed", r.verify_passed)
                        .usize("archives_loaded", r.verify_archives_loaded)
                        .usize("indexed_keys", r.verify_indexed_keys)
                        .usize("pso_total", r.verify_pso_total)
                        .usize("pso_hits", r.verify_pso_hits)
                        .usize("pso_misses", r.verify_pso_misses)
                        .u64("archive_hits", r.verify_archive_hits)
                        .u64("memory_hits", r.verify_memory_hits)
                        .u64("compiles", r.verify_compiles)
                        .usize("tier1_total", r.verify_tier1_total)
                        .usize("tier1_hits", r.verify_tier1_hits)
                        .usize("tier1_misses", r.verify_tier1_misses)
                        .u64("tier1_compiles", r.verify_tier1_compiles)
                        .u64("elapsed_ms", r.verify_elapsed_ms)
                        .build(),
                );
            }
            obj = obj.val("prewarm", robj.build());
        }
        obj.build()
    }
}

/// Default writable Tier-2 PSO cache root (`PORT_PSO_CACHE` / `AW2_PSO_CACHE` /
/// `<default shader cache>/pso`).
pub fn default_pso_cache_root(shader_cache_override: Option<&Path>) -> PathBuf {
    if let Some(v) = std::env::var_os("PORT_PSO_CACHE")
        .or_else(|| std::env::var_os("AW2_PSO_CACHE"))
        .filter(|v| !v.is_empty() && v != "0" && v != "off")
    {
        return PathBuf::from(v);
    }
    shader_cache_override
        .map(Path::to_path_buf)
        .unwrap_or_else(WinFs::default_shader_cache_dir)
        .join("pso")
}

/// Looks up a per-game recorded PSO manifest directory (`<pso_root>/pso_manifests/<id>`)
/// containing a valid `records.p2m` file. Never returns the legacy shared `pso_manifest/` dir so
/// bundle packaging never leaks another game's recipes.
pub fn discover_per_game_pso_manifest(pso_cache_root: &Path, app_id: &str) -> Option<PathBuf> {
    if app_id.trim().is_empty() {
        return None;
    }
    let dir = per_game_manifest_dir(pso_cache_root, app_id);
    dir.join(RECORDS_FILE).is_file().then_some(dir)
}

/// Looks up a per-game recorded Tier-1 shader manifest directory (`<shader_root>/manifests/<id>`)
/// containing `records.aw2m`.
pub fn discover_per_game_shader_manifest(shader_cache_root: &Path, app_id: &str) -> Option<PathBuf> {
    if app_id.trim().is_empty() {
        return None;
    }
    let dir = per_game_shader_manifest_dir(shader_cache_root, app_id);
    dir.join("records.aw2m").is_file().then_some(dir)
}

fn is_app_bundle_dir(p: &Path) -> bool {
    p.is_dir()
        && p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        && p.join("Contents").is_dir()
}

fn load_game_manifest(path: &Path) -> Option<GameManifest> {
    let text = fs::read_to_string(path).ok()?;
    Some(GameManifest::parse(&text))
}

fn non_disabled_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0" || trimmed.eq_ignore_ascii_case("off") {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Resolves a path knob using runtime precedence (`env > game.toml [knobs]`).
/// Explicit env disable (`0` / `off` / empty) overrides `game.toml` and returns `None`.
fn effective_knob_path(
    primary_env: &str,
    legacy_env: &str,
    manifest: Option<&GameManifest>,
) -> Option<PathBuf> {
    if let Some(v) = std::env::var_os(primary_env).or_else(|| std::env::var_os(legacy_env)) {
        return non_disabled_path(&v.to_string_lossy());
    }
    let knobs = &manifest?.knobs;
    knobs
        .get(primary_env)
        .or_else(|| knobs.get(legacy_env))
        .and_then(|s| non_disabled_path(s))
}

fn push_unique_manifest_dir(pso_dirs: &mut Vec<PathBuf>, d: PathBuf) {
    if d.join(RECORDS_FILE).is_file() && !pso_dirs.contains(&d) {
        pso_dirs.push(d);
    }
}

/// Resolved target identity, manifest paths, effective cache roots, and optional input `.app`
/// shader cache root.
#[derive(Debug, Clone, Default)]
pub struct ResolvedManifestInputs {
    pub app_id: Option<String>,
    pub manifest_toml: Option<PathBuf>,
    pub app_bundle_shader_cache: Option<PathBuf>,
    pub shader_cache_root: PathBuf,
    pub pso_cache_root: PathBuf,
    pub pso_dirs: Vec<PathBuf>,
    pub shader_manifest_dir: Option<PathBuf>,
}

/// Resolves target `app_id`, effective cache roots (honoring `CLI > env > game.toml [knobs] >
/// default`), PSO manifest director(ies), optional input `.app` shader cache root, and optional
/// Tier-1 shader manifest dir.
pub fn resolve_manifest_inputs(opts: &PsoPrewarmOptions) -> Result<ResolvedManifestInputs> {
    let mut resolved_manifest_toml = opts.manifest_path.clone();
    let mut app_bundle_shader_cache: Option<PathBuf> = None;

    if let Some(ref gd) = opts.game_dir {
        if is_app_bundle_dir(gd) {
            let res = gd.join("Contents/Resources");
            if resolved_manifest_toml.is_none() && res.join("game.toml").is_file() {
                resolved_manifest_toml = Some(res.join("game.toml"));
            }
            let sc = res.join("ShaderCache");
            // A packaged runner without the development helper cannot rebuild
            // a lost release. Do not fall through to an unrelated host capture.
            if gd.join("Contents/MacOS/port-runner").is_file()
                && !gd.join("Contents/MacOS/dxil-metald").is_file()
            {
                ensure!(
                    sc.join(precompiled::INDEX).is_file(),
                    "missing required shader inventory in {}",
                    sc.display()
                );
            }
            if sc.is_dir() {
                app_bundle_shader_cache = Some(sc);
            }
        } else if resolved_manifest_toml.is_none() && gd.join("game.toml").is_file() {
            resolved_manifest_toml = Some(gd.join("game.toml"));
        }
    }

    // `--manifest App.app/Contents/Resources/game.toml` must get the same
    // sealed replay as `--game-dir App.app`. A build's empty staging directory
    // has no release payload yet.
    if app_bundle_shader_cache.is_none() {
        if let Some(resources) = resolved_manifest_toml.as_deref().and_then(Path::parent) {
            let root = resources.join("ShaderCache");
            if resources.ends_with("Contents/Resources")
                && precompiled::macos_inventory_required(&root)?
            {
                app_bundle_shader_cache = Some(root);
            }
        }
    }

    let parsed_manifest = resolved_manifest_toml
        .as_deref()
        .and_then(load_game_manifest);
    let app_id = parsed_manifest
        .as_ref()
        .and_then(|m| m.id.clone())
        .filter(|s| !s.trim().is_empty());

    let translator_root = effective_knob_path(
        "TRANSLATOR_HOME",
        "AW2_DRIVE_C",
        parsed_manifest.as_ref(),
    )
    .unwrap_or_else(WinFs::default_translator_root);
    let shader_cache_root = opts
        .shader_cache_dir
        .clone()
        .or_else(|| {
            effective_knob_path(
                "PORT_SHADER_CACHE",
                "AW2_SHADER_CACHE",
                parsed_manifest.as_ref(),
            )
        })
        .unwrap_or_else(|| translator_root.join("ShaderCache"));
    let pso_cache_root = opts
        .pso_cache_dir
        .clone()
        .or_else(|| {
            effective_knob_path("PORT_PSO_CACHE", "AW2_PSO_CACHE", parsed_manifest.as_ref())
        })
        .unwrap_or_else(|| shader_cache_root.join("pso"));

    let mut pso_dirs: Vec<PathBuf> = Vec::new();

    if !opts.pso_manifest_dirs.is_empty() {
        for explicit in &opts.pso_manifest_dirs {
            if !explicit.join(RECORDS_FILE).is_file() {
                bail!(
                    "PSO manifest not found at {} (expected {RECORDS_FILE})",
                    explicit.display()
                );
            }
            push_unique_manifest_dir(&mut pso_dirs, explicit.clone());
        }
    } else {
        if let Some(ref sc) = app_bundle_shader_cache {
            push_unique_manifest_dir(&mut pso_dirs, sc.join("pso/pso_manifest"));
        }
        // Honor explicit `PORT_PSO_MANIFEST` / `AW2_PSO_MANIFEST` (env > `game.toml [knobs]`)
        // before falling back to default per-game discovery, matching runtime discovery order.
        if !app_bundle_shader_cache
            .as_ref()
            .is_some_and(|sc| sc.join(precompiled::INDEX).is_file())
        {
            if let Some(p) = effective_knob_path(
                "PORT_PSO_MANIFEST",
                "AW2_PSO_MANIFEST",
                parsed_manifest.as_ref(),
            ) {
                push_unique_manifest_dir(&mut pso_dirs, p);
            }
        }
        if pso_dirs.is_empty() {
            if let Some(ref id) = app_id {
                if let Some(per_game) = discover_per_game_pso_manifest(&pso_cache_root, id) {
                    push_unique_manifest_dir(&mut pso_dirs, per_game);
                }
            }
        }
        if pso_dirs.is_empty() && app_id.is_none() {
            push_unique_manifest_dir(&mut pso_dirs, pso_cache_root.join("pso_manifest"));
            if let Ok(rd) = fs::read_dir(pso_cache_root.join("pso_manifests")) {
                let mut subs: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                subs.sort();
                for sub in subs {
                    push_unique_manifest_dir(&mut pso_dirs, sub);
                }
            }
        }
    }

    let shader_manifest_dir = if let Some(ref explicit) = opts.shader_manifest_dir {
        if !explicit.join("records.aw2m").is_file() {
            bail!(
                "Tier-1 shader manifest not found at {} (expected records.aw2m)",
                explicit.display()
            );
        }
        Some(explicit.clone())
    } else if let Some(ref sc) = app_bundle_shader_cache {
        let cand = sc.join("manifest");
        cand.join("records.aw2m").is_file().then_some(cand)
    } else if let Some(p) = effective_knob_path(
        "PORT_SHADER_MANIFEST",
        "AW2_SHADER_MANIFEST",
        parsed_manifest.as_ref(),
    )
    .filter(|p| p.join("records.aw2m").is_file())
    {
        Some(p)
    } else if let Some(ref id) = app_id {
        discover_per_game_shader_manifest(&shader_cache_root, id)
    } else {
        let def = shader_cache_root.join("manifest");
        def.join("records.aw2m").is_file().then_some(def)
    };

    Ok(ResolvedManifestInputs {
        app_id,
        manifest_toml: resolved_manifest_toml,
        app_bundle_shader_cache,
        shader_cache_root,
        pso_cache_root,
        pso_dirs,
        shader_manifest_dir,
    })
}

/// Exports portable PSO recipes (deduplicated `records.p2m` + only referenced blobs) and optional
/// Tier-1 shader manifest into `dst_shader_cache_dir` (e.g. `<App>.app/Contents/Resources/ShaderCache`),
/// strictly excluding host-specific `*.mtl4a` archives.
pub fn export_portable_pso_bundle(
    src_pso_manifest_dirs: &[PathBuf],
    src_shader_manifest_dir: Option<&Path>,
    dst_shader_cache_dir: &Path,
) -> Result<ExportPsoManifestReport> {
    precompiled::ensure_unsealed_destination(dst_shader_cache_dir)?;
    let dst_pso_manifest = dst_shader_cache_dir.join("pso").join("pso_manifest");
    let exp = export_portable_manifests(src_pso_manifest_dirs, &dst_pso_manifest)
        .map_err(anyhow::Error::msg)?;
    if let Some(src_sm) = src_shader_manifest_dir {
        let dst_sm = dst_shader_cache_dir.join("manifest");
        dxil_metal::manifest::Manifest::export_portable(
            std::slice::from_ref(&src_sm.to_path_buf()),
            &dst_sm,
        )
        .with_context(|| {
            format!(
                "exporting Tier-1 shader manifest from {} to {}",
                src_sm.display(),
                dst_sm.display()
            )
        })?;
    }
    Ok(exp)
}

/// Removes any accidentally present host-specific `*.mtl4a` / `*.idx` files under a bundle
/// `ShaderCache` root.
pub fn ensure_zero_mtl4a_in_dir(dir: &Path) -> usize {
    if precompiled::ensure_unsealed_destination(dir).is_err() {
        return 0;
    }
    let mut removed = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if cur.join(precompiled::INDEX).exists() || cur.is_symlink() {
            continue;
        }
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e == "mtl4a")
            {
                let _ = fs::remove_file(&p);
                let _ = fs::remove_file(p.with_extension("idx"));
                removed += 1;
            }
        }
    }
    removed
}

/// Lightweight JSON field extractors for the structured envelope emitted by
/// `port-runner --prewarm-shaders --json` (zero `serde` dependency).
fn extract_json_str(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if after.starts_with("null") {
        return None;
    }
    let after = after.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = after.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn extract_json_u64(json: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn extract_json_bool(json: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if after.starts_with("true") {
        Some(true)
    } else if after.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn extract_json_object<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if !after.starts_with('{') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    for (i, ch) in after.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&after[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

pub fn msl_reuse_summary(stats: MslReuseStats) -> String {
    format!(
        "Metal library builds {} ({} failed), {} reuses, {} shared errors, {}/{} bytes retained",
        stats.build_attempts, stats.build_failures, stats.reuses, stats.shared_failures,
        stats.resident_bytes, stats.limit_bytes
    )
}

/// Keep tool invocations distinct from per-key artifact production in both
/// the standalone runner and the factory JSON envelope.
pub fn msl_reuse_json(stats: MslReuseStats) -> JsonValue {
    JsonObj::new()
        .u64("limit_bytes", stats.limit_bytes)
        .u64("resident_bytes", stats.resident_bytes)
        .usize("entries", stats.entries)
        .u64("build_attempts", stats.build_attempts)
        .u64("build_failures", stats.build_failures)
        .u64("reuses", stats.reuses)
        .u64("shared_failures", stats.shared_failures)
        .build()
}

pub fn parse_runner_prewarm_json(stdout: &str) -> Option<RunnerPrewarmStats> {
    let data = extract_json_object(stdout, "data").unwrap_or(stdout);
    let device_identity = extract_json_str(data, "device_identity")?;
    let mut st = RunnerPrewarmStats {
        device_identity,
        shader_namespace: extract_json_str(data, "shader_namespace").unwrap_or_default(),
        shader_compiler: extract_json_str(data, "shader_compiler").unwrap_or_default(),
        shader_backend: extract_json_str(data, "shader_backend").unwrap_or_default(),
        was_cold_device: extract_json_bool(data, "was_cold_device").unwrap_or(false),
        manifests_processed: extract_json_u64(data, "manifests_processed").unwrap_or(0) as usize,
        tier1_total: extract_json_u64(data, "tier1_total").unwrap_or(0) as usize,
        tier1_compiled: extract_json_u64(data, "tier1_compiled").unwrap_or(0) as usize,
        tier1_failed: extract_json_u64(data, "tier1_failed").unwrap_or(0) as usize,
        tier1_cache_hits: extract_json_u64(data, "tier1_cache_hits").unwrap_or(0) as usize,
        tier1_new_compiles: extract_json_u64(data, "tier1_new_compiles").unwrap_or(0) as usize,
        tier1_stage_reuses: extract_json_u64(data, "tier1_stage_reuses").unwrap_or(0) as usize,
        tier1_native_probes: extract_json_u64(data, "tier1_native_probes").unwrap_or(0) as usize,
        tier1_native_probe_hits: extract_json_u64(data, "tier1_native_probe_hits").unwrap_or(0) as usize,
        utility_pipelines: extract_json_u64(data, "utility_pipelines").unwrap_or(0) as usize,
        pso_total: extract_json_u64(data, "pso_total").unwrap_or(0) as usize,
        pso_compiled: extract_json_u64(data, "pso_compiled").unwrap_or(0) as usize,
        pso_failed: extract_json_u64(data, "pso_failed").unwrap_or(0) as usize,
        pso_archive_hits: extract_json_u64(data, "pso_archive_hits").unwrap_or(0) as usize,
        pso_memory_hits: extract_json_u64(data, "pso_memory_hits").unwrap_or(0) as usize,
        pso_new_compiles: extract_json_u64(data, "pso_new_compiles").unwrap_or(0) as usize,
        archive_written: extract_json_str(data, "archive_written").map(PathBuf::from),
        elapsed_ms: extract_json_u64(data, "elapsed_ms").unwrap_or(0),
        ..Default::default()
    };
    if data.contains(r#""msl_reuse""#) {
        let msl = extract_json_object(data, "msl_reuse")?;
        let stats = MslReuseStats {
            limit_bytes: extract_json_u64(msl, "limit_bytes")?,
            resident_bytes: extract_json_u64(msl, "resident_bytes")?,
            entries: usize::try_from(extract_json_u64(msl, "entries")?).ok()?,
            build_attempts: extract_json_u64(msl, "build_attempts")?,
            build_failures: extract_json_u64(msl, "build_failures")?,
            reuses: extract_json_u64(msl, "reuses")?,
            shared_failures: extract_json_u64(msl, "shared_failures")?,
        };
        let completed = stats.build_attempts.checked_sub(stats.build_failures)?;
        if !((1u64 << 20)..=(1u64 << 30)).contains(&stats.limit_bytes)
            || stats.limit_bytes % (1 << 20) != 0
            || stats.resident_bytes > stats.limit_bytes
            || stats.entries as u64 > completed
            || (stats.entries == 0) != (stats.resident_bytes == 0)
        {
            return None;
        }
        st.msl_reuse = Some(stats);
    }
    if let Some(ver) = extract_json_object(data, "verify") {
        st.verify_ran = true;
        st.verify_passed = extract_json_bool(ver, "passed").unwrap_or(false);
        st.verify_archives_loaded = extract_json_u64(ver, "archives_loaded").unwrap_or(0) as usize;
        st.verify_indexed_keys = extract_json_u64(ver, "indexed_keys").unwrap_or(0) as usize;
        st.verify_pso_total = extract_json_u64(ver, "pso_total").unwrap_or(0) as usize;
        st.verify_pso_hits = extract_json_u64(ver, "pso_hits").unwrap_or(0) as usize;
        st.verify_pso_misses = extract_json_u64(ver, "pso_misses").unwrap_or(0) as usize;
        st.verify_archive_hits = extract_json_u64(ver, "archive_hits").unwrap_or(0);
        st.verify_memory_hits = extract_json_u64(ver, "memory_hits").unwrap_or(0);
        st.verify_compiles = extract_json_u64(ver, "compiles").unwrap_or(0);
        st.verify_tier1_total = extract_json_u64(ver, "tier1_total").unwrap_or(0) as usize;
        st.verify_tier1_hits = extract_json_u64(ver, "tier1_hits").unwrap_or(0) as usize;
        st.verify_tier1_misses = extract_json_u64(ver, "tier1_misses").unwrap_or(0) as usize;
        st.verify_tier1_compiles = extract_json_u64(ver, "tier1_compiles").unwrap_or(0);
        st.verify_elapsed_ms = extract_json_u64(ver, "elapsed_ms").unwrap_or(0);
    }
    Some(st)
}

/// Runs the generic offline PSO manifest inspection, export, `MTL4Archive` prewarming, and
/// optional strict archive-only cache-hit verification workflow.
pub fn run_pso_prewarm(opts: &PsoPrewarmOptions) -> Result<PsoPrewarmReport> {
    run_pso_prewarm_with_build(opts, None)
}

/// Only the explicitly selected tools and captures may contribute to a release export.
pub(crate) struct IsolatedBuild {
    pub home: PathBuf,
    pub policy: CompilerPolicy,
    pub msc: Option<ConverterTools>,
    pub utility_export: Option<PathBuf>,
}

pub(crate) struct ConverterTools {
    pub helper: PathBuf,
    pub converter: PathBuf,
    pub dxilconv: Option<PathBuf>,
}

/// Match the runner's environment-over-manifest precedence without installing
/// any game knobs in the factory process.
pub(crate) fn package_policy(manifest: &GameManifest) -> Result<CompilerPolicy> {
    if std::env::var_os("PORT_SHADER_COMPILER").is_none() {
        if let Some(value) = manifest.knobs.get("PORT_SHADER_COMPILER") {
            return Ok(value.parse()?);
        }
    }
    Ok(CompilerPolicy::from_env()?)
}

pub(crate) fn check_package_target(manifest: &GameManifest, required: &str) -> Result<()> {
    let expected = dxil_metal::native::parse_target(required)?;
    let supplied = if std::env::var_os("PORT_SHADER_TARGET").is_some() {
        dxil_metal::native::native_target()?
    } else if let Some(value) = manifest.knobs.get("PORT_SHADER_TARGET") {
        dxil_metal::native::parse_target(value)?
    } else {
        return Ok(());
    };
    ensure!(
        supplied.platform == expected.platform && supplied.min_os == expected.min_os,
        "PORT_SHADER_TARGET conflicts with the package target {required}"
    );
    Ok(())
}

impl IsolatedBuild {
    /// A replay can encounter requests absent from the standalone capture.
    /// Keep any new recordings private. In particular a mixed recipe stage can
    /// have a derived key and need no standalone artifact at all.
    pub(crate) fn request_input(&self, cmd: &mut Command, manifest: &Path, verifying: bool) {
        if verifying {
            cmd.env("PORT_SHADER_MANIFEST", manifest);
        } else {
            cmd.env("PORT_SHADER_MANIFEST", self.home.join("recordings"))
                .env("PORT_SHADER_MANIFEST_FALLBACK", manifest);
        }
    }

    pub fn command(&self, runner: &Path) -> Command {
        let mut cmd = Command::new(runner);
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOME", &self.home)
            .env("TMPDIR", &self.home)
            .env("PORT_LOG_DIR", self.home.join("logs"))
            .env("PORT_SHADER_COMPILER", self.policy.as_str())
            .env("PORT_SHADER_MANIFEST_FALLBACK", "0")
            .env("PORT_PSO_MANIFEST_FALLBACK", "0");
        // Xcode selection matters to native compilation even without utility export.
        for name in [
            "DEVELOPER_DIR",
            "MTL_DEBUG_LAYER",
            "PORT_SHADERD_WORKERS",
            "PORT_PREWARM_SHADER_THREADS",
        ] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd
    }

    pub(crate) fn runner(&self, runner: &Path, verify_namespace: Option<&str>) -> Command {
        let mut cmd = self.command(runner);
        if let Some(namespace) = verify_namespace {
            cmd.env("PORT_SHADER_BACKEND", "cache-only")
                .env("PORT_SHADER_FINGERPRINT", namespace);
        } else {
            // These are compiler inputs. A cache-only replay needs only the
            // resulting exact namespace, even for recipe-specific selection.
            for name in ["PORT_SHADER_TARGET", "PORT_SHADER_SELECTION"] {
                if let Some(value) = std::env::var_os(name) {
                    cmd.env(name, value);
                }
            }
            if let Some(msc) = &self.msc {
                cmd.env("PORT_SHADER_BACKEND", "helper")
                    .env("PORT_SHADERD", &msc.helper)
                    .env("METAL_IRCONVERTER_DYLIB", &msc.converter);
                if let Some(lib) = &msc.dxilconv {
                    cmd.env("AW2_DXILCONV", lib);
                }
            } else {
                cmd.env("PORT_SHADER_BACKEND", "inprocess");
                if self.policy == CompilerPolicy::Native {
                    if let Some(mib) = std::env::var_os("PORT_PREWARM_MSL_CACHE_MIB") {
                        cmd.env("PORT_PREWARM_MSL_CACHE_MIB", mib);
                    }
                }
            }
            if let Some(dir) = &self.utility_export {
                cmd.env("PORT_METAL_UTILITY_EXPORT", dir);
            }
        }
        cmd
    }
}

pub(crate) fn run_pso_prewarm_with_build(
    opts: &PsoPrewarmOptions,
    build: Option<&IsolatedBuild>,
) -> Result<PsoPrewarmReport> {
    let ResolvedManifestInputs {
        app_id,
        manifest_toml: resolved_manifest_toml,
        app_bundle_shader_cache,
        shader_cache_root: host_shader_cache,
        pso_cache_root: host_pso_cache,
        pso_dirs,
        shader_manifest_dir,
    } = resolve_manifest_inputs(opts)?;
    let shader_manifest_dir = if build.is_some() {
        // Packaging has already selected its captures. In particular, preserve
        // an intentionally absent records.aw2m in a recipe-only build.
        opts.shader_manifest_dir.clone()
    } else {
        shader_manifest_dir
    };

    let (sealed, shader_producers) = match &app_bundle_shader_cache {
        Some(root) if precompiled::macos_inventory_required(root)? => {
            let verified = precompiled::Bundle::verify_for(root, precompiled::Platform::MacOS)
                .context("verifying source app shader inventory")?;
            (Some(verified.bundle), verified.producers)
        }
        _ => (None, Default::default()),
    };
    if let Some(bundle) = &sealed {
        let root = &bundle.root;
        ensure!(
            pso_dirs == [root.join(precompiled::RECIPES)]
                && shader_manifest_dir == bundle.standalone_manifest()
                && opts.shader_cache_dir.is_none()
                && resolved_manifest_toml == root.parent().map(|d| d.join("game.toml")),
            "a sealed app must replay its own manifests and shader cache. Use --pso-cache for a separate writable device cache"
        );
        if !opts.inspect_only {
            if let Some(dir) = &opts.pso_cache_dir {
                precompiled::ensure_unsealed_destination(dir)?;
            }
            ensure!(
                opts.export_bundle_dir.is_none(),
                "replay a sealed app directly. Use --inspect --export-bundle to copy its recorded inputs, or --precompiled-shaders to rebuild"
            );
        }
    } else if !opts.inspect_only {
        precompiled::ensure_unsealed_destination(&host_shader_cache)?;
        precompiled::ensure_unsealed_destination(&host_pso_cache)?;
    }

    let mut manifest_summaries = Vec::with_capacity(pso_dirs.len());
    for dir in &pso_dirs {
        let loaded = PortablePsoManifest::load(dir).map_err(anyhow::Error::msg)?;
        manifest_summaries.push(loaded.inspect(opts.verify_blob_hashes));
    }

    let mut report = PsoPrewarmReport {
        app_id,
        sealed_namespace: sealed.as_ref().map(|b| b.namespace.clone()),
        shader_producers,
        pso_manifest_dirs: pso_dirs.clone(),
        shader_manifest_dir: shader_manifest_dir.clone(),
        manifest_summaries,
        export_report: None,
        exported_to: None,
        runner: None,
        runner_exit_code: 0,
    };

    // Export portable bundle if requested (`--export-bundle <APP_OR_DIR>`).
    if let Some(ref dst_raw) = opts.export_bundle_dir {
        if pso_dirs.is_empty() {
            bail!("cannot export portable PSO bundle: no PsoManifest (records.p2m) discovered");
        }
        let dst_shader_cache = if is_app_bundle_dir(dst_raw) {
            dst_raw.join("Contents/Resources/ShaderCache")
        } else {
            dst_raw.clone()
        };
        if let Some(bundle) = &sealed {
            precompiled::ensure_outside_bundle(&bundle.root, &dst_shader_cache)?;
        }
        let exp = export_portable_pso_bundle(
            &pso_dirs,
            shader_manifest_dir.as_deref(),
            &dst_shader_cache,
        )?;
        ensure_zero_mtl4a_in_dir(&dst_shader_cache);
        let export_dropped = exp.recipes_skipped_missing_blobs;
        report.export_report = Some(exp);
        report.exported_to = Some(dst_shader_cache);
        // Reject incomplete exports before prewarm/verification so `--export-bundle ... --verify`
        // never reports a passing subset when requested recipes were dropped due to missing or
        // corrupt blobs.
        if export_dropped > 0 && !opts.inspect_only {
            return Ok(report);
        }
    }

    if opts.inspect_only {
        return Ok(report);
    }

    if pso_dirs.is_empty() && shader_manifest_dir.is_none() {
        bail!(
            "no PSO manifest (records.p2m) or Tier-1 shader manifest (records.aw2m) found; \
             run the game once to record its PSOs, or pass --pso-manifest <DIR>"
        );
    }

    let runner = match &opts.runner_override {
        Some(p) => p.clone(),
        None => find_or_build_host_port_runner(&opts.workspace_root)?,
    };

    // Pass explicit manifest director(ies) so `port-runner` prewarms and verifies exactly the
    // targeted game's manifest(s) (rather than unrelated games). When `--export-bundle` merged
    // manifests into a bundle dir, pass the exported manifest so `prewarmed_manifests.txt`
    // records the exact bundled digest on the host immediately.
    let runner_pso_dirs: Vec<PathBuf> = if let Some(ref exported_sc) = report.exported_to {
        let exported_pso = exported_sc.join("pso/pso_manifest");
        if exported_pso.join(RECORDS_FILE).is_file() {
            vec![exported_pso]
        } else {
            pso_dirs.clone()
        }
    } else {
        pso_dirs.clone()
    };

    // When exporting a portable bundle AND verifying (`--export-bundle <DIR> --verify`), run
    // verification in a second fresh `port-runner` invocation with `PORT_SHADER_CACHE_FALLBACK`
    // cleared so verification strictly proves the exported bundle itself persisted every
    // required Tier-1 `.aw2s` entry to disk (rather than passing via host cache fallback).
    let replay = sealed.as_ref();
    let separate_export_verify =
        (report.exported_to.is_some() || replay.is_some()) && opts.verify && !opts.verify_only;

    let build_runner_cmd = |do_prewarm: bool,
                            do_verify: bool,
                            clear_fallback: bool,
                            namespace: Option<&str>| {
        let mut cmd = match build {
            Some(build) => build.runner(&runner, namespace),
            None => Command::new(&runner),
        };
        cmd.env_remove("PORT_PRECOMPILED_REPLAY_ROOT")
            .env_remove("PORT_PRECOMPILED_REPLAY_CACHE")
            .env_remove("PORT_PRECOMPILED_EXPORT_REFLECTION");
        if let Some(ref mp) = resolved_manifest_toml {
            cmd.arg("--manifest").arg(mp);
        }
        if do_prewarm {
            cmd.arg("--prewarm-shaders");
        }
        if do_verify {
            cmd.arg("--verify-pso-cache");
        }
        if let Some(n) = opts.jobs {
            cmd.arg("--prewarm-jobs").arg(n.to_string());
        }
        cmd.arg("--json");
        if let Some(bundle) = replay {
            // A workspace runner reading a signed input must activate the same
            // policy, reflection inputs, utilities and archives as its launcher.
            cmd.env("PORT_PRECOMPILED_REPLAY_ROOT", &bundle.root);
            if std::env::var_os("PORT_SHADER_COMPILER").is_none() {
                cmd.env("PORT_SHADER_COMPILER", bundle.policy().as_str());
            }
            if let Some(dir) = &opts.pso_cache_dir {
                cmd.env("PORT_PRECOMPILED_REPLAY_CACHE", dir);
            }
            return cmd;
        }
        if let Some(ns) = namespace.filter(|s| CompilerPolicy::from_namespace(s).is_some()) {
            cmd.env("PORT_SHADER_BACKEND", "cache-only")
                .env("PORT_SHADER_FINGERPRINT", ns)
                .env_remove("PORT_SHADER_TARGET")
                .env_remove("PORT_SHADER_SELECTION");
        }
        for dir in &runner_pso_dirs {
            cmd.arg("--pso-manifest").arg(dir);
        }
        if runner_pso_dirs.is_empty() {
            // Shader-only invocation (no PSO manifest discovered or requested): disable PSO
            // manifest discovery so `scope_default_manifests_for_app_id` or unrelated global
            // `pso_manifest` directories cannot interfere with Tier-1-only prewarm/verify.
            cmd.env("PORT_PSO_MANIFEST", "0");
            cmd.env("AW2_PSO_MANIFEST", "0");
        }
        if let Some(ref exported_sc) = report.exported_to {
            // Route portable Tier-1 `.aw2s` shader cache entries directly into the exported bundle
            // while keeping device-specific `MTL4Archive` PSOs strictly outside it on the host.
            cmd.env("PORT_SHADER_CACHE", exported_sc);
            cmd.env("PORT_PSO_CACHE", &host_pso_cache);
            if do_prewarm && build.is_some_and(|b| b.msc.is_some()) {
                cmd.env("PORT_PRECOMPILED_EXPORT_REFLECTION", exported_sc);
            }
            if clear_fallback || build.is_some() {
                // Explicitly disable ALL fallback shader-cache discovery (`game.toml [knobs]`,
                // exe-relative bundle paths, and `~/Library/Caches/port-factory/shaders`) so
                // strict export verification reads strictly from the exported bundle on disk.
                cmd.env("PORT_SHADER_CACHE_FALLBACK", "0");
            } else {
                // Seed from an explicit `--shader-cache`, else the input `.app` bundle's own
                // `Contents/Resources/ShaderCache` (e.g. `--game-dir Source.app --export-bundle
                // Dest`), else the resolved host shader cache so already-converted `.aw2s` entries
                // are copied/re-keyed into `PORT_SHADER_CACHE` without re-converting.
                let seed_fallback = opts
                    .shader_cache_dir
                    .as_ref()
                    .filter(|p| *p != exported_sc)
                    .or_else(|| app_bundle_shader_cache.as_ref().filter(|p| *p != exported_sc))
                    .or_else(|| (host_shader_cache != *exported_sc).then_some(&host_shader_cache));
                if let Some(fb) = seed_fallback {
                    cmd.env("PORT_SHADER_CACHE_FALLBACK", fb);
                }
            }
        } else {
            if let Some(ref sc) = opts.shader_cache_dir {
                cmd.env("PORT_SHADER_CACHE", sc);
            }
            if let Some(ref pc) = opts.pso_cache_dir {
                cmd.env("PORT_PSO_CACHE", pc);
            }
            // When inspecting, prewarming, or verifying an input `.app` bundle, pass its bundled
            // `Contents/Resources/ShaderCache` as `PORT_SHADER_CACHE_FALLBACK` because the child is
            // the workspace host `port-runner` (not the bundled executable).
            if let Some(ref app_sc) = app_bundle_shader_cache {
                if host_shader_cache != *app_sc {
                    cmd.env("PORT_SHADER_CACHE_FALLBACK", app_sc);
                }
            }
        }
        let runner_shader_manifest = report
            .exported_to
            .as_ref()
            .map(|sc| sc.join("manifest"))
            .filter(|m| m.join("records.aw2m").is_file())
            .or_else(|| shader_manifest_dir.clone());
        if let Some(ref sm) = runner_shader_manifest {
            if let Some(build) = build {
                build.request_input(&mut cmd, sm, namespace.is_some());
            } else {
                cmd.env("PORT_SHADER_MANIFEST", sm);
            }
        } else if !opts.pso_manifest_dirs.is_empty()
            || report.app_id.is_some()
            || app_bundle_shader_cache.is_some()
        {
            // Targeted invocation with no Tier-1 shader manifest for this game/app: prevent
            // unrelated global `ShaderCache/manifest` or other games' `manifests/*` from being
            // prewarmed or verified alongside this target.
            cmd.env("PORT_SHADER_MANIFEST", "0");
        }
        if build.is_none()
            && namespace.and_then(CompilerPolicy::from_namespace).is_none()
            && matches!(
                dxil_metal::BackendKind::from_env(),
                None | Some(dxil_metal::BackendKind::Helper)
            )
            && (CompilerPolicy::from_env() != Ok(CompilerPolicy::Native)
                || dxil_metal::BackendKind::from_env() == Some(dxil_metal::BackendKind::Helper))
            && dxil_metal::precompiled::active().is_none()
            && std::env::var_os("PORT_SHADERD").is_none()
            && std::env::var_os("AW2_SHADERD").is_none()
        {
            if let Some(sibling) = runner.parent().map(|d| d.join("dxil-metald")) {
                if sibling.is_file() {
                    cmd.env("PORT_SHADERD", sibling);
                }
            } else if let Ok(helper) =
                find_or_build_release_binary(&opts.workspace_root, "dxil-metald")
            {
                cmd.env("PORT_SHADERD", helper);
            }
        }
        cmd
    };

    let mut cmd = build_runner_cmd(
        !opts.verify_only,
        (opts.verify && !separate_export_verify) || opts.verify_only,
        opts.verify_only,
        None,
    );
    let out = cmd
        .output()
        .with_context(|| format!("invoking {} for pso-prewarm", runner.display()))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    report.runner_exit_code = out.status.code().unwrap_or(1);
    report.runner = parse_runner_prewarm_json(&stdout);
    if let Some(bundle) = replay.filter(|_| out.status.success()) {
        let stats = report
            .runner
            .as_ref()
            .context("missing sealed replay report")?;
        ensure!(
            stats.shader_namespace == bundle.namespace
                && stats.shader_compiler == bundle.policy().as_str()
                && stats.shader_backend == "cache-only",
            "runner did not activate the sealed shader inventory: {stats:?}"
        );
    }

    if let Some(ref exported_sc) = report.exported_to {
        ensure_zero_mtl4a_in_dir(exported_sc);
        // When the caller explicitly passed a separate `--shader-cache`, mirror any newly
        // compiled `.aw2s` entries back so both the bundle and explicit cache dir stay warm.
        if !opts.verify_only && build.is_none() {
            if let Some(ref explicit_sc) = opts.shader_cache_dir {
                if explicit_sc != exported_sc
                    && precompiled::ensure_unsealed_destination(explicit_sc).is_ok()
                {
                    let _ = mirror_aw2s_entries(exported_sc, explicit_sc);
                }
            }
        }
    }

    if (build.is_some() || report.runner.is_none()) && !out.status.success() {
        bail!(
            "port-runner pso-prewarm failed (exit {}): {}\n{}",
            report.runner_exit_code,
            stdout.trim(),
            stderr.trim()
        );
    }
    if !out.status.success() && !stderr.is_empty() {
        eprintln!("{}", stderr.trim());
    }

    if separate_export_verify && report.runner_exit_code == 0 {
        let namespace = report.runner.as_ref().map(|r| r.shader_namespace.as_str());
        if let Some(build) = build {
            ensure!(
                namespace.and_then(precompiled::namespace_policy) == Some(build.policy),
                "build runner returned namespace {namespace:?} for requested {} compiler",
                build.policy.as_str()
            );
        }
        let strict = build.is_some()
            || replay.is_some()
            || namespace.and_then(CompilerPolicy::from_namespace).is_some();
        let mut verify_cmd = build_runner_cmd(false, true, true, namespace);
        let v_out = verify_cmd
            .output()
            .with_context(|| format!("invoking {} for export bundle verification", runner.display()))?;
        let v_stdout = String::from_utf8_lossy(&v_out.stdout);
        let v_stderr = String::from_utf8_lossy(&v_out.stderr);
        let v_code = v_out.status.code().unwrap_or(1);
        report.runner_exit_code = v_code;
        if build.is_some() && !v_out.status.success() {
            bail!(
                "isolated cache-only verification failed (exit {v_code}): {v_stdout}\n{v_stderr}"
            );
        }
        if !v_out.status.success() && !v_stderr.is_empty() {
            eprintln!("{}", v_stderr.trim());
        }
        if let Some(v_stats) = parse_runner_prewarm_json(&v_stdout) {
            if let Some(ref mut main_stats) = report.runner {
                ensure!(
                    !strict
                        || (v_stats.verify_ran
                            && v_stats.shader_namespace == main_stats.shader_namespace
                            && v_stats.shader_compiler == main_stats.shader_compiler
                            && v_stats.shader_backend == "cache-only"),
                    "isolated verification used the wrong shader cache or backend: {v_stats:?}"
                );
                main_stats.verify_ran = v_stats.verify_ran;
                main_stats.verify_passed = v_stats.verify_passed;
                main_stats.verify_archives_loaded = v_stats.verify_archives_loaded;
                main_stats.verify_indexed_keys = v_stats.verify_indexed_keys;
                main_stats.verify_pso_total = v_stats.verify_pso_total;
                main_stats.verify_pso_hits = v_stats.verify_pso_hits;
                main_stats.verify_pso_misses = v_stats.verify_pso_misses;
                main_stats.verify_archive_hits = v_stats.verify_archive_hits;
                main_stats.verify_memory_hits = v_stats.verify_memory_hits;
                main_stats.verify_compiles = v_stats.verify_compiles;
                main_stats.verify_tier1_total = v_stats.verify_tier1_total;
                main_stats.verify_tier1_hits = v_stats.verify_tier1_hits;
                main_stats.verify_tier1_misses = v_stats.verify_tier1_misses;
                main_stats.verify_tier1_compiles = v_stats.verify_tier1_compiles;
                main_stats.verify_elapsed_ms = v_stats.verify_elapsed_ms;
            } else {
                report.runner = Some(v_stats);
            }
        } else if strict || !v_out.status.success() {
            bail!(
                "port-runner export bundle verify failed (exit {}): {}",
                v_code,
                v_stderr.trim()
            );
        }
    }
    if let Some(bundle) = replay.filter(|_| report.runner_exit_code == 0) {
        let requests = bundle.standalone_requests();
        let stats = report
            .runner
            .as_ref()
            .context("missing sealed replay report")?;
        ensure!(
            (opts.verify_only
                || (stats.pso_total == bundle.recipes
                    && stats.pso_compiled == bundle.recipes
                    && stats.pso_failed == 0
                    && stats.tier1_total == requests
                    && stats.tier1_compiled == requests
                    && stats.tier1_failed == 0
                    && stats.tier1_new_compiles == 0))
                && (!(opts.verify || opts.verify_only)
                    || (stats.verify_ran
                        && stats.verify_passed
                        && stats.verify_pso_total == bundle.recipes
                        && stats.verify_pso_hits == bundle.recipes
                        && stats.verify_pso_misses == 0
                        && stats.verify_compiles == 0
                        && stats.verify_tier1_total == requests
                        && stats.verify_tier1_hits == requests
                        && stats.verify_tier1_misses == 0
                        && stats.verify_tier1_compiles == 0)),
            "incomplete sealed replay of {} recipes: {stats:?}",
            bundle.recipes
        );
    }
    Ok(report)
}

/// Copies any missing portable `.aw2s` Tier-1 shader cache entries from `src_root` into
/// `dst_root`, preserving `<converter_namespace>/<xx>/<hash>.aw2s` layout while ignoring `pso/`.
fn mirror_aw2s_entries(src_root: &Path, dst_root: &Path) -> Result<usize> {
    let mut copied = 0usize;
    let Ok(rd) = fs::read_dir(src_root) else {
        return Ok(0);
    };
    for entry in rd.flatten() {
        let ns_dir = entry.path();
        if !ns_dir.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(ns_name) = name.to_str() else {
            continue;
        };
        if precompiled::namespace_policy(ns_name).is_none() {
            continue;
        }
        let Ok(buckets) = fs::read_dir(&ns_dir) else {
            continue;
        };
        for bucket in buckets.flatten() {
            let b_path = bucket.path();
            if !b_path.is_dir() {
                continue;
            }
            let dst_bucket = dst_root.join(ns_name).join(bucket.file_name());
            let Ok(files) = fs::read_dir(&b_path) else {
                continue;
            };
            for file in files.flatten() {
                let f_path = file.path();
                if f_path.extension().and_then(|e| e.to_str()) != Some("aw2s") {
                    continue;
                }
                let dst_file = dst_bucket.join(file.file_name());
                if dst_file.is_file() {
                    continue;
                }
                fs::create_dir_all(&dst_bucket)?;
                fs::copy(&f_path, &dst_file)?;
                copied += 1;
            }
        }
    }
    Ok(copied)
}

/// Formats a human-readable summary of [`PsoPrewarmReport`].
pub fn format_pso_prewarm_report(report: &PsoPrewarmReport) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "=== Metal 4 Shader & PSO Prewarm ===");
    if let Some(ref id) = report.app_id {
        let _ = writeln!(s, "  App ID           : {id}");
    }
    if let Some(namespace) = &report.sealed_namespace {
        let _ = writeln!(
            s,
            "  Sealed inventory : {namespace}, libraries by producer {:?}",
            report.shader_producers
        );
    }
    if report.manifest_summaries.is_empty() {
        let _ = writeln!(s, "  PSO Manifests    : (none found)");
    } else {
        for m in &report.manifest_summaries {
            let _ = writeln!(
                s,
                "  PSO Manifest     : {} ({} unique recipes: cs={} gfx={} gfx_icb={} mesh={} mesh_icb={} gs={} tess={} dxr={} sm13={} gl={}; blobs={}/{}, missing={}, corrupt={}, {:.2} MiB, digest={:032x})",
                m.dir.display(),
                m.unique_recipes,
                m.compute,
                m.graphics,
                m.graphics_icb,
                m.mesh,
                m.mesh_icb,
                m.geometry,
                m.tessellation,
                m.raytracing,
                m.sm13,
                m.opengl,
                m.present_blobs,
                m.unique_blobs,
                m.missing_blobs,
                m.corrupt_blobs,
                m.total_blob_bytes as f64 / (1024.0 * 1024.0),
                m.content_digest,
            );
        }
    }
    if let Some(ref exp) = report.export_report {
        let _ = writeln!(
            s,
            "  Portable Export  : {} ({} recipes, {} blobs, {:.2} MiB, {} skipped, digest={:032x})",
            report
                .exported_to
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            exp.recipes_written,
            exp.blobs_copied,
            exp.bytes_copied as f64 / (1024.0 * 1024.0),
            exp.recipes_skipped_missing_blobs,
            exp.content_digest,
        );
    }
    if let Some(ref r) = report.runner {
        let _ = writeln!(s, "  Device / OS      : {}", r.device_identity);
        if !r.shader_namespace.is_empty() {
            let _ = writeln!(
                s,
                "  Shader compiler  : {} ({}, {})",
                r.shader_compiler, r.shader_backend, r.shader_namespace
            );
        }
        let _ = writeln!(s, "  Cold Device      : {}", r.was_cold_device);
        let _ = writeln!(
            s,
            "  Tier-1 Shaders   : {}/{} standalone requests ready (failed={})",
            r.tier1_compiled, r.tier1_total, r.tier1_failed
        );
        let _ = writeln!(
            s,
            "  Stage work       : cache_hits={}, new_compiles={}, stage_reuses={}",
            r.tier1_cache_hits, r.tier1_new_compiles, r.tier1_stage_reuses
        );
        if r.tier1_native_probes != 0 || r.tier1_native_probe_hits != 0 {
            let _ = writeln!(
                s,
                "  Native checks    : probes={}, probe_hits={}",
                r.tier1_native_probes, r.tier1_native_probe_hits
            );
        }
        let _ = writeln!(
            s,
            "  Metal 4 PSOs     : {}/{} ready (archive_hits={}, memory_hits={}, new_compiles={}, failed={})",
            r.pso_compiled,
            r.pso_total,
            r.pso_archive_hits,
            r.pso_memory_hits,
            r.pso_new_compiles,
            r.pso_failed
        );
        if let Some(ref arch) = r.archive_written {
            let _ = writeln!(s, "  Archive Written  : {}", arch.display());
        }
        if let Some(stats) = r.msl_reuse {
            let _ = writeln!(s, "  {}", msl_reuse_summary(stats));
        }
        let _ = writeln!(s, "  Prewarm Elapsed  : {} ms", r.elapsed_ms);
        if r.verify_ran {
            let _ = writeln!(
                s,
                "  Archive Verify   : {} (pso {}/{} hit, {} misses; tier1 {}/{} hit, {} misses; archives={}, indexed_keys={}, archive_hits={}, memory_hits={}, compiles={}, tier1_compiles={}, {} ms)",
                if r.verify_passed { "PASS" } else { "FAIL" },
                r.verify_pso_hits,
                r.verify_pso_total,
                r.verify_pso_misses,
                r.verify_tier1_hits,
                r.verify_tier1_total,
                r.verify_tier1_misses,
                r.verify_archives_loaded,
                r.verify_indexed_keys,
                r.verify_archive_hits,
                r.verify_memory_hits,
                r.verify_compiles,
                r.verify_tier1_compiles,
                r.verify_elapsed_ms
            );
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_common::TempDirGuard;
    use dxil_metal::hash::hash128;
    use dxil_metal::pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, write_atomic_once, PsoRecipe,
    };

    fn write_sample_manifest(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        let rs = b"RTS0_TEST";
        let cs = b"DXBC_TEST";
        let rs_h = hash128(rs);
        let cs_h = hash128(cs);
        write_atomic_once(&blob_path(dir, rs_h), rs).unwrap();
        write_atomic_once(&blob_path(dir, cs_h), cs).unwrap();
        let recipe = PsoRecipe::Compute {
            rs_hash: rs_h,
            cs_hash: cs_h,
            pin_tg: true,
            immut_opt: true,
        };
        let framed = encode_framed_payload(&encode_recipe(&recipe));
        fs::write(dir.join(RECORDS_FILE), &framed).unwrap();
    }

    #[test]
    fn loose_export_cannot_modify_a_sealed_destination_through_an_alias() {
        let tmp = TempDirGuard::create_unique("sealed-export").unwrap();
        let cache = tmp.path().join("Signed.app/Contents/Resources/ShaderCache");
        fs::create_dir_all(cache.join("pso")).unwrap();
        fs::write(cache.join(precompiled::INDEX), "signed").unwrap();
        fs::write(cache.join("pso/keep.mtl4a"), "leave intact").unwrap();
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&cache, &alias).unwrap();
        let src = tmp.path().join("recorded");
        write_sample_manifest(&src);
        for dst in [&cache, &alias.join("pso/new")] {
            let error =
                export_portable_pso_bundle(std::slice::from_ref(&src), None, dst).unwrap_err();
            assert!(error.to_string().contains("sealed shader bundle"));
            assert!(!dst.join("pso/pso_manifest").exists());
        }
        assert_eq!(ensure_zero_mtl4a_in_dir(&alias.join("pso")), 0);
        assert!(cache.join("pso/keep.mtl4a").is_file());
    }

    #[test]
    fn inspect_and_export_bundle_excludes_mtl4a_and_parses_runner_json() {
        let tmp = TempDirGuard::create_unique("pso_prewarm_unit").unwrap();
        let src_manifest = tmp.path().join("recorded");
        write_sample_manifest(&src_manifest);

        let fake_app = tmp.path().join("Sample.app");
        let fake_sc = fake_app.join("Contents/Resources/ShaderCache");
        fs::create_dir_all(fake_sc.join("pso/device-a")).unwrap();
        // Plant a stray host archive that export must strip.
        fs::write(fake_sc.join("pso/device-a/stray.mtl4a"), b"STRAY").unwrap();

        let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        opts.pso_manifest_dirs.push(src_manifest.clone());
        opts.inspect_only = true;
        opts.verify_blob_hashes = true;
        opts.export_bundle_dir = Some(fake_app.clone());

        let rep = run_pso_prewarm(&opts).unwrap();
        assert_eq!(rep.total_unique_recipes(), 1);
        assert_eq!(rep.manifest_summaries[0].missing_blobs, 0);
        assert_eq!(rep.manifest_summaries[0].corrupt_blobs, 0);
        let exp = rep.export_report.as_ref().unwrap();
        assert_eq!(exp.recipes_written, 1);
        assert_eq!(exp.blobs_copied, 2);
        assert!(fake_sc.join("pso/pso_manifest/records.p2m").is_file());
        assert!(!fake_sc.join("pso/device-a/stray.mtl4a").exists());

        let sample_json = r#"{
  "schema_version": 1,
  "command": "port-runner",
  "status": "ok",
  "exit_code": 0,
  "data": {
    "device_identity": "Apple M3 Ultra | Version 27.0",
    "was_cold_device": true,
    "manifests_processed": 1,
    "tier1_compiled": 10,
    "tier1_total": 10,
    "tier1_failed": 0,
    "tier1_cache_hits": 4,
    "tier1_new_compiles": 6,
    "tier1_stage_reuses": 11,
    "tier1_native_probes": 4,
    "tier1_native_probe_hits": 8,
    "pso_compiled": 12,
    "pso_total": 12,
    "pso_failed": 0,
    "pso_archive_hits": 2,
    "pso_memory_hits": 1,
    "pso_new_compiles": 9,
    "archive_written": "/tmp/a.mtl4a",
    "elapsed_ms": 1234,
    "verify": {
      "passed": true,
      "archives_loaded": 1,
      "indexed_keys": 12,
      "pso_total": 12,
      "pso_hits": 12,
      "pso_misses": 0,
      "archive_hits": 12,
      "memory_hits": 0,
      "compiles": 0,
      "elapsed_ms": 88
    }
  }
}"#;
        let parsed = parse_runner_prewarm_json(sample_json).expect("parse runner json");
        assert_eq!(parsed.device_identity, "Apple M3 Ultra | Version 27.0");
        assert_eq!(parsed.pso_new_compiles, 9);
        assert_eq!(parsed.tier1_new_compiles, 6);
        assert_eq!(parsed.tier1_stage_reuses, 11);
        assert_eq!(parsed.tier1_native_probes, 4);
        assert_eq!(parsed.tier1_native_probe_hits, 8);
        assert!(parsed.verify_ran);
        assert!(parsed.verify_passed);
        assert_eq!(parsed.verify_archive_hits, 12);
        assert_eq!(parsed.verify_compiles, 0);
    }

    #[test]
    fn linked_stage_work_is_separate_from_standalone_rows_and_optional_in_old_json() {
        let mut stats = parse_runner_prewarm_json(
            r#"{"device_identity":"test","tier1_total":0,"tier1_new_compiles":2}"#,
        )
        .unwrap();
        assert_eq!(stats.tier1_stage_reuses, 0);
        assert_eq!(stats.tier1_native_probes, 0);
        assert_eq!(stats.tier1_native_probe_hits, 0);
        stats.tier1_stage_reuses = 6;
        stats.tier1_native_probes = 3;
        stats.tier1_native_probe_hits = 5;
        let text = format_pso_prewarm_report(&PsoPrewarmReport {
            runner: Some(stats),
            ..Default::default()
        });
        assert!(text.contains("0/0 standalone requests ready"));
        assert!(text.contains("new_compiles=2, stage_reuses=6"));
        assert!(text.contains("probes=3, probe_hits=5"));
    }

    #[test]
    fn per_game_manifest_discovery_uses_sanitized_app_id() {
        let tmp = TempDirGuard::create_unique("pso_per_game_disc").unwrap();
        let pso_root = tmp.path().join("pso");
        let dir = per_game_manifest_dir(&pso_root, "Spider-Man 2");
        write_sample_manifest(&dir);
        let found = discover_per_game_pso_manifest(&pso_root, "Spider-Man 2").unwrap();
        assert_eq!(found, dir);
        assert!(discover_per_game_pso_manifest(&pso_root, "other-game").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn export_bundle_routes_tier1_aw2s_into_bundle_and_keeps_mtl4a_outside() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDirGuard::create_unique("pso_export_env").unwrap();
        let src_manifest = tmp.path().join("recorded");
        write_sample_manifest(&src_manifest);

        let fake_app = tmp.path().join("Sample.app");
        fs::create_dir_all(fake_app.join("Contents/Resources")).unwrap();
        let host_sc = tmp.path().join("host_sc");
        let host_pso = tmp.path().join("host_pso");
        fs::create_dir_all(&host_sc).unwrap();
        fs::create_dir_all(&host_pso).unwrap();

        let env_dump = tmp.path().join("runner_env.txt");
        let fake_runner = tmp.path().join("fake-port-runner.sh");
        let script = format!(
            "#!/bin/sh\n\
             printf 'SC=%s\\nFB=%s\\nPSO=%s\\n' \"$PORT_SHADER_CACHE\" \"$PORT_SHADER_CACHE_FALLBACK\" \"$PORT_PSO_CACHE\" > \"{}\"\n\
             mkdir -p \"$PORT_SHADER_CACHE/ir4.0.1-uuid-test/ab\"\n\
             printf 'AW2S' > \"$PORT_SHADER_CACHE/ir4.0.1-uuid-test/ab/abcdef.aw2s\"\n\
             mkdir -p \"$PORT_PSO_CACHE/dev\"\n\
             printf 'MTL4' > \"$PORT_PSO_CACHE/dev/test.mtl4a\"\n\
             printf '{{\"schema_version\":1,\"command\":\"port-runner\",\"status\":\"ok\",\"exit_code\":0,\"data\":{{\"device_identity\":\"TestGPU\",\"was_cold_device\":true,\"manifests_processed\":1,\"tier1_compiled\":1,\"tier1_total\":1,\"tier1_failed\":0,\"tier1_cache_hits\":0,\"tier1_new_compiles\":1,\"pso_compiled\":1,\"pso_total\":1,\"pso_failed\":0,\"pso_archive_hits\":0,\"pso_memory_hits\":0,\"pso_new_compiles\":1,\"archive_written\":null,\"elapsed_ms\":5}}}}'\n",
            env_dump.display()
        );
        fs::write(&fake_runner, script).unwrap();
        let mut perms = fs::metadata(&fake_runner).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_runner, perms).unwrap();

        let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        opts.pso_manifest_dirs.push(src_manifest);
        opts.shader_cache_dir = Some(host_sc.clone());
        opts.pso_cache_dir = Some(host_pso.clone());
        opts.export_bundle_dir = Some(fake_app.clone());
        opts.runner_override = Some(fake_runner);

        let rep = run_pso_prewarm(&opts).unwrap();
        assert_eq!(rep.runner_exit_code, 0);
        let bundle_sc = fake_app.join("Contents/Resources/ShaderCache");
        let dumped = fs::read_to_string(&env_dump).unwrap();
        assert!(dumped.contains(&format!("SC={}", bundle_sc.display())), "{dumped}");
        assert!(dumped.contains(&format!("FB={}", host_sc.display())), "{dumped}");
        assert!(dumped.contains(&format!("PSO={}", host_pso.display())), "{dumped}");

        // Portable `.aw2s` landed inside the bundle AND mirrored to explicit host `--shader-cache`.
        assert!(bundle_sc.join("ir4.0.1-uuid-test/ab/abcdef.aw2s").is_file());
        assert!(host_sc.join("ir4.0.1-uuid-test/ab/abcdef.aw2s").is_file());
        // Host `.mtl4a` stayed strictly outside `.app`.
        assert!(host_pso.join("dev/test.mtl4a").is_file());
        assert!(!bundle_sc.join("pso/dev/test.mtl4a").exists());
    }

    struct EnvGuard {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl EnvGuard {
        fn set(vars: &[(&'static str, Option<&Path>)]) -> Self {
            let mut saved = Vec::with_capacity(vars.len());
            for &(k, v) in vars {
                saved.push((k, std::env::var_os(k)));
                match v {
                    Some(p) => std::env::set_var(k, p),
                    None => std::env::remove_var(k),
                }
            }
            Self { saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in self.saved.drain(..) {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
        }
    }

    #[test]
    fn package_target_checks_manifest_and_explicit_build_override() {
        let _env = EnvGuard::set(&[("PORT_SHADER_TARGET", None)]);
        let mut game = GameManifest::default();
        check_package_target(&game, "ios-26.0").unwrap();
        game.knobs.insert("PORT_SHADER_TARGET".into(), "ios-26.0".into());
        check_package_target(&game, "ios-26.0").unwrap();
        assert!(check_package_target(&game, "ios-simulator-26.0").is_err());
        assert!(check_package_target(&game, "ios-27.0").is_err());
        let _override = EnvGuard::set(&[("PORT_SHADER_TARGET", Some(Path::new("macos-27.0")))]);
        check_package_target(&game, "macos-27.0").unwrap();
        assert!(check_package_target(&game, "ios-26.0").is_err());
    }

    #[test]
    fn offline_msl_stats_round_trip_without_changing_artifact_counts() {
        let stats = MslReuseStats {
            limit_bytes: 1024 * 1024,
            resident_bytes: 512,
            entries: 1,
            build_attempts: 2,
            build_failures: 1,
            reuses: 5,
            shared_failures: 0,
        };
        let plain = JsonObj::new().str("device_identity", "test").usize("tier1_new_compiles", 7);
        let payload = plain.val("msl_reuse", msl_reuse_json(stats)).build().to_json_compact();
        let parsed = parse_runner_prewarm_json(&payload).unwrap();
        assert_eq!(parsed.msl_reuse, Some(stats));
        assert!(msl_reuse_summary(stats).contains("2 (1 failed), 5 reuses"));
        for broken in [
            MslReuseStats { limit_bytes: 0, ..stats },
            MslReuseStats { resident_bytes: stats.limit_bytes + 1, ..stats },
            MslReuseStats { entries: 2, ..stats },
            MslReuseStats { build_failures: 3, ..stats },
        ] {
            let invalid = JsonObj::new()
                .str("device_identity", "test")
                .val("msl_reuse", msl_reuse_json(broken))
                .build()
                .to_json_compact();
            assert!(parse_runner_prewarm_json(&invalid).is_none());
        }
        assert!(parse_runner_prewarm_json(r#"{"device_identity":"test","msl_reuse":null}"#).is_none());
        assert_eq!(parsed.tier1_new_compiles, 7);
        assert!(parse_runner_prewarm_json(r#"{"device_identity":"test","msl_reuse":{}}"#).is_none());
        assert_eq!(parse_runner_prewarm_json(r#"{"device_identity":"test"}"#).unwrap().msl_reuse, None);
    }

    #[test]
    fn isolated_build_keeps_selection_and_tools_off_the_player() {
        let tmp = TempDirGuard::create_unique("policy-build").unwrap();
        let selection = tmp.path().join("recipe selection");
        let _env = EnvGuard::set(&[
            ("PORT_SHADER_TARGET", Some(Path::new("macos-27.0"))),
            ("PORT_SHADER_SELECTION", Some(&selection)),
            ("PORT_PREWARM_MSL_CACHE_MIB", Some(Path::new("8"))),
            ("PORT_SHADER_FINGERPRINT", Some(Path::new("stale"))),
            ("METAL_IRCONVERTER_DYLIB", Some(Path::new("host-converter"))),
            ("AW2_DXILCONV", Some(Path::new("host-reflection"))),
            ("PORT_SHADERD", Some(Path::new("host-worker"))),
        ]);
        let mut build = IsolatedBuild {
            home: tmp.path().to_owned(),
            policy: CompilerPolicy::PreferNative,
            msc: Some(ConverterTools {
                helper: "worker".into(),
                converter: "converter".into(),
                dxilconv: Some("reflection".into()),
            }),
            utility_export: None,
        };
        let env = |ns: Option<&str>, b: &IsolatedBuild| {
            b.runner(Path::new("runner"), ns)
                .get_envs()
                .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v?.to_str()?.to_owned())))
                .collect::<std::collections::HashMap<_, _>>()
        };
        let compile = env(None, &build);
        assert_eq!(compile["PORT_SHADER_COMPILER"], "prefer-native");
        assert_eq!(
            compile["PORT_SHADER_SELECTION"],
            selection.to_str().unwrap()
        );
        assert_eq!(compile["PORT_SHADER_TARGET"], "macos-27.0");
        assert_eq!(compile["PORT_SHADERD"], "worker");
        assert_eq!(compile["AW2_DXILCONV"], "reflection");
        assert!(!compile.contains_key("PORT_SHADER_FINGERPRINT"));
        let ns = "pf2-mixed-0123456789abcdef0123456789abcdef";
        let verify = env(Some(ns), &build);
        assert_eq!(verify["PORT_SHADER_BACKEND"], "cache-only");
        assert_eq!(verify["PORT_SHADER_FINGERPRINT"], ns);
        assert!(!verify.contains_key("PORT_SHADER_SELECTION"));
        assert!(!verify.contains_key("PORT_SHADER_TARGET"));
        build.policy = CompilerPolicy::Native;
        build.msc = None;
        let native = env(None, &build);
        assert_eq!(native["PORT_SHADER_COMPILER"], "native");
        assert_eq!(native["PORT_SHADER_BACKEND"], "inprocess");
        assert_eq!(native["PORT_PREWARM_MSL_CACHE_MIB"], "8");
        assert!(!compile.contains_key("PORT_PREWARM_MSL_CACHE_MIB"));
        assert!(!verify.contains_key("PORT_PREWARM_MSL_CACHE_MIB"));
        assert!(!env(Some("pf2-native-0123456789abcdef0123456789abcdef"), &build)
            .contains_key("PORT_PREWARM_MSL_CACHE_MIB"));
        for key in ["METAL_IRCONVERTER_DYLIB", "AW2_DXILCONV", "PORT_SHADERD"] {
            assert!(!native.contains_key(key));
            assert!(!verify.contains_key(key));
        }
    }

    #[cfg(unix)]
    #[test]
    fn port_shader_cache_env_resolves_manifests_and_export_fallback() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDirGuard::create_unique("pso_port_shader_cache_env").unwrap();
        let custom_sc = tmp.path().join("custom_cache");
        let custom_pso = custom_sc.join("pso");
        let per_game_pso = per_game_manifest_dir(&custom_pso, "demo-game");
        write_sample_manifest(&per_game_pso);
        let per_game_shader = per_game_shader_manifest_dir(&custom_sc, "demo-game");
        fs::create_dir_all(&per_game_shader).unwrap();
        fs::write(per_game_shader.join("records.aw2m"), b"").unwrap();

        let manifest_toml = tmp.path().join("game.toml");
        fs::write(&manifest_toml, "[app]\nid = \"demo-game\"\nname = \"Demo\"\nexe = \"Demo.exe\"\n")
            .unwrap();

        let _env = EnvGuard::set(&[
            ("PORT_SHADER_CACHE", Some(&custom_sc)),
            ("AW2_SHADER_CACHE", None),
            ("PORT_PSO_CACHE", None),
            ("AW2_PSO_CACHE", None),
            ("PORT_PSO_MANIFEST", None),
            ("AW2_PSO_MANIFEST", None),
        ]);

        assert_eq!(WinFs::default_shader_cache_dir(), custom_sc);
        assert_eq!(default_pso_cache_root(None), custom_pso);

        let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        opts.manifest_path = Some(manifest_toml.clone());
        let resolved = resolve_manifest_inputs(&opts).unwrap();
        assert_eq!(resolved.app_id.as_deref(), Some("demo-game"));
        assert_eq!(resolved.pso_dirs, vec![per_game_pso]);
        assert_eq!(resolved.shader_manifest_dir, Some(per_game_shader));

        // Verify `--export-bundle` also uses PORT_SHADER_CACHE as host fallback and default PSO root.
        let out_app = tmp.path().join("Out.app");
        fs::create_dir_all(out_app.join("Contents/Resources")).unwrap();
        let env_dump = tmp.path().join("env_dump.txt");
        let fake_runner = tmp.path().join("fake-runner.sh");
        let script = format!(
            "#!/bin/sh\n\
             printf 'SC=%s\\nFB=%s\\nPSO=%s\\n' \"$PORT_SHADER_CACHE\" \"$PORT_SHADER_CACHE_FALLBACK\" \"$PORT_PSO_CACHE\" > \"{}\"\n\
             printf '{{\"schema_version\":1,\"command\":\"port-runner\",\"status\":\"ok\",\"exit_code\":0,\"data\":{{\"device_identity\":\"TestGPU\",\"was_cold_device\":false,\"manifests_processed\":1,\"tier1_compiled\":0,\"tier1_total\":0,\"tier1_failed\":0,\"tier1_cache_hits\":1,\"tier1_new_compiles\":0,\"pso_compiled\":1,\"pso_total\":1,\"pso_failed\":0,\"pso_archive_hits\":1,\"pso_memory_hits\":0,\"pso_new_compiles\":0,\"archive_written\":null,\"elapsed_ms\":1}}}}'\n",
            env_dump.display()
        );
        fs::write(&fake_runner, script).unwrap();
        let mut perms = fs::metadata(&fake_runner).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_runner, perms).unwrap();

        opts.export_bundle_dir = Some(out_app.clone());
        opts.runner_override = Some(fake_runner);
        let rep = run_pso_prewarm(&opts).unwrap();
        assert_eq!(rep.runner_exit_code, 0);
        let dumped = fs::read_to_string(&env_dump).unwrap();
        assert!(
            dumped.contains(&format!("FB={}", custom_sc.display())),
            "expected PORT_SHADER_CACHE_FALLBACK={}: {dumped}",
            custom_sc.display()
        );
        assert!(
            dumped.contains(&format!("PSO={}", custom_pso.display())),
            "expected PORT_PSO_CACHE={}: {dumped}",
            custom_pso.display()
        );
    }

    #[cfg(unix)]
    #[test]
    fn app_bundle_input_passes_bundled_shader_cache_as_fallback() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDirGuard::create_unique("pso_app_bundle_fallback").unwrap();
        let input_app = tmp.path().join("Input.app");
        let bundle_res = input_app.join("Contents/Resources");
        let bundle_sc = bundle_res.join("ShaderCache");
        let bundle_pso_manifest = bundle_sc.join("pso/pso_manifest");
        fs::create_dir_all(&bundle_res).unwrap();
        fs::write(
            bundle_res.join("game.toml"),
            "[app]\nid = \"bundled-game\"\nname = \"Bundled\"\nexe = \"Bundled.exe\"\n",
        )
        .unwrap();
        write_sample_manifest(&bundle_pso_manifest);

        let host_sc = tmp.path().join("host_sc");
        let host_pso = tmp.path().join("host_pso");
        fs::create_dir_all(&host_sc).unwrap();
        fs::create_dir_all(&host_pso).unwrap();

        let env_dump = tmp.path().join("verify_env.txt");
        let fake_runner = tmp.path().join("fake-verify-runner.sh");
        let script = format!(
            "#!/bin/sh\n\
             printf 'SC=%s\\nFB=%s\\nPSO=%s\\nARGS=%s\\n' \"$PORT_SHADER_CACHE\" \"$PORT_SHADER_CACHE_FALLBACK\" \"$PORT_PSO_CACHE\" \"$*\" > \"{}\"\n\
             printf '{{\"schema_version\":1,\"command\":\"port-runner\",\"status\":\"ok\",\"exit_code\":0,\"data\":{{\"device_identity\":\"TestGPU\",\"was_cold_device\":false,\"manifests_processed\":1,\"tier1_compiled\":0,\"tier1_total\":0,\"tier1_failed\":0,\"tier1_cache_hits\":0,\"tier1_new_compiles\":0,\"pso_compiled\":0,\"pso_total\":0,\"pso_failed\":0,\"pso_archive_hits\":0,\"pso_memory_hits\":0,\"pso_new_compiles\":0,\"archive_written\":null,\"elapsed_ms\":1,\"verify\":{{\"passed\":true,\"archives_loaded\":1,\"indexed_keys\":1,\"pso_total\":1,\"pso_hits\":1,\"pso_misses\":0,\"archive_hits\":1,\"memory_hits\":0,\"compiles\":0,\"elapsed_ms\":1}}}}}}'\n",
            env_dump.display()
        );
        fs::write(&fake_runner, script).unwrap();
        let mut perms = fs::metadata(&fake_runner).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_runner, perms).unwrap();

        for verify_only in [true, false] {
            let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
            opts.game_dir = Some(input_app.clone());
            opts.shader_cache_dir = Some(host_sc.clone());
            opts.pso_cache_dir = Some(host_pso.clone());
            opts.verify_only = verify_only;
            opts.runner_override = Some(fake_runner.clone());

            let rep = run_pso_prewarm(&opts).unwrap();
            assert_eq!(rep.runner_exit_code, 0);
            let dumped = fs::read_to_string(&env_dump).unwrap();
            assert!(
                dumped.contains(&format!("FB={}", bundle_sc.display())),
                "verify_only={verify_only}: expected PORT_SHADER_CACHE_FALLBACK={}: {dumped}",
                bundle_sc.display()
            );
            assert!(
                dumped.contains(&format!("SC={}", host_sc.display())),
                "verify_only={verify_only}: expected PORT_SHADER_CACHE={}: {dumped}",
                host_sc.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn manifest_knobs_resolve_cache_roots_and_export_fallback() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDirGuard::create_unique("pso_manifest_knobs").unwrap();
        let knob_sc = tmp.path().join("knob_sc");
        let knob_pso = tmp.path().join("knob_pso");
        let per_game_pso = per_game_manifest_dir(&knob_pso, "knob-game");
        write_sample_manifest(&per_game_pso);
        let per_game_shader = per_game_shader_manifest_dir(&knob_sc, "knob-game");
        fs::create_dir_all(&per_game_shader).unwrap();
        fs::write(per_game_shader.join("records.aw2m"), b"").unwrap();

        let manifest_toml = tmp.path().join("game.toml");
        fs::write(
            &manifest_toml,
            format!(
                "[app]\nid = \"knob-game\"\nname = \"Knob\"\nexe = \"Knob.exe\"\n\n\
                 [knobs]\nPORT_SHADER_CACHE = \"{}\"\nPORT_PSO_CACHE = \"{}\"\n",
                knob_sc.display(),
                knob_pso.display()
            ),
        )
        .unwrap();

        let _env = EnvGuard::set(&[
            ("PORT_SHADER_CACHE", None),
            ("AW2_SHADER_CACHE", None),
            ("PORT_PSO_CACHE", None),
            ("AW2_PSO_CACHE", None),
            ("PORT_PSO_MANIFEST", None),
            ("AW2_PSO_MANIFEST", None),
            ("PORT_SHADER_MANIFEST", None),
            ("AW2_SHADER_MANIFEST", None),
        ]);

        let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        opts.manifest_path = Some(manifest_toml.clone());
        let resolved = resolve_manifest_inputs(&opts).unwrap();
        assert_eq!(resolved.shader_cache_root, knob_sc);
        assert_eq!(resolved.pso_cache_root, knob_pso);
        assert_eq!(resolved.pso_dirs, vec![per_game_pso]);
        assert_eq!(resolved.shader_manifest_dir, Some(per_game_shader));

        // `--export-bundle` must use the manifest's effective cache roots as host fallback / PSO root.
        let out_app = tmp.path().join("KnobOut.app");
        fs::create_dir_all(out_app.join("Contents/Resources")).unwrap();
        let env_dump = tmp.path().join("knob_env.txt");
        let fake_runner = tmp.path().join("fake-knob-runner.sh");
        let script = format!(
            "#!/bin/sh\n\
             printf 'SC=%s\\nFB=%s\\nPSO=%s\\n' \"$PORT_SHADER_CACHE\" \"$PORT_SHADER_CACHE_FALLBACK\" \"$PORT_PSO_CACHE\" > \"{}\"\n\
             printf '{{\"schema_version\":1,\"command\":\"port-runner\",\"status\":\"ok\",\"exit_code\":0,\"data\":{{\"device_identity\":\"TestGPU\",\"was_cold_device\":false,\"manifests_processed\":1,\"tier1_compiled\":0,\"tier1_total\":0,\"tier1_failed\":0,\"tier1_cache_hits\":1,\"tier1_new_compiles\":0,\"pso_compiled\":1,\"pso_total\":1,\"pso_failed\":0,\"pso_archive_hits\":1,\"pso_memory_hits\":0,\"pso_new_compiles\":0,\"archive_written\":null,\"elapsed_ms\":1}}}}'\n",
            env_dump.display()
        );
        fs::write(&fake_runner, script).unwrap();
        let mut perms = fs::metadata(&fake_runner).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_runner, perms).unwrap();

        opts.export_bundle_dir = Some(out_app);
        opts.runner_override = Some(fake_runner);
        let rep = run_pso_prewarm(&opts).unwrap();
        assert_eq!(rep.runner_exit_code, 0);
        let dumped = fs::read_to_string(&env_dump).unwrap();
        assert!(dumped.contains(&format!("FB={}", knob_sc.display())), "{dumped}");
        assert!(dumped.contains(&format!("PSO={}", knob_pso.display())), "{dumped}");

        // Explicit CLI override takes precedence over `game.toml [knobs]`.
        let cli_sc = tmp.path().join("cli_sc");
        let mut cli_opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        cli_opts.manifest_path = Some(manifest_toml);
        cli_opts.shader_cache_dir = Some(cli_sc.clone());
        let cli_resolved = resolve_manifest_inputs(&cli_opts).unwrap();
        assert_eq!(cli_resolved.shader_cache_root, cli_sc);
        assert_eq!(cli_resolved.pso_cache_root, knob_pso);
    }

    #[test]
    fn explicit_pso_manifest_knob_takes_precedence_over_per_game_default() {
        let tmp = TempDirGuard::create_unique("pso_manifest_knob_prec").unwrap();
        let pso_root = tmp.path().join("pso_root");
        let per_game_dir = per_game_manifest_dir(&pso_root, "override-game");
        let knob_manifest_dir = tmp.path().join("knob_override_manifest");
        let env_manifest_dir = tmp.path().join("env_override_manifest");
        write_sample_manifest(&per_game_dir);
        write_sample_manifest(&knob_manifest_dir);
        write_sample_manifest(&env_manifest_dir);

        let manifest_toml = tmp.path().join("game.toml");
        fs::write(
            &manifest_toml,
            format!(
                "[app]\nid = \"override-game\"\nname = \"Override\"\nexe = \"Override.exe\"\n\n\
                 [knobs]\nPORT_PSO_CACHE = \"{}\"\nPORT_PSO_MANIFEST = \"{}\"\n",
                pso_root.display(),
                knob_manifest_dir.display()
            ),
        )
        .unwrap();

        // 1. `game.toml [knobs].PORT_PSO_MANIFEST` must win over existing default per-game manifest.
        {
            let _env = EnvGuard::set(&[
                ("PORT_PSO_MANIFEST", None),
                ("AW2_PSO_MANIFEST", None),
                ("PORT_PSO_CACHE", None),
                ("AW2_PSO_CACHE", None),
            ]);
            let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
            opts.manifest_path = Some(manifest_toml.clone());
            let resolved = resolve_manifest_inputs(&opts).unwrap();
            assert_eq!(resolved.pso_dirs, vec![knob_manifest_dir.clone()]);
        }

        // 2. Shell env `PORT_PSO_MANIFEST` must win over both `game.toml [knobs]` and default per-game.
        {
            let _env = EnvGuard::set(&[
                ("PORT_PSO_MANIFEST", Some(&env_manifest_dir)),
                ("AW2_PSO_MANIFEST", None),
                ("PORT_PSO_CACHE", None),
                ("AW2_PSO_CACHE", None),
            ]);
            let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
            opts.manifest_path = Some(manifest_toml);
            let resolved = resolve_manifest_inputs(&opts).unwrap();
            assert_eq!(resolved.pso_dirs, vec![env_manifest_dir]);
        }
    }

    #[test]
    fn target_app_id_without_recordings_does_not_leak_other_games_manifests() {
        let tmp = TempDirGuard::create_unique("pso_scoped_no_leak").unwrap();
        let pso_root = tmp.path().join("pso_root");
        let other_game_dir = per_game_manifest_dir(&pso_root, "other-game");
        let legacy_shared_dir = pso_root.join("pso_manifest");
        write_sample_manifest(&other_game_dir);
        write_sample_manifest(&legacy_shared_dir);

        let manifest_toml = tmp.path().join("game.toml");
        fs::write(
            &manifest_toml,
            "[app]\nid = \"unrecorded-game\"\nname = \"Unrecorded\"\nexe = \"Unrecorded.exe\"\n",
        )
        .unwrap();

        let _env = EnvGuard::set(&[
            ("PORT_PSO_MANIFEST", None),
            ("AW2_PSO_MANIFEST", None),
            ("PORT_PSO_CACHE", None),
            ("AW2_PSO_CACHE", None),
        ]);

        // Targeted game without recordings must NOT fall back to unrelated games or legacy shared.
        let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        opts.manifest_path = Some(manifest_toml);
        opts.pso_cache_dir = Some(pso_root.clone());
        let resolved = resolve_manifest_inputs(&opts).unwrap();
        assert!(
            resolved.pso_dirs.is_empty(),
            "unrecorded target app must not pull in unrelated manifests: {:?}",
            resolved.pso_dirs
        );

        // Untargeted (global) invocation with no app_id still discovers available manifests.
        let mut global_opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        global_opts.pso_cache_dir = Some(pso_root);
        let global_resolved = resolve_manifest_inputs(&global_opts).unwrap();
        assert_eq!(global_resolved.pso_dirs.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn export_bundle_from_source_app_seeds_from_source_app_and_verifies_without_fallback() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDirGuard::create_unique("pso_export_from_app").unwrap();
        let src_app = tmp.path().join("Source.app");
        let src_res = src_app.join("Contents/Resources");
        let src_sc = src_res.join("ShaderCache");
        let src_pso_manifest = src_sc.join("pso/pso_manifest");
        fs::create_dir_all(&src_res).unwrap();
        fs::write(
            src_res.join("game.toml"),
            "[app]\nid = \"source-game\"\nname = \"Source\"\nexe = \"Source.exe\"\n",
        )
        .unwrap();
        write_sample_manifest(&src_pso_manifest);

        let dst_dir = tmp.path().join("DestExport");
        let host_pso = tmp.path().join("host_pso");
        fs::create_dir_all(&host_pso).unwrap();

        let env_log = tmp.path().join("calls.log");
        let fake_runner = tmp.path().join("fake-export-verify-runner.sh");
        let script = format!(
            "#!/bin/sh\n\
             printf 'ARGS=%s|SC=%s|FB=%s|PSO=%s\\n' \"$*\" \"$PORT_SHADER_CACHE\" \"$PORT_SHADER_CACHE_FALLBACK\" \"$PORT_PSO_CACHE\" >> \"{}\"\n\
             printf '{{\"schema_version\":1,\"command\":\"port-runner\",\"status\":\"ok\",\"exit_code\":0,\"data\":{{\"device_identity\":\"TestGPU\",\"was_cold_device\":false,\"manifests_processed\":1,\"tier1_compiled\":0,\"tier1_total\":0,\"tier1_failed\":0,\"tier1_cache_hits\":1,\"tier1_new_compiles\":0,\"pso_compiled\":1,\"pso_total\":1,\"pso_failed\":0,\"pso_archive_hits\":1,\"pso_memory_hits\":0,\"pso_new_compiles\":0,\"archive_written\":null,\"elapsed_ms\":1,\"verify\":{{\"passed\":true,\"archives_loaded\":1,\"indexed_keys\":1,\"pso_total\":1,\"pso_hits\":1,\"pso_misses\":0,\"archive_hits\":1,\"memory_hits\":0,\"compiles\":0,\"elapsed_ms\":1}}}}}}'\n",
            env_log.display()
        );
        fs::write(&fake_runner, script).unwrap();
        let mut perms = fs::metadata(&fake_runner).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_runner, perms).unwrap();

        let _env = EnvGuard::set(&[
            ("PORT_SHADER_CACHE", None),
            ("AW2_SHADER_CACHE", None),
            ("PORT_SHADER_CACHE_FALLBACK", None),
        ]);

        let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        opts.game_dir = Some(src_app);
        opts.export_bundle_dir = Some(dst_dir.clone());
        opts.pso_cache_dir = Some(host_pso.clone());
        opts.verify = true;
        opts.runner_override = Some(fake_runner);

        let rep = run_pso_prewarm(&opts).unwrap();
        assert_eq!(rep.runner_exit_code, 0);
        let log = fs::read_to_string(&env_log).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "expected separate prewarm + verify calls: {log}");
        // Pass 1 (prewarm): seeds PORT_SHADER_CACHE_FALLBACK from Source.app's ShaderCache.
        assert!(lines[0].contains("--prewarm-shaders"), "{}", lines[0]);
        assert!(lines[0].contains(&format!("SC={}", dst_dir.display())), "{}", lines[0]);
        assert!(lines[0].contains(&format!("FB={}", src_sc.display())), "{}", lines[0]);
        assert!(lines[0].contains(&format!("PSO={}", host_pso.display())), "{}", lines[0]);
        // Pass 2 (verify): sets PORT_SHADER_CACHE_FALLBACK=0 so DestExport is verified strictly
        // disk-only (disabling game.toml knobs, bundle paths, and ~/Library/Caches fallbacks).
        assert!(lines[1].contains("--verify-pso-cache"), "{}", lines[1]);
        assert!(lines[1].contains(&format!("SC={}", dst_dir.display())), "{}", lines[1]);
        assert!(
            lines[1].contains("FB=0|"),
            "expected PORT_SHADER_CACHE_FALLBACK=0 during strict verify: {}",
            lines[1]
        );
    }

    #[test]
    fn export_bundle_with_dropped_recipes_fails_verification() {
        let tmp = TempDirGuard::create_unique("pso_export_dropped_fail").unwrap();
        let src_manifest = tmp.path().join("partial");
        fs::create_dir_all(&src_manifest).unwrap();

        let rs = b"RTS0_PARTIAL";
        let cs_ok = b"DXBC_PARTIAL_OK";
        let rs_h = hash128(rs);
        let cs_ok_h = hash128(cs_ok);
        let cs_missing_h = hash128(b"DXBC_PARTIAL_MISSING");
        write_atomic_once(&blob_path(&src_manifest, rs_h), rs).unwrap();
        write_atomic_once(&blob_path(&src_manifest, cs_ok_h), cs_ok).unwrap();

        let good = PsoRecipe::Compute {
            rs_hash: rs_h,
            cs_hash: cs_ok_h,
            pin_tg: true,
            immut_opt: true,
        };
        let broken = PsoRecipe::Compute {
            rs_hash: rs_h,
            cs_hash: cs_missing_h,
            pin_tg: false,
            immut_opt: true,
        };
        let mut records = Vec::new();
        records.extend_from_slice(&encode_framed_payload(&encode_recipe(&good)));
        records.extend_from_slice(&encode_framed_payload(&encode_recipe(&broken)));
        fs::write(src_manifest.join(RECORDS_FILE), &records).unwrap();

        let dst_dir = tmp.path().join("ExportOut");
        let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        opts.pso_manifest_dirs.push(src_manifest);
        opts.export_bundle_dir = Some(dst_dir);
        opts.verify = true;
        // Even with a bogus runner path, export drops must reject before invoking port-runner.
        opts.runner_override = Some(tmp.path().join("must-not-run"));

        let rep = run_pso_prewarm(&opts).unwrap();
        let exp = rep.export_report.as_ref().expect("export report present");
        assert_eq!(exp.recipes_written, 1);
        assert_eq!(exp.recipes_skipped_missing_blobs, 1);
        assert!(
            rep.runner.is_none(),
            "incomplete export must not run misleading subset verification"
        );
        assert!(!rep.verification_passed());
        let (code, msg) = rep.exit_status(false);
        assert_eq!(code, exit_codes::VERIFICATION_FAILED);
        assert!(
            msg.as_deref().unwrap_or("").contains("dropped 1 recipe"),
            "unexpected error message: {msg:?}"
        );
    }

    #[test]
    fn export_bundle_propagates_tier1_manifest_export_failure() {
        let tmp = TempDirGuard::create_unique("pso_export_t1_fail").unwrap();
        let src_pso = tmp.path().join("src_pso");
        write_sample_manifest(&src_pso);

        let src_sm = tmp.path().join("src_sm");
        fs::create_dir_all(&src_sm).unwrap();
        fs::write(src_sm.join("records.aw2m"), b"").unwrap();

        // Plant a regular file at dst/manifest so Tier-1 manifest export cannot create the dir.
        let dst = tmp.path().join("dst_export");
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("manifest"), b"BLOCKING_FILE").unwrap();

        let err = export_portable_pso_bundle(&[src_pso.clone()], Some(&src_sm), &dst)
            .expect_err("Tier-1 manifest export failure must propagate");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("Tier-1 shader manifest"),
            "unexpected error: {msg}"
        );

        let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        opts.pso_manifest_dirs.push(src_pso.clone());
        opts.shader_manifest_dir = Some(src_sm);
        opts.export_bundle_dir = Some(dst);
        opts.inspect_only = true;
        assert!(
            run_pso_prewarm(&opts).is_err(),
            "run_pso_prewarm must fail when Tier-1 manifest export fails"
        );

        // Also verify a Tier-1 manifest referencing a missing DXIL blob fails bundle export
        // instead of silently dropping Tier-1 entries.
        let src_sm_missing = tmp.path().join("src_sm_missing");
        let w = dxil_metal::manifest::ManifestWriter::open(&src_sm_missing).unwrap();
        let req_dxil = b"DXBC_MISSING_T1_BLOB";
        let compile_opts = dxil_metal::compiler::CompileOptions::default();
        let req = dxil_metal::compiler::CompileRequest::new(req_dxil, None, &compile_opts);
        assert!(w.record(&req).unwrap());
        drop(w);
        let dxil_hex = format!("{:032x}", hash128(req_dxil));
        fs::remove_file(
            src_sm_missing
                .join("dxil")
                .join(&dxil_hex[..2])
                .join(format!("{dxil_hex}.dxil")),
        )
        .unwrap();

        let dst_ok = tmp.path().join("dst_export_clean");
        let err = export_portable_pso_bundle(&[src_pso.clone()], Some(&src_sm_missing), &dst_ok)
            .expect_err("missing Tier-1 DXIL blob must fail bundle export");
        assert!(
            format!("{err:#}").contains("missing or corrupt DXIL"),
            "unexpected error: {err:#}"
        );

        // Missing explicitly requested Tier-1 shader manifest must fail resolution, verify, and export.
        let nonexistent_sm = tmp.path().join("missing_shader_manifest");
        let err_exp = export_portable_pso_bundle(&[src_pso.clone()], Some(&nonexistent_sm), &dst_ok)
            .expect_err("missing explicit Tier-1 shader manifest must fail export");
        assert!(
            format!("{err_exp:#}").contains("Tier-1 shader manifest"),
            "unexpected error: {err_exp:#}"
        );
        let mut opts_missing = PsoPrewarmOptions::new(tmp.path().to_path_buf());
        opts_missing.pso_manifest_dirs.push(src_pso);
        opts_missing.shader_manifest_dir = Some(nonexistent_sm);
        opts_missing.verify_only = true;
        let err_res = resolve_manifest_inputs(&opts_missing)
            .expect_err("missing explicit --shader-manifest must fail input resolution");
        assert!(
            format!("{err_res:#}").contains("records.aw2m"),
            "unexpected error: {err_res:#}"
        );
    }

    #[test]
    fn exit_status_fails_on_tier1_or_pso_compile_failures() {
        let mut rep = PsoPrewarmReport::default();
        rep.runner = Some(RunnerPrewarmStats {
            tier1_total: 4,
            tier1_compiled: 4,
            pso_total: 4,
            pso_compiled: 4,
            ..Default::default()
        });
        assert!(rep.prewarm_succeeded());
        assert_eq!(rep.exit_status(false), (exit_codes::OK, None));

        // Even if the child runner exited 0 and `--verify` was not passed, non-zero compile
        // failure counters must produce a failing exit code and error message.
        rep.runner.as_mut().unwrap().tier1_failed = 2;
        assert!(!rep.prewarm_succeeded());
        let (code, msg) = rep.exit_status(false);
        assert_eq!(code, exit_codes::RUNTIME_ERROR);
        assert!(msg.as_deref().unwrap_or("").contains("2 Tier-1"));

        rep.runner.as_mut().unwrap().tier1_failed = 0;
        rep.runner.as_mut().unwrap().pso_failed = 3;
        let (code, msg) = rep.exit_status(false);
        assert_eq!(code, exit_codes::RUNTIME_ERROR);
        assert!(msg.as_deref().unwrap_or("").contains("3 PSO"));

        // Strict verification failures keep VERIFICATION_FAILED precedence.
        rep.runner.as_mut().unwrap().verify_ran = true;
        rep.runner.as_mut().unwrap().verify_passed = false;
        let (code, _) = rep.exit_status(false);
        assert_eq!(code, exit_codes::VERIFICATION_FAILED);
    }

    #[test]
    fn manifest_translator_home_knob_resolves_default_cache_and_manifests() {
        let tmp = TempDirGuard::create_unique("pso_manifest_translator_home").unwrap();

        for (knob_key, subdir) in [("TRANSLATOR_HOME", "t_home"), ("AW2_DRIVE_C", "drive_c")] {
            let root = tmp.path().join(subdir);
            let sc = root.join("ShaderCache");
            let pso = sc.join("pso");
            let per_game_pso = per_game_manifest_dir(&pso, "trans-game");
            write_sample_manifest(&per_game_pso);
            let per_game_shader = per_game_shader_manifest_dir(&sc, "trans-game");
            fs::create_dir_all(&per_game_shader).unwrap();
            fs::write(per_game_shader.join("records.aw2m"), b"").unwrap();

            let manifest_toml = tmp.path().join(format!("{subdir}_game.toml"));
            fs::write(
                &manifest_toml,
                format!(
                    "[app]\nid = \"trans-game\"\nname = \"Trans\"\nexe = \"Trans.exe\"\n\n\
                     [knobs]\n{knob_key} = \"{}\"\n",
                    root.display()
                ),
            )
            .unwrap();

            let _env = EnvGuard::set(&[
                ("TRANSLATOR_HOME", None),
                ("AW2_DRIVE_C", None),
                ("PORT_SHADER_CACHE", None),
                ("AW2_SHADER_CACHE", None),
                ("PORT_PSO_CACHE", None),
                ("AW2_PSO_CACHE", None),
                ("PORT_PSO_MANIFEST", None),
                ("AW2_PSO_MANIFEST", None),
                ("PORT_SHADER_MANIFEST", None),
                ("AW2_SHADER_MANIFEST", None),
            ]);

            let mut opts = PsoPrewarmOptions::new(tmp.path().to_path_buf());
            opts.manifest_path = Some(manifest_toml.clone());
            let resolved = resolve_manifest_inputs(&opts).unwrap();
            assert_eq!(resolved.shader_cache_root, sc, "knob={knob_key}");
            assert_eq!(resolved.pso_cache_root, pso, "knob={knob_key}");
            assert_eq!(resolved.pso_dirs, vec![per_game_pso], "knob={knob_key}");
            assert_eq!(
                resolved.shader_manifest_dir,
                Some(per_game_shader),
                "knob={knob_key}"
            );

            // Process env TRANSLATOR_HOME still overrides game.toml [knobs].
            let env_root = tmp.path().join(format!("{subdir}_env_override"));
            let _env2 = EnvGuard::set(&[("TRANSLATOR_HOME", Some(&env_root))]);
            let resolved_env = resolve_manifest_inputs(&opts).unwrap();
            assert_eq!(
                resolved_env.shader_cache_root,
                env_root.join("ShaderCache"),
                "env must override {knob_key}"
            );
            assert_eq!(
                resolved_env.pso_cache_root,
                env_root.join("ShaderCache/pso"),
                "env must override {knob_key}"
            );
            assert!(
                resolved_env.pso_dirs.is_empty(),
                "unpopulated env override root must not leak manifest root"
            );
        }
    }
}
