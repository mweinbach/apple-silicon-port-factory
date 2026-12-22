//! Build the portable shader payload from the selected game's recorded requests.
//! Only verified, deliberately targeted GPU archives can accompany the portable libraries.

mod metal_scripts;

use super::macos_bundle::{
    metal_irconverter_candidates, FrameworkDiscoveryEnv, NativePipelines, PrecompiledOptions,
};
use super::shader_kit::BuildTools;
use crate::bundle_common::TempDirGuard;
use crate::pso_prewarm::{
    check_package_target, default_pso_cache_root, discover_per_game_pso_manifest,
    checked_runner_prewarm_json, discover_per_game_shader_manifest, package_policy,
    package_profile, run_pso_prewarm_with_build, ConverterTools, IsolatedBuild, PsoPrewarmOptions,
    RunnerPrewarmStats,
};
use crate::vfs::WinFs;
use anyhow::{bail, ensure, Context, Result};
use dxil_metal::{
    dxbc::Container,
    manifest::Manifest,
    precompiled::{archive_name, legacy_path, namespace_policy, Bundle, RECIPES},
    pso_manifest::PortablePsoManifest,
    CompileOptions, CompilerPolicy,
};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) struct Baked {
    pub bundle: Bundle,
    pub profile: dxil_metal::native_dxil::Profile,
    pub shaders: usize,
    pub pipelines: usize,
}

/// Exercise the actual launcher after signing. Only its bundled libraries and recipes
/// should be available, with no development manifests or existing device archives.
pub(super) fn verify_launch(launcher: &Path, recipes: usize, has_archives: bool) -> Result<()> {
    let home = TempDirGuard::create_unique("port-precompiled-verify")?;
    let contents = launcher
        .parent()
        .and_then(Path::parent)
        .context("missing Contents")?;
    let bundle = Bundle::verify(&contents.join("Resources/ShaderCache"))?;
    let requests = bundle.standalone_requests();
    let run = |mode: &str| -> Result<RunnerPrewarmStats> {
        let mut cmd = Command::new(launcher);
        cmd.args([mode, "--json"])
            .env_clear()
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .env("PORT_LOG_DIR", home.path().join("logs"))
            .env("PORT_HEADLESS", "1");
        for name in ["MTL_DEBUG_LAYER", "PORT_PREWARM_SHADER_THREADS"] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        let out = cmd
            .output()
            .context("starting signed precompiled launcher")?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        ensure!(
            out.status.success(),
            "signed launcher {mode} failed ({}): {stdout}\n{stderr}",
            out.status
        );
        let stats = checked_runner_prewarm_json(&stdout, mode == "--verify-pso-cache")
            .context("missing signed launcher replay report")?;
        ensure!(
            stats.shader_namespace == bundle.namespace
                && stats.shader_compiler == bundle.policy().as_str()
                && stats.shader_backend == "cache-only",
            "signed launcher did not use the sealed cache-only namespace: {stats:?}"
        );
        Ok(stats)
    };
    // Portable builds specialize once on the target. A separate process must
    // then reload everything from disk with compilation forbidden. Apps with
    // offline GPU archives have to pass directly from the signed app.
    let builds = if has_archives {
        0
    } else {
        let warm = run("--prewarm-shaders")?;
        ensure!(
            warm.pso_total == recipes
                && warm.pso_compiled == recipes
                && warm.pso_failed == 0
                && warm.tier1_total == requests
                && warm.tier1_compiled == requests
                && warm.tier1_new_compiles == 0
                && warm.tier1_failed == 0
                && warm.utility_pipelines > 0,
            "incomplete signed app device prewarm: {warm:?}"
        );
        warm.pso_new_compiles
    };
    let stats = run("--verify-pso-cache")?;
    ensure!(
        recipes > 0
            && stats.utility_pipelines > 0
            && stats.verify_archive_hits > 0
            && stats.verify_ran
            && stats.verify_passed
            && stats.verify_pso_total == recipes
            && stats.verify_pso_hits == recipes
            && stats.verify_pso_misses == 0
            && stats.verify_compiles == 0
            && stats.verify_tier1_total == requests
            && stats.verify_tier1_hits == requests
            && stats.verify_tier1_misses == 0
            && stats.verify_tier1_compiles == 0,
        "signed app failed isolated pipeline replay: {stats:?}"
    );
    eprintln!("signed launcher verified {requests} standalone requests, {recipes} recipes and {} bundled utility variants with zero shader conversions ({} recipe archive hits, {builds} device builds during prewarm)",
        stats.utility_pipelines, stats.verify_archive_hits);
    Ok(())
}

