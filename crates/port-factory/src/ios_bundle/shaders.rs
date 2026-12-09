//! Cross-compile original shader requests on the Mac. The host verifies
//! persistence without asking its Metal device to load destination AIR.

use super::{IosBundleOptions, IosTarget};
use crate::{
    bundle_common::{build_host_port_runner, copy_portable_shader_cache, TempDirGuard},
    pso_prewarm::{check_package_target, checked_runner_prewarm_json, package_policy, IsolatedBuild},
};
use anyhow::{bail, ensure, Context, Result};
use dxil_metal::{
    hash::hash128,
    manifest::{Manifest, ManifestKind, ManifestWriter},
    precompiled::{self, os_version, Bundle, Platform, VerifiedBundle},
    pso_manifest::{export_portable_manifests, PortablePsoManifest, PsoRecipe},
    CompileOptions, CompilerPolicy, GpuFamily, ShaderStage,
};
use port_manifest::GameManifest;
use std::{
    fs,
    path::{Path, PathBuf},
};

impl IosTarget {
    pub(super) fn shader_platform(self) -> Platform {
        match self {
            Self::Device => Platform::Ios,
            Self::Simulator => Platform::IosSimulator,
        }
    }
}

pub(super) const PLIST_KEY: &str = "PortShaderNamespace";

pub(super) enum Input {
    Capture,
    Import(VerifiedBundle),
}

/// Resolve the input before touching any output. Only loose MSC builds use
/// the original embedded PE scan and optional cache copy.
pub(super) fn resolve(opts: &IosBundleOptions, manifest: &GameManifest) -> Result<Option<Input>> {
    let policy = package_policy(manifest)?;
    let platform = opts.target.shader_platform();
    let input = if opts.shader_manifest.is_some() || opts.pso_manifest.is_some() {
        ensure!(
            policy == CompilerPolicy::Native && opts.precompile_shaders
                && opts.bundle_shader_cache_from.is_none(),
            "iOS shader or recipe capture requires PORT_SHADER_COMPILER=native. Omit --no-precompile-shaders and --bundle-shader-cache"
        );
        Input::Capture
    } else if let Some(src) = &opts.bundle_shader_cache_from {
        ensure!(src.is_dir(), "missing input shader cache {}", src.display());
        let Some(sealed) = precompiled::verify_ios_if_present(src, platform)? else {
            ensure!(policy == CompilerPolicy::Msc,
                "a loose shader cache cannot supply a native iOS profile. Pass the original --shader-manifest or a sealed iOS cache");
            return Ok(None);
        };
        ensure!(
            std::env::var_os("PORT_SHADER_COMPILER").is_none() || policy == sealed.bundle.policy(),
            "PORT_SHADER_COMPILER conflicts with imported shader inventory"
        );
        ensure!(
            os_version(&opts.deployment_target)? == os_version(&sealed.minimum_os)?,
            "imported shader deployment target differs. Rebuild from --shader-manifest"
        );
        Input::Import(sealed)
    } else {
        ensure!(policy == CompilerPolicy::Msc,
            "iOS native builds need --shader-manifest, --pso-manifest, or a sealed target --bundle-shader-cache. Mixed MSC and native builds require macOS");
        return Ok(None);
    };
    if let Some(value) = manifest.knobs.get("PORT_SHADER_COMPILER") {
        ensure!(
            value.parse::<CompilerPolicy>()? == CompilerPolicy::Native,
            "the iOS manifest must allow the sealed native shader policy at launch"
        );
    }
    let [major, minor, patch] = os_version(&opts.deployment_target)?;
    ensure!(patch == 0, "the iOS shader target must use major.minor");
    ensure!(
        major >= 26,
        "native Metal 4 libraries require --deployment-target 26.0 or newer"
    );
    check_package_target(manifest, &format!("{}-{major}.{minor}", platform.as_str()))?;
    Ok(Some(input))
}

