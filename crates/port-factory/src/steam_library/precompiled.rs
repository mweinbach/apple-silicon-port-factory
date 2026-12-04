//! Build the portable shader payload from the selected game's recorded requests.
//! Only verified, deliberately targeted GPU archives can accompany the portable libraries.

mod metal_scripts;

use super::macos_bundle::{
    metal_irconverter_candidates, FrameworkDiscoveryEnv, NativePipelines, PrecompiledOptions,
};
use crate::bundle_common::{build_release_binary, TempDirGuard};
use crate::pso_prewarm::{
    default_pso_cache_root, discover_per_game_pso_manifest, discover_per_game_shader_manifest,
    parse_runner_prewarm_json, run_pso_prewarm_with_build, IsolatedBuild, PsoPrewarmOptions,
    RunnerPrewarmStats,
};
use crate::vfs::WinFs;
use anyhow::{bail, ensure, Context, Result};
use dxil_metal::{
    dxbc::Container,
    manifest::Manifest,
    precompiled::{archive_name, legacy_path, Bundle, RECIPES},
    pso_manifest::PortablePsoManifest,
    CompileOptions,
};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) struct Baked {
    pub bundle: Bundle,
    pub shaders: usize,
    pub pipelines: usize,
}

/// Exercise the actual launcher after signing. Only its bundled libraries and recipes
/// should be available, with no development manifests or existing device archives.
pub(super) fn verify_launch(launcher: &Path, recipes: usize, native: bool) -> Result<()> {
    let home = TempDirGuard::create_unique("port-precompiled-verify")?;
    let run = |mode: &str| -> Result<RunnerPrewarmStats> {
        let out = Command::new(launcher)
            .args([mode, "--json"])
            .env_clear()
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .env("PORT_LOG_DIR", home.path().join("logs"))
            .env("PORT_HEADLESS", "1")
            .output()
            .context("starting signed precompiled launcher")?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        ensure!(
            out.status.success(),
            "signed launcher {mode} failed ({}): {stdout}\n{stderr}",
            out.status
        );
        parse_runner_prewarm_json(&stdout).context("missing signed launcher replay report")
    };
    // Portable builds specialize once on the target. A separate process must
    // then reload everything from disk with compilation forbidden. Native
    // builds have to pass the same test directly from the signed app.
    let builds = if native {
        0
    } else {
        let warm = run("--prewarm-shaders")?;
        ensure!(
            warm.pso_total == recipes
                && warm.pso_compiled == recipes
                && warm.pso_failed == 0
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
            && stats.verify_tier1_compiles == 0,
        "signed app failed isolated pipeline replay: {stats:?}"
    );
    eprintln!("signed launcher verified {recipes} recipes and {} bundled utility variants with zero shader conversions ({} recipe archive hits, {builds} device builds during prewarm)",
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
    fs::write(export.join("utilities.metal"), source)?;
    let mut cmd = Command::new("xcrun");
    cmd.current_dir(export)
        .args(["--sdk", "macosx", "metal", "-std=metal4.1", "-target"])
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
    let mut capture = Command::new(runner);
    capture
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", &build.home)
        .env("TMPDIR", &build.home)
        .env("PORT_LOG_DIR", build.home.join("logs"))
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
    if let Some(lib) = &build.dxilconv {
        capture.env("AW2_DXILCONV", lib);
    }
    if let Some(dev) = std::env::var_os("DEVELOPER_DIR") {
        capture.env("DEVELOPER_DIR", dev);
    }
    let stats = parse_runner_prewarm_json(&tool(&mut capture)?)
        .context("missing descriptor capture report")?;
    ensure!(
        stats.utility_pipelines > 0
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
    let mut previous = None;
    metal_scripts::build_parts(&export, target, |part, script| {
        let archive = bundle.root.join(archive_name(part));
        compile_part(&export, script, &target_args, &archive)?;
        let archs = tool(
            Command::new("xcrun")
                .arg("metal-lipo")
                .arg(&archive)
                .arg("-archs"),
        )?;
        let mut slices: Vec<_> = archs.split_whitespace().map(str::to_owned).collect();
        slices.sort();
        ensure!(
            !slices.is_empty() && previous.as_ref().is_none_or(|v| v == &slices),
            "inconsistent Metal architectures across archive parts: {archs}"
        );
        previous = Some(slices);
        eprintln!(
            "offline Metal archive {} ({} bytes) for {archs}",
            part + 1,
            fs::metadata(&archive)?.len()
        );
        Ok(())
    })
}

fn compile_part(
    export: &Path,
    script: &Path,
    target: &(&str, String),
    archive: &Path,
) -> Result<()> {
    let tmp = TempDirGuard::create_unique("port-metal-tt")?;
    let output = tmp.path().join("native.metallib");
    tool(
        Command::new("xcrun")
            .current_dir(export)
            .env("TMPDIR", tmp.path())
            .args([
                "--sdk",
                "macosx",
                "metal-tt",
                "-disable-disk-cache",
                "-target",
            ])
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
        Command::new("xcrun")
            .args(["metal-lipo", "-create"])
            .arg(&output)
            .arg("-output")
            .arg(archive),
    )?;
    Ok(())
}

fn check_replay(stats: &RunnerPrewarmStats, requests: usize, recipes: usize) -> Result<()> {
    ensure!(
        requests > 0 && recipes > 0
            && stats.tier1_total == requests && stats.tier1_compiled == requests
            && stats.pso_total == recipes && stats.pso_compiled == recipes
            && stats.tier1_failed == 0 && stats.pso_failed == 0
            && stats.tier1_new_compiles > 0
            && stats.verify_ran && stats.verify_passed
            && stats.verify_tier1_total == requests && stats.verify_tier1_hits == requests
            && stats.verify_pso_total == recipes && stats.verify_pso_hits == recipes
            && stats.verify_tier1_misses == 0 && stats.verify_pso_misses == 0
            && stats.verify_compiles == 0 && stats.verify_tier1_compiles == 0,
        "incomplete precompiled export (expected {requests} shader requests and {recipes} recipes): {stats:?}"
    );
    Ok(())
}

// FXC reflection and handle-kind analysis need the converted DXIL even when the
// Metal library is cached. Include one conversion per referenced legacy input.
fn save_legacy_inputs(
    root: &Path,
    shaders: &Manifest,
    pipelines: &PortablePsoManifest,
) -> Result<()> {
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
    for entry in &shaders.entries {
        if entry.kind == dxil_metal::manifest::ManifestKind::Direct3D && seen.insert(entry.dxil_hash) {
            save(shaders.dxil(entry)?)?;
        }
    }
    for entry in &pipelines.entries {
        for hash in entry.recipe.blob_hashes() {
            if seen.insert(hash) {
                save(pipelines.read_blob(hash).map_err(anyhow::Error::msg)?)?;
            }
        }
    }
    Ok(())
}

fn single_namespace(root: &Path) -> Result<String> {
    let mut found = None;
    for file in fs::read_dir(root)? {
        let file = file?;
        let name = file.file_name().to_string_lossy().into_owned();
        if name.starts_with("ir") && file.file_type()?.is_dir() {
            ensure!(
                found.is_none(),
                "multiple converter namespaces in clean export"
            );
            found = Some(name);
        }
    }
    found.context("no compiled shader namespace in clean export")
}

pub(super) fn bake(
    workspace: &Path,
    runner: &Path,
    resources: &Path,
    app_id: Option<&str>,
    pso_override: Option<&Path>,
    options: &PrecompiledOptions,
) -> Result<Baked> {
    let shader_src = options
        .shader_manifest
        .clone()
        .or_else(|| discover_per_game_shader_manifest(&WinFs::default_shader_cache_dir(), app_id?))
        .context("precompiled packaging needs a game capture, pass --shader-manifest DIR")?;
    let pso_src = pso_override
        .map(PathBuf::from)
        .or_else(|| discover_per_game_pso_manifest(&default_pso_cache_root(None), app_id?))
        .context("precompiled packaging needs recorded pipelines, pass --pso-manifest DIR")?;
    let shaders = Manifest::load_strict(&shader_src)?;
    let requests = shaders
        .entries
        .iter()
        .map(|e| e.key)
        .collect::<HashSet<_>>()
        .len();
    ensure!(
        requests > 0,
        "empty shader capture {}",
        shader_src.display()
    );
    let target = CompileOptions::default();
    for entry in &shaders.entries {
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

    let work = TempDirGuard::create_unique("port-precompiled")?;
    let env = FrameworkDiscoveryEnv::from_process_env();
    let build = IsolatedBuild {
        home: work.path().to_owned(),
        // Native capture already compiles the same library for metal-tt.
        utility_export: options
            .native
            .is_none()
            .then(|| work.path().join("descriptors")),
        helper: build_release_binary(workspace, "dxil-metald")?,
        converter: metal_irconverter_candidates(&env)
            .into_iter()
            .find(|p| p.is_file())
            .context(
                "install Metal Shader Converter on the build Mac or set METAL_IRCONVERTER_DYLIB",
            )?,
        dxilconv: dxil_metal::dxilconv::library_path().map(Path::to_owned),
    };
    let root = resources.join("ShaderCache");
    ensure!(
        fs::read_dir(&root)?.next().is_none(),
        "precompiled export needs an empty staging directory"
    );
    let mut opts = PsoPrewarmOptions::new(workspace.to_owned());
    opts.manifest_path = Some(resources.join("game.toml"));
    opts.runner_override = Some(runner.to_owned());
    opts.shader_manifest_dir = Some(shader_src);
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
    let pipelines = PortablePsoManifest::load(root.join(RECIPES)).map_err(anyhow::Error::msg)?;
    ensure!(
        pipelines.content_digest() == source.content_digest(),
        "pipeline export changed the recipe set"
    );
    save_legacy_inputs(
        &root,
        &Manifest::load_strict(root.join("manifest"))?,
        &pipelines,
    )?;
    fs::remove_dir_all(root.join("manifest"))?;
    let bundle = Bundle {
        namespace: single_namespace(&root)?,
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
    bundle.seal()?;
    eprintln!("verified {requests} shader requests and {} pipeline recipes, {} compiled Metal libraries ({})",
        bundle.recipes, stats.tier1_new_compiles, bundle.namespace);
    Ok(Baked {
        bundle,
        shaders: stats.tier1_new_compiles,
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
        assert!(single_namespace(root).is_err());
        fs::create_dir(root.join("ir4-first")).unwrap();
        assert_eq!(single_namespace(root).unwrap(), "ir4-first");
        fs::create_dir(root.join("ir4-second")).unwrap();
        assert!(single_namespace(root).is_err());
    }
}
