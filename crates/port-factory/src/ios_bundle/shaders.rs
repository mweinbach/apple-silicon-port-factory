//! Cross-compile original shader requests on the Mac. The host verifies
//! persistence without asking its Metal device to load destination AIR.

use super::{IosBundleOptions, IosTarget};
use crate::{
    bundle_common::{build_host_port_runner, copy_portable_shader_cache, TempDirGuard},
    pso_prewarm::{check_package_target, package_policy, parse_runner_prewarm_json, IsolatedBuild},
};
use anyhow::{ensure, Context, Result};
use dxil_metal::{
    hash::hash128,
    manifest::Manifest,
    precompiled::{self, os_version, Bundle, Platform, VerifiedBundle},
    CompileOptions, CompilerPolicy,
};
use port_manifest::GameManifest;
use std::{fs, path::Path};

impl IosTarget {
    pub(super) fn shader_platform(self) -> Platform {
        match self {
            Self::Device => Platform::Ios,
            Self::Simulator => Platform::IosSimulator,
        }
    }
}

pub(super) const PLIST_KEY: &str = "PortShaderNamespace";

pub(super) enum Input<'a> {
    Capture(&'a Path),
    Import(VerifiedBundle),
}

/// Resolve the input before touching any output. Only loose MSC builds use
/// the original embedded PE scan and optional cache copy.
pub(super) fn resolve<'a>(
    opts: &'a IosBundleOptions,
    manifest: &GameManifest,
) -> Result<Option<Input<'a>>> {
    let policy = package_policy(manifest)?;
    let platform = opts.target.shader_platform();
    let input = if let Some(src) = &opts.shader_manifest {
        ensure!(
            policy == CompilerPolicy::Native && opts.precompile_shaders
                && opts.bundle_shader_cache_from.is_none(),
            "iOS --shader-manifest requires PORT_SHADER_COMPILER=native. Omit --no-precompile-shaders and --bundle-shader-cache"
        );
        Input::Capture(src)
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
            "iOS native builds need --shader-manifest or a sealed target --bundle-shader-cache. Mixed MSC and native builds require macOS");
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

impl Input<'_> {
    pub(super) fn prepare(
        self,
        opts: &IosBundleOptions,
        game: &Path,
        root: &Path,
    ) -> Result<VerifiedBundle> {
        let (profile, source_index) = match self {
            Self::Capture(src) => (cross_compile(opts, src, game, root)?, None),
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

fn cross_compile(opts: &IosBundleOptions, src: &Path, game: &Path, root: &Path) -> Result<Bundle> {
    let platform = opts.target.shader_platform();
    let [major, minor, _] = os_version(&opts.deployment_target)?;
    let target = format!("{}-{major}.{minor}", platform.as_str());
    let capture = Manifest::load_strict(src)?;
    let defaults = CompileOptions::default();
    // The build Mac and the destination need not be the same GPU family.
    // Activation checks the chosen family on the actual device.
    let family = capture
        .entries
        .first()
        .context("empty iOS shader capture")?
        .options
        .min_gpu_family;
    for e in &capture.entries {
        // Keep the captured request ABI, including the historical min_macos
        // field in its key. PORT_SHADER_TARGET selects the actual AIR target.
        ensure!(
            e.options.min_gpu_family == family && e.options.min_macos == defaults.min_macos,
            "shader {:032x} has incompatible compile options. Recapture for this runtime",
            e.key
        );
        ensure!(
            e.options.stage_in_mode != dxil_metal::StageInMode::SeparateFunction
                && e.options.ray_tracing.is_none() && e.options.hit_group_type.is_none()
                && e.local_root_signature.is_none(),
            "iOS shader {:032x} requires linked functions. The iOS exporter only replays standalone requests", e.key
        );
    }
    let work = TempDirGuard::create_unique("port-ios-shaders")?;
    let manifest = work.path().join("manifest");
    let (requests, _) = Manifest::export_portable(&[src.to_owned()], &manifest)?;
    ensure!(requests > 0, "empty iOS shader capture {}", src.display());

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
        if namespace.is_none() {
            cmd.env("PORT_SHADER_TARGET", &target);
        }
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
        parse_runner_prewarm_json(&String::from_utf8_lossy(&output.stdout))
            .context("missing iOS shader replay report")
    };
    let warm = run(None)?;
    let ns = &warm.shader_namespace;
    ensure!(
        CompilerPolicy::from_namespace(ns) == Some(CompilerPolicy::Native)
            && warm.shader_compiler == "native"
            && warm.shader_backend == "inprocess"
            && warm.tier1_total == requests
            && warm.tier1_compiled == requests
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
            && check.verify_tier1_total == requests
            && check.verify_tier1_hits == requests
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
        gpu_family: family as u32,
        moltenvk: false,
        requests,
        recipes: 0,
    })
}