impl Input {
    pub(super) fn prepare(
        self,
        opts: &IosBundleOptions,
        game: &Path,
        root: &Path,
    ) -> Result<VerifiedBundle> {
        let (profile, source_index) = match self {
            Self::Capture => (cross_compile(opts, game, root)?, None),
            Self::Import(sealed) => {
                // Rebind the copied libraries to the destination game.toml.
                let index = fs::read_to_string(sealed.bundle.root.join(precompiled::INDEX))?;
                ensure!(
                    hash128(index.as_bytes()) == sealed.inventory_hash,
                    "source iOS shader inventory changed during import"
                );
                copy_portable_shader_cache(&sealed.bundle.root, root)?;
                let utility = sealed
                    .bundle
                    .utility_path()
                    .context("missing utility library")?;
                fs::copy(&utility, root.join(utility.file_name().unwrap()))?;
                (
                    Bundle {
                        root: root.to_owned(),
                        ..sealed.bundle
                    },
                    Some(index),
                )
            }
        };
        let verified = profile.seal_for(opts.target.shader_platform(), &opts.deployment_target)?;
        if let Some(source) = source_index {
            // The copy helper can skip filesystem entries. Require every
            // source row, including its digest and actual producer, unchanged.
            let copied = fs::read_to_string(root.join(precompiled::INDEX))?;
            ensure!(
                source.lines().skip(1).eq(copied.lines().skip(1)),
                "iOS shader import differs from the verified source inventory"
            );
        }
        Ok(verified)
    }
}

fn export_standalone(src: &Path, dst: &Path) -> Result<(usize, Option<GpuFamily>)> {
    let capture = Manifest::load_strict(src)?;
    let defaults = CompileOptions::default();
    // Only Direct3D requests use the historical options and root signature.
    // Standalone typed stages derive their keys from their own input contract.
    let direct = capture
        .entries
        .iter()
        .filter(|e| e.kind == ManifestKind::Direct3D);
    let family = direct.clone().next().map(|e| e.options.min_gpu_family);
    for e in direct {
        // Keep the captured request ABI, including the historical min_macos
        // field in its key. PORT_SHADER_TARGET selects the actual AIR target.
        ensure!(
            Some(e.options.min_gpu_family) == family && e.options.min_macos == defaults.min_macos,
            "shader {:032x} has incompatible compile options. Recapture for this runtime",
            e.key
        );
        ensure!(
            e.options.stage_in_mode != dxil_metal::StageInMode::SeparateFunction
                && e.options.ray_tracing.is_none()
                && e.options.hit_group_type.is_none()
                && e.local_root_signature.is_none(),
            "iOS shader {:032x} requires linked Direct3D functions unavailable in this exporter",
            e.key
        );
    }
    if capture.entries.is_empty() {
        return Ok((0, family));
    }
    let (count, _) = Manifest::export_portable(&[src.to_owned()], dst)?;
    Ok((count, family))
}

/// Preserve the neutral recipes exactly for on-device draw validation. Feed
/// just their stage dependencies to the host compiler through its ordinary
/// request reader. This extra work list stays outside the signed app.
fn export_recipes(src: &Path, dst: &Path, stages: &ManifestWriter) -> Result<usize> {
    let original = PortablePsoManifest::load(src).map_err(anyhow::Error::msg)?;
    ensure!(
        original.clean_tail,
        "torn or corrupt iOS pipeline capture {}",
        src.display()
    );
    let report = export_portable_manifests(&[src.to_owned()], dst).map_err(anyhow::Error::msg)?;
    ensure!(
        report.recipes_written > 0
            && report.recipes_skipped_missing_blobs == 0
            && report.content_digest == original.content_digest(),
        "empty or incomplete iOS pipeline capture: {report:?}"
    );
    let recipes = PortablePsoManifest::load(dst).map_err(anyhow::Error::msg)?;
    for entry in &recipes.entries {
        let read = |hash| recipes.read_blob(hash).map_err(anyhow::Error::msg);
        match &entry.recipe {
            PsoRecipe::Sm13 { state } => {
                for (request, stage) in [(state.vs, ShaderStage::Vertex), (state.ps, ShaderStage::Fragment)] {
                    stages.record_sm13(&read(request.hash)?, stage, request.optimize)?;
                }
            }
            PsoRecipe::OpenGl { state } => {
                for stage in state.entries() {
                    stages.record_portable(&stage, &read(stage.dxil_hash)?)?;
                }
            }
            _ => bail!(
                "iOS recipe {:032x} requires pipeline replay unavailable on the build Mac for this target. Supply SM1–3 or OpenGL recipes",
                entry.key,
            ),
        }
    }
    Ok(report.recipes_written)
}