fn tool(cmd: &mut Command) -> Result<String> {
    let output = cmd.output().with_context(|| format!("starting {cmd:?}"))?;
    ensure!(
        output.status.success(),
        "{cmd:?} failed ({}): {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Called only by the build runner during shader export. Use its actual
/// generated MSL and manifest-selected rounding mode, including the Metal 4.1 paths.
pub fn compile_utility_library(export: &Path, source: &str, rtz: bool) -> Result<()> {
    fs::create_dir_all(export)?;
    if CompilerPolicy::from_env()? == CompilerPolicy::Native {
        let mut target = dxil_metal::native::native_target()?;
        if target.platform != dxil_metal::precompiled::Platform::MacOS {
            // The host cannot create PSOs with an iOS library. Package the
            // runtime kernels for the destination alongside the game shaders.
            if rtz {
                target.msl.std_version = "metal4.1";
                target.msl.rtz_fp_conversion = true;
            }
            let bytes =
                dxil_metal::spirv_metal::compile_msl_to_metallib_for_target(source, target)?;
            fs::write(
                export.join(dxil_metal::precompiled::utility_library(rtz)),
                bytes,
            )?;
            return Ok(());
        }
    }
    fs::write(export.join("utilities.metal"), source)?;
    let m41_disabled = std::env::var("PORT_METAL41")
        .ok()
        .is_some_and(|v| {
            let t = v.trim();
            t.eq_ignore_ascii_case("0")
                || t.eq_ignore_ascii_case("false")
                || t.eq_ignore_ascii_case("no")
                || t.eq_ignore_ascii_case("off")
        });
    let std_flag = if !rtz && m41_disabled {
        "-std=metal4.0"
    } else {
        "-std=metal4.1"
    };
    let mut cmd = Command::new("xcrun");
    cmd.current_dir(export)
        .args(["--sdk", "macosx", "metal", std_flag, "-target"])
        .arg(format!(
            "air64-apple-macosx{}",
            dxil_metal::compiler::DEFAULT_MIN_MACOS
        ));
    if rtz {
        cmd.arg("-fmetal-rtz-fp-conversion");
    }
    tool(cmd.args([
        "utilities.metal",
        "-o",
        dxil_metal::precompiled::utility_library(rtz),
    ]))?;
    Ok(())
}

// Replay real descriptors separately. The script serializer uses a different
// capture configuration from the normal device archive writer.
fn compile_native(
    runner: &Path,
    resources: &Path,
    build: &IsolatedBuild,
    bundle: &Bundle,
    target: NativePipelines,
) -> Result<()> {
    let export = build.home.join("descriptors");
    fs::create_dir(&export)?;
    let export = export.canonicalize()?;
    let mut capture = build.command(runner);
    capture
        .env("PORT_SHADER_BACKEND", "cache-only")
        .env("PORT_SHADER_CACHE", "0")
        .env("PORT_SHADER_CACHE_FALLBACK", &bundle.root)
        .env("PORT_SHADER_FINGERPRINT", &bundle.namespace)
        .env("PORT_SHADER_MANIFEST", "0")
        .env("PORT_PSO_CACHE", build.home.join("capture-pso"))
        .env("PORT_METAL_PIPELINE_EXPORT", &export)
        .arg("--manifest")
        .arg(resources.join("game.toml"))
        .arg("--pso-manifest")
        .arg(bundle.root.join(RECIPES))
        .args(["--prewarm-shaders", "--json"]);
    let stats = checked_runner_prewarm_json(&tool(&mut capture)?, false)
        .context("missing descriptor capture report")?;
    ensure!(
        stats.shader_namespace == bundle.namespace
            && stats.shader_compiler == bundle.policy().as_str()
            && stats.shader_backend == "cache-only"
            && stats.utility_pipelines > 0
            && stats.pso_total == bundle.recipes
            && stats.pso_compiled == bundle.recipes
            && stats.pso_failed == 0
            && stats.tier1_new_compiles == 0,
        "incomplete descriptor capture: {stats:?}"
    );
    let target_args = match target {
        NativePipelines::Host => (
            "-arch",
            tool(Command::new("xcrun").args(["metal-arch", "--default"]))?,
        ),
        NativePipelines::Family => ("-gpu-family", format!("apple{}", bundle.gpu_family - 1000)),
    };
    let metal_tt = PathBuf::from(
        tool(Command::new("xcrun").args(["--sdk", "macosx", "-f", "metal-tt"]))?
            .trim()
            .to_owned(),
    );
    let metal_lipo = PathBuf::from(
        tool(Command::new("xcrun").args(["--sdk", "macosx", "-f", "metal-lipo"]))?
            .trim()
            .to_owned(),
    );
    let previous: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);
    let staged = metal_scripts::build_parts(&export, target, |job_id, script| {
        let tmp_archive = bundle.root.join(format!("part-job-{job_id}.mtl4a.tmp"));
        compile_part(
            &metal_tt,
            &metal_lipo,
            &export,
            script,
            &target_args,
            &tmp_archive,
        )?;
        let archs = tool(Command::new(&metal_lipo).arg(&tmp_archive).arg("-archs"))?;
        let mut slices: Vec<_> = archs.split_whitespace().map(str::to_owned).collect();
        slices.sort();
        {
            let mut prev = previous.lock().unwrap();
            ensure!(
                !slices.is_empty() && prev.as_ref().is_none_or(|v| v == &slices),
                "inconsistent Metal architectures across archive parts: {archs}"
            );
            *prev = Some(slices);
        }
        eprintln!(
            "offline Metal archive job {} ({} bytes) for {archs}",
            job_id + 1,
            fs::metadata(&tmp_archive)?.len()
        );
        Ok(())
    })?;
    for (part, job_id) in staged.into_iter().enumerate() {
        let tmp_archive = bundle.root.join(format!("part-job-{job_id}.mtl4a.tmp"));
        let archive = bundle.root.join(archive_name(part));
        fs::rename(&tmp_archive, &archive)?;
    }
    Ok(())
}

fn compile_part(
    metal_tt: &Path,
    metal_lipo: &Path,
    export: &Path,
    script: &Path,
    target: &(&str, String),
    archive: &Path,
) -> Result<()> {
    let tmp = TempDirGuard::create_unique("port-metal-tt")?;
    let output = tmp.path().join("native.metallib");
    tool(
        Command::new(metal_tt)
            .current_dir(export)
            .env("TMPDIR", tmp.path())
            .args(["-disable-disk-cache", "-target"])
            .arg(format!(
                "air64-apple-macosx{}",
                dxil_metal::compiler::DEFAULT_MIN_MACOS
            ))
            .arg(target.0)
            .arg(&target.1)
            .arg(script)
            .arg("-o")
            .arg(&output),
    )?;
    // Metal needs the universal container even for a single thin GPU object.
    tool(
        Command::new(metal_lipo)
            .args(["-create"])
            .arg(&output)
            .arg("-output")
            .arg(archive),
    )?;
    Ok(())
}

fn check_replay(stats: &RunnerPrewarmStats, requests: usize, recipes: usize) -> Result<()> {
    ensure!(
        recipes > 0
            && stats.tier1_total == requests && stats.tier1_compiled == requests
            && stats.pso_total == recipes && stats.pso_compiled == recipes
            && stats.tier1_failed == 0 && stats.pso_failed == 0
            && (requests == 0 || stats.tier1_new_compiles > 0)
            && stats.verify_ran && stats.verify_passed
            && stats.verify_tier1_total == requests && stats.verify_tier1_hits == requests
            && stats.verify_pso_total == recipes && stats.verify_pso_hits == recipes
            && stats.verify_tier1_misses == 0 && stats.verify_pso_misses == 0
            && stats.verify_compiles == 0 && stats.verify_tier1_compiles == 0,
        "incomplete precompiled export (expected {requests} shader requests and {recipes} recipes): {stats:?}"
    );
    Ok(())
}

/// Called in the isolated build runner so DXILConv uses exactly the same
/// policy and library as compilation. FXC reflection can need the signed DXIL
/// even on a Metal library hit. Native DXBC consumes its own reflection.
pub fn export_legacy_inputs(root: &Path) -> Result<()> {
    ensure!(
        CompilerPolicy::from_env()? != CompilerPolicy::Native,
        "strict native packages cannot export DXILConv reflection"
    );
    dxil_metal::precompiled::ensure_unsealed_destination(root)?;
    let pipelines = PortablePsoManifest::load(root.join(RECIPES)).map_err(anyhow::Error::msg)?;
    let mut seen = HashSet::new();
    let save = |bytes: Vec<u8>| -> Result<()> {
        if Container::parse(&bytes).is_ok_and(|c| c.is_sm4_bytecode()) {
            let file = legacy_path(root, &bytes);
            let dxil = dxil_metal::dxilconv::convert_signed(&bytes)
                .with_context(|| format!("preparing legacy reflection input {}", file.display()))?;
            fs::create_dir_all(root.join("fxc"))?;
            fs::write(file, dxil)?;
        }
        Ok(())
    };
    if root.join("manifest/records.aw2m").try_exists()? {
        let shaders = Manifest::load_strict(root.join("manifest"))?;
        for entry in &shaders.entries {
            if entry.kind == dxil_metal::manifest::ManifestKind::Direct3D && seen.insert(entry.dxil_hash) {
                save(shaders.input(entry)?)?;
            }
        }
    }
    for entry in &pipelines.entries {
        if !dxil_metal::precompiled::uses_dxbc_inputs(&entry.recipe) {
            continue;
        }
        for hash in entry.recipe.blob_hashes() {
            if seen.insert(hash) {
                save(pipelines.read_blob(hash).map_err(anyhow::Error::msg)?)?;
            }
        }
    }
    Ok(())
}

fn single_namespace(root: &Path, policy: CompilerPolicy) -> Result<String> {
    let mut found = None;
    for file in fs::read_dir(root)? {
        let file = file?;
        let name = file.file_name().to_string_lossy().into_owned();
        if (name.starts_with("ir") || name.starts_with("pf2-")) && file.file_type()?.is_dir() {
            ensure!(
                namespace_policy(&name) == Some(policy),
                "unexpected shader namespace {name:?} in {} export",
                policy.as_str()
            );
            ensure!(
                found.is_none(),
                "multiple shader namespaces in clean export"
            );
            found = Some(name);
        }
    }
    found.context("no compiled shader namespace in clean export")
}

pub(super) fn bake(
    tools: &BuildTools<'_>,
    runner: &Path,
    resources: &Path,
    app_id: Option<&str>,
    pso_override: Option<&Path>,
    options: &PrecompiledOptions,
) -> Result<Baked> {
    let manifest =
        port_manifest::GameManifest::parse(&fs::read_to_string(resources.join("game.toml"))?);
    let policy = package_policy(&manifest)?;
    let profile = package_profile(&manifest)?;
    check_package_target(
        &manifest,
        &format!("macos-{}", dxil_metal::compiler::DEFAULT_MIN_MACOS),
    )?;
    // With an explicit v2 recipe capture, only include standalone requests
    // explicitly supplied alongside it. A recipe-only build (e.g. SM1–3)
    // must never pick up a developer's unrelated host records.aw2m.
    let mut shader_src = options.shader_manifest.clone().or_else(|| {
        if pso_override.is_some() && policy != CompilerPolicy::Msc {
            return None;
        }
        discover_per_game_shader_manifest(&WinFs::default_shader_cache_dir(), app_id?)
    });
    let pso_src = pso_override
        .map(PathBuf::from)
        .or_else(|| discover_per_game_pso_manifest(&default_pso_cache_root(None), app_id?))
        .context("precompiled packaging needs recorded pipelines, pass --pso-manifest DIR")?;
    let work = TempDirGuard::create_unique("port-precompiled")?;
    let mut target = CompileOptions::default();
    if let Some(family) = options.gpu_family {
        ensure!(options.native.is_none() || family == target.min_gpu_family,
            "binary archive verification requires an exact-family Mac. Omit --native-pipelines to build portable AIR for {family:?}");
        target.min_gpu_family = family;
        if let Some(src) = &shader_src {
            let dst = work.path().join("target-requests");
            Manifest::load_strict(src)?.retarget(&dst, family)?;
            shader_src = Some(dst);
        }
    }
    let shaders = shader_src.as_ref().map(Manifest::load_strict).transpose()?;
    let entries = shaders.as_ref().map_or(&[][..], |s| &s.entries);
    let requests = entries.iter().map(|e| e.key).collect::<HashSet<_>>().len();
    if requests == 0 {
        eprintln!("packaging recorded pipelines only. Use --shader-manifest DIR to include standalone stages");
    }
    for entry in entries {
        if entry.kind != dxil_metal::manifest::ManifestKind::Direct3D {
            ensure!(policy != CompilerPolicy::Msc, "typed stage {:032x} requires PORT_SHADER_COMPILER=native or prefer-native", entry.key);
            continue;
        }
        ensure!(
            entry.options.min_macos == target.min_macos
                && entry.options.min_gpu_family == target.min_gpu_family,
            "shader {:032x} targets {:?} / {:?}, expected {:?} / {:?}. Recapture for this target",
            entry.key,
            entry.options.min_gpu_family,
            entry.options.min_macos,
            target.min_gpu_family,
            target.min_macos
        );
    }
    let source = PortablePsoManifest::load(&pso_src).map_err(anyhow::Error::msg)?;
    let summary = source.inspect(true);
    ensure!(
        summary.clean_tail
            && summary.unique_recipes > 0
            && summary.missing_blobs == 0
            && summary.corrupt_blobs == 0,
        "invalid or empty pipeline capture: {summary:?}"
    );

    let msc = if policy == CompilerPolicy::Native {
        None
    } else {
        let env = FrameworkDiscoveryEnv::from_process_env();
        let helper = tools.release_binary("dxil-metald")?;
        let converter = metal_irconverter_candidates(&env)
            .into_iter()
            .find(|p| p.is_file())
            .context(
                "install Metal Shader Converter on the build Mac or set METAL_IRCONVERTER_DYLIB",
            )?;
        let dxilconv = dxil_metal::dxilconv::library_path().map(Path::to_owned);
        if matches!(tools, BuildTools::Kit(_)) {
            ensure!(
                env.metal_irconverter_dylib
                    .as_ref()
                    .is_none_or(|p| p == &converter),
                "could not select the explicit METAL_IRCONVERTER_DYLIB"
            );
            ensure!(
                env.aw2_dxilconv
                    .as_ref()
                    .is_none_or(|p| Some(p) == dxilconv.as_ref()),
                "could not load the explicit AW2_DXILCONV"
            );
        }
        Some(ConverterTools {
            helper,
            converter,
            dxilconv,
        })
    };
    let build = IsolatedBuild {
        gpu_family: Some(target.min_gpu_family),
        home: work.path().to_owned(),
        policy,
        msc,
        // Descriptor capture already compiles the same library for metal-tt.
        utility_export: options
            .native
            .is_none()
            .then(|| work.path().join("descriptors")),
    };
    let root = resources.join("ShaderCache");
    ensure!(
        fs::read_dir(&root)?.next().is_none(),
        "precompiled export needs an empty staging directory"
    );
    let mut opts = PsoPrewarmOptions::new(tools.root().to_owned());
    opts.manifest_path = Some(resources.join("game.toml"));
    opts.runner_override = Some(runner.to_owned());
    opts.shader_manifest_dir = shader_src.filter(|_| requests > 0);
    opts.pso_manifest_dirs = vec![pso_src];
    opts.shader_cache_dir = Some(work.path().join("cache"));
    opts.pso_cache_dir = Some(work.path().join("pso"));
    opts.export_bundle_dir = Some(root.clone());
    opts.verify_blob_hashes = true;
    opts.verify = true;
    let report = run_pso_prewarm_with_build(&opts, Some(&build))?;
    let (code, error) = report.exit_status(true);
    if code != 0 {
        bail!(
            "precompiled shader build failed ({code}): {}",
            error.unwrap_or_default()
        );
    }
    let stats = report.runner.context("missing shader replay report")?;
    check_replay(&stats, requests, summary.unique_recipes)?;
    if let Some(reuse) = stats.msl_reuse {
        eprintln!("{}", crate::pso_prewarm::msl_reuse_summary(reuse));
    }
    let namespace = single_namespace(&root, policy)?;
    let backend = if build.msc.is_some() {
        "helper"
    } else {
        "inprocess"
    };
    ensure!(
        stats.shader_namespace == namespace
            && stats.shader_compiler == policy.as_str()
            && stats.shader_backend == backend,
        "expected {namespace} via {backend}, build runner reported {} ({}, {})",
        stats.shader_namespace,
        stats.shader_compiler,
        stats.shader_backend
    );
    let pipelines = PortablePsoManifest::load(root.join(RECIPES)).map_err(anyhow::Error::msg)?;
    ensure!(
        pipelines.content_digest() == source.content_digest(),
        "pipeline export changed the recipe set"
    );
    if policy == CompilerPolicy::Msc && requests != 0 {
        fs::remove_dir_all(root.join("manifest"))?;
    }
    let bundle = Bundle {
        namespace,
        root,
        gpu_family: target.min_gpu_family as u32,
        moltenvk: options.include_moltenvk,
        requests,
        recipes: summary.unique_recipes,
    };
    if let Some(native) = options.native {
        compile_native(runner, resources, &build, &bundle, native)?;
    }
    let export = build.home.join("descriptors");
    for rtz in [false, true] {
        let name = dxil_metal::precompiled::utility_library(rtz);
        if export.join(name).is_file() {
            fs::copy(export.join(name), bundle.root.join(name))?;
        }
    }
    ensure!(
        bundle.utility_path().is_some(),
        "missing exported Metal utility library"
    );
    let sealed = bundle.seal_for(
        dxil_metal::precompiled::Platform::MacOS,
        dxil_metal::compiler::DEFAULT_MIN_MACOS,
    )?;
    ensure!(
        !sealed.producers.contains_key("unrecorded"),
        "a new release must record the producer of every shader. Rebuild the compiler and capture"
    );
    let shaders = sealed.producers.values().sum();
    eprintln!("verified {requests} shader requests and {} pipeline recipes, {shaders} persisted Metal libraries by producer {:?} ({})",
        bundle.recipes, sealed.producers, bundle.namespace);
    Ok(Baked {
        bundle,
        profile,
        shaders,
        pipelines: stats.pso_compiled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_requires_nonempty_complete_independent_replay() {
        let ok = RunnerPrewarmStats {
            tier1_total: 3,
            tier1_compiled: 3,
            tier1_new_compiles: 2,
            pso_total: 2,
            pso_compiled: 2,
            verify_ran: true,
            verify_passed: true,
            verify_tier1_total: 3,
            verify_tier1_hits: 3,
            verify_pso_total: 2,
            verify_pso_hits: 2,
            ..Default::default()
        };
        check_replay(&ok, 3, 2).unwrap();
        let recipes_only = RunnerPrewarmStats {
            tier1_total: 0,
            tier1_compiled: 0,
            verify_tier1_total: 0,
            verify_tier1_hits: 0,
            ..ok.clone()
        };
        check_replay(&recipes_only, 0, 2).unwrap();
        assert!(check_replay(&recipes_only, 0, 3).is_err());
        assert!(check_replay(&ok, 0, 2).is_err());
        assert!(check_replay(&RunnerPrewarmStats::default(), 0, 0).is_err());
        assert!(check_replay(&ok, 4, 2).is_err());
        assert!(check_replay(&ok, 3, 3).is_err());
        for bad in [
            RunnerPrewarmStats {
                verify_ran: false,
                ..ok.clone()
            },
            RunnerPrewarmStats {
                verify_passed: false,
                ..ok.clone()
            },
            RunnerPrewarmStats {
                verify_tier1_hits: 2,
                ..ok.clone()
            },
            RunnerPrewarmStats {
                verify_pso_misses: 1,
                ..ok.clone()
            },
            RunnerPrewarmStats {
                verify_compiles: 1,
                ..ok.clone()
            },
            RunnerPrewarmStats {
                verify_tier1_compiles: 1,
                ..ok.clone()
            },
            RunnerPrewarmStats {
                tier1_failed: 1,
                ..ok.clone()
            },
            RunnerPrewarmStats {
                pso_failed: 1,
                ..ok.clone()
            },
        ] {
            assert!(check_replay(&bad, 3, 2).is_err());
        }
    }

    #[test]
    fn release_refuses_ambiguous_or_missing_namespaces() {
        let work = TempDirGuard::create_unique("shader-namespace-test").unwrap();
        let root = work.path();
        fs::create_dir(root.join("pso")).unwrap();
        assert!(single_namespace(root, CompilerPolicy::Msc).is_err());
        fs::create_dir(root.join("ir4-first")).unwrap();
        assert_eq!(
            single_namespace(root, CompilerPolicy::Msc).unwrap(),
            "ir4-first"
        );
        assert!(single_namespace(root, CompilerPolicy::Native).is_err());
        fs::create_dir(root.join("ir4-second")).unwrap();
        assert!(single_namespace(root, CompilerPolicy::Msc).is_err());
    }

    #[test]
    fn pf2_requires_one_complete_namespace_of_the_selected_policy() {
        for (kind, policy) in [
            ("native", CompilerPolicy::Native),
            ("mixed", CompilerPolicy::PreferNative),
        ] {
            let work = TempDirGuard::create_unique("shader-namespace-test").unwrap();
            let root = work.path();
            let first = format!("pf2-{kind}-{:032x}", 1);
            fs::create_dir(root.join(&first)).unwrap();
            assert_eq!(single_namespace(root, policy).unwrap(), first);
            assert!(single_namespace(root, CompilerPolicy::Msc).is_err());
            fs::create_dir(root.join(format!("pf2-{kind}-{:032x}", 2))).unwrap();
            assert!(single_namespace(root, policy).is_err());
        }
    }
}