struct Capture {
    manifest: PathBuf,
    stages: usize,
    requests: usize,
    recipes: usize,
    family: Option<GpuFamily>,
}

fn capture(opts: &IosBundleOptions, root: &Path, work: &Path) -> Result<Capture> {
    let manifest = root.join("manifest");
    let (requests, family) = match &opts.shader_manifest {
        Some(src) => export_standalone(src, &manifest)?,
        None => (0, None),
    };
    if let Some(src) = &opts.pso_manifest {
        let private = work.join("stages");
        if requests > 0 {
            Manifest::export_portable(&[manifest], &private)?;
        }
        let writer = ManifestWriter::open(&private)?;
        let recipes = export_recipes(src, &root.join(precompiled::RECIPES), &writer)?;
        Ok(Capture {
            manifest: private,
            stages: writer.len(),
            requests,
            recipes,
            family,
        })
    } else {
        ensure!(
            requests > 0,
            "empty iOS shader capture. Supply standalone requests or checked recipes"
        );
        Ok(Capture {
            manifest,
            stages: requests,
            requests,
            recipes: 0,
            family,
        })
    }
}

fn cross_compile(opts: &IosBundleOptions, game: &Path, root: &Path) -> Result<Bundle> {
    let platform = opts.target.shader_platform();
    let [major, minor, _] = os_version(&opts.deployment_target)?;
    let target = format!("{}-{major}.{minor}", platform.as_str());
    let work = TempDirGuard::create_unique("port-ios-shaders")?;
    let Capture {
        manifest,
        stages,
        requests,
        recipes,
        family,
    } = capture(opts, root, work.path())?;

    let runner = build_host_port_runner(&opts.workspace_root)?;
    let build = IsolatedBuild {
        home: work.path().to_owned(),
        policy: CompilerPolicy::Native,
        msc: None,
        utility_export: Some(work.path().join("utilities")),
    };
    let run = |namespace: Option<&str>| {
        let mut cmd = build.runner(&runner, namespace);
        build.request_input(&mut cmd, &manifest, namespace.is_some());
        // Both passes check the same destination libraries. The Mac cannot
        // open an iPhoneOS or simulator library on its own Metal device.
        cmd.env("PORT_SHADER_TARGET", &target)
            .env("PORT_PRECOMPILED_IOS_STAGE_REPLAY", "1");
        let output = cmd
            .env("PORT_SHADER_CACHE", root)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_PSO_CACHE", work.path().join("host-pso"))
            .env("PORT_PSO_MANIFEST", "0")
            .arg("--manifest")
            .arg(game)
            .arg(if namespace.is_some() {
                "--verify-pso-cache"
            } else {
                "--prewarm-shaders"
            })
            .arg("--json")
            .output()
            .with_context(|| format!("starting host runner {}", runner.display()))?;
        ensure!(
            output.status.success(),
            "iOS shader replay for {target} failed ({}): {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        checked_runner_prewarm_json(&String::from_utf8_lossy(&output.stdout), namespace.is_some())
            .context("missing iOS shader replay report")
    };
    let warm = run(None)?;
    let ns = &warm.shader_namespace;
    ensure!(
        CompilerPolicy::from_namespace(ns) == Some(CompilerPolicy::Native)
            && warm.shader_compiler == "native"
            && warm.shader_backend == "inprocess"
            && warm.tier1_total == stages
            && warm.tier1_compiled == stages
            && warm.tier1_new_compiles > 0
            && warm.tier1_failed == 0
            && warm.pso_total == 0,
        "incomplete iOS shader export: {warm:?}"
    );
    let check = run(Some(ns))?;
    ensure!(
        check.shader_namespace == *ns
            && check.shader_compiler == "native"
            && check.shader_backend == "cache-only"
            && check.verify_ran
            && check.verify_passed
            && check.verify_pso_total == 0
            && check.verify_tier1_total == stages
            && check.verify_tier1_hits == stages
            && check.verify_tier1_misses == 0
            && check.verify_tier1_compiles == 0,
        "incomplete iOS cache-only verification: {check:?}"
    );
    for rtz in [false, true] {
        let name = precompiled::utility_library(rtz);
        let file = work.path().join("utilities").join(name);
        if file.is_file() {
            fs::copy(file, root.join(name))?;
        }
    }
    Ok(Bundle {
        root: root.to_owned(),
        namespace: warm.shader_namespace,
        // A pure SM1–3/GL build has no family-keyed request. Pinning the
        // build Mac's family would reject the same target AIR on a phone.
        gpu_family: family.map_or(0, |f| f as u32),
        moltenvk: false,
        requests,
        recipes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dxil_metal::pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, write_atomic_once, OpenGlRecipe,
        OpenGlStage,
    };

    #[test]
    fn mobile_work_list_keeps_recipe_only_stages_private() {
        let tmp = TempDirGuard::create_unique("mobile-inputs").unwrap();
        let dir = tmp.path();
        let recipes = dir.join("source");
        let source = "#version 430\nlayout(local_size_x=1) in;\nvoid main() {}\n";
        let hash = hash128(source.as_bytes());
        let blob = blob_path(&recipes, hash);
        write_atomic_once(&blob, source.as_bytes()).unwrap();
        let recipe = PsoRecipe::OpenGl {
            state: Box::new(OpenGlRecipe::Compute {
                compute: OpenGlStage {
                    source_hash: hash,
                    optimize: true,
                },
            }),
        };
        let records = encode_framed_payload(&encode_recipe(&recipe));
        fs::write(recipes.join("records.p2m"), &records).unwrap();
        fs::write(recipes.join("host.mtl4a"), b"host-only").unwrap();
        let mut opts = IosBundleOptions::new(dir.into(), dir.into(), dir.join("unused"));
        opts.pso_manifest = Some(recipes.clone());
        let root = dir.join("only");
        let list = capture(&opts, &root, &dir.join("work")).unwrap();
        assert_eq!((list.requests, list.recipes, list.stages), (0, 1, 1));
        assert_eq!(list.family, None);
        assert!(!root.join("manifest").exists());
        let copied = root.join(precompiled::RECIPES);
        assert!(!copied.join("host.mtl4a").exists());
        assert_eq!(fs::read(copied.join("records.p2m")).unwrap(), records);

        // The same independent stage is retained once. A different optimize
        // setting is a distinct request even when the two inputs share bytes.
        let standalone = dir.join("requests");
        let writer = ManifestWriter::open(&standalone).unwrap();
        for optimize in [true, false] {
            writer
                .record_opengl(source, ShaderStage::Compute, optimize)
                .unwrap();
        }
        opts.shader_manifest = Some(standalone);
        let both = capture(&opts, &dir.join("both"), &dir.join("more")).unwrap();
        assert_eq!((both.requests, both.recipes, both.stages), (2, 1, 2));
        assert_eq!(
            Manifest::load_strict(dir.join("both/manifest"))
                .unwrap()
                .entries
                .len(),
            2
        );

        fs::write(&blob, b"wrong").unwrap();
        assert!(capture(&opts, &dir.join("bad"), &dir.join("bad-work")).is_err());
        fs::write(&blob, source).unwrap();
        fs::write(recipes.join("records.p2m"), &records[..records.len() - 1]).unwrap();
        assert!(capture(&opts, &dir.join("torn"), &dir.join("torn-work")).is_err());
    }
}
