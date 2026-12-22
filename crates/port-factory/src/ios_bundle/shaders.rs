//! Cross-compile original shader requests on the Mac. The host verifies
//! persistence without asking its Metal device to load destination AIR.

use super::{IosBundleOptions, IosTarget};
use crate::{
    bundle_common::{copy_portable_shader_cache, TempDirGuard},
    pso_prewarm::{
        check_package_target, checked_runner_prewarm_json, package_policy, IsolatedBuild,
    },
};
use anyhow::{bail, ensure, Context, Result};
use dxil_metal::{
    hash::hash128,
    manifest::{Manifest, ManifestKind, ManifestWriter},
    precompiled::{self, os_version, Bundle, Platform, VerifiedBundle},
    pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, export_portable_manifests,
        write_atomic_once, PortablePsoManifest, PsoRecipe,
    },
    CompileOptions, CompilerPolicy, GpuFamily, ShaderStage,
};
use port_manifest::{knobs::resolve_all_for_manifest, GameManifest};
use std::{
    fs,
    path::{Path, PathBuf},
};

const SEALED_STATS: &str = "PORT_VULKAN_SEALED_STATS";

impl IosTarget {
    pub(super) fn shader_platform(self) -> Platform {
        match self {
            Self::Device => Platform::Ios,
            Self::Simulator => Platform::IosSimulator,
        }
    }
}

pub(super) const LOOSE_MSC: &str = "loose MSC outputs macosx27.0.0 AIR, not verified iOS AIR. Use the native default with ios-bundle --from-mac-capture DIR";
pub(super) const PLIST_KEY: &str = "PortShaderNamespace";

pub(super) enum Input {
    Capture,
    Import(VerifiedBundle),
}

/// Resolve before staging. A loose desktop library cannot prove iOS compatibility.
pub(super) fn resolve(opts: &IosBundleOptions, manifest: &GameManifest) -> Result<Option<Input>> {
    let policy = package_policy(manifest)?;
    let platform = opts.target.shader_platform();
    if opts.gpu_family.is_some()
        && opts.shader_manifest.is_none()
        && opts.pso_manifest.is_none()
        && opts.bundle_shader_cache_from.is_none()
    {
        bail!("--gpu-family requires sealed shaders. Use --from-mac-capture");
    }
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
            bail!("{LOOSE_MSC}");
        };
        ensure!(
            std::env::var_os("PORT_SHADER_COMPILER").is_none() || policy == sealed.bundle.policy(),
            "PORT_SHADER_COMPILER conflicts with imported shader inventory"
        );
        ensure!(
            os_version(&opts.deployment_target)? == os_version(&sealed.minimum_os)?,
            "imported shader deployment target differs. Rebuild from --shader-manifest"
        );
        ensure!(
            opts.gpu_family
                .is_none_or(|f| f as u32 == sealed.bundle.gpu_family),
            "--gpu-family differs from sealed cache. Rebuild from a Mac capture"
        );
        Input::Import(sealed)
    } else {
        ensure!(policy != CompilerPolicy::PreferNative,
            "Mixed builds require macOS. Use ios-bundle --from-mac-capture DIR with the native default");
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
        runner: Option<&Path>,
    ) -> Result<VerifiedBundle> {
        let (profile, source_index) = match self {
            Self::Capture => (
                cross_compile(opts, game, root, runner.context("missing host runner")?)?,
                None,
            ),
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
        #[cfg(target_os = "macos")]
        d3d12_metal::metal::pso_manifest::verify_mobile_stages(&verified.bundle)
            .map_err(anyhow::Error::msg)?;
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

// Keep D3D stage requests in the signed manifest so inventory verification
// binds each root, option set, stage and producer to the actual library.
// SM1-3 and GL have independent link checks and need only private work items.
fn export_recipes(
    src: &Path,
    dst: &Path,
    ray_dir: &Path,
    stages: &ManifestWriter,
    manifest: &Path,
    family: &mut Option<GpuFamily>,
    statistics: bool,
) -> Result<(usize, usize)> {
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
    // Re-encoding older graphics frames normalizes the ICB tag. Preserve
    // their original request identity when the source needs no deduplication.
    if original.entries.len() == report.recipes_written {
        fs::copy(src.join("records.p2m"), dst.join("records.p2m"))?;
    }
    let recipes = PortablePsoManifest::load(dst).map_err(anyhow::Error::msg)?;
    ensure!(
        recipes.clean_tail && recipes.content_digest() == original.content_digest(),
        "pipeline capture changed during export"
    );
    #[cfg(not(target_os = "macos"))]
    let _ = (manifest, family);
    #[cfg(target_os = "macos")]
    let mut retained = None;
    let mut ray_frames = Vec::new();
    let mut ray_recipes = 0usize;
    for entry in &recipes.entries {
        let read = |hash| recipes.read_blob(hash).map_err(anyhow::Error::msg);
        match &entry.recipe {
            PsoRecipe::Sm13 { state } => {
                for (request, stage) in [
                    (state.vs, ShaderStage::Vertex),
                    (state.ps, ShaderStage::Fragment),
                ] {
                    stages.record_sm13(&read(request.hash)?, stage, request.optimize)?;
                }
            }
            PsoRecipe::OpenGl { state } => {
                for stage in state.entries() {
                    stages.record_portable(&stage, &read(stage.dxil_hash)?)?;
                }
            }
            PsoRecipe::Vulkan { state } => {
                if state.needs_program_replay(statistics) {
                    for h in entry.recipe.blob_hashes() {
                        let bytes = read(h)?;
                        write_atomic_once(&blob_path(ray_dir, h), &bytes)
                            .map_err(anyhow::Error::msg)?;
                    }
                    ray_frames.extend_from_slice(&encode_framed_payload(&encode_recipe(
                        &entry.recipe,
                    )));
                    ray_recipes += 1;
                }
                for stage in state.entries() {
                    stages.record_portable(&stage, &read(stage.dxil_hash)?)?;
                }
            }
            PsoRecipe::Compute { .. }
            | PsoRecipe::Graphics { .. }
            | PsoRecipe::Mesh { .. }
            | PsoRecipe::Geometry { .. }
            | PsoRecipe::Tessellation { .. } => {
                #[cfg(target_os = "macos")]
                {
                    if retained.is_none() {
                        retained = Some(ManifestWriter::open(manifest)?);
                    }
                    let selected =
                        *family.get_or_insert_with(|| CompileOptions::default().min_gpu_family);
                    d3d12_metal::metal::pso_manifest::visit_mobile_stages(
                        &recipes,
                        &entry.recipe,
                        selected,
                        |req| {
                            stages.record(req).map_err(|e| e.to_string())?;
                            retained
                                .as_ref()
                                .unwrap()
                                .record(req)
                                .map_err(|e| e.to_string())?;
                            Ok(())
                        },
                    )
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("iOS pipeline {:032x}", entry.key))?;
                }
                #[cfg(not(target_os = "macos"))]
                bail!("Direct3D stage export requires macOS");
            }
            PsoRecipe::Raytracing { .. } => {
                #[cfg(target_os = "macos")]
                {
                    let selected =
                        *family.get_or_insert_with(|| CompileOptions::default().min_gpu_family);
                    d3d12_metal::metal::pso_manifest::visit_mobile_stages(
                        &recipes,
                        &entry.recipe,
                        selected,
                        |_| Ok(()),
                    )
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("iOS DXR pipeline {:032x}", entry.key))?;
                    for h in entry.recipe.blob_hashes() {
                        let bytes = read(h)?;
                        write_atomic_once(&blob_path(ray_dir, h), &bytes)
                            .map_err(anyhow::Error::msg)?;
                    }
                    ray_frames.extend_from_slice(&encode_framed_payload(&encode_recipe(
                        &entry.recipe,
                    )));
                    ray_recipes += 1;
                }
                #[cfg(not(target_os = "macos"))]
                bail!("Direct3D DXR stage export requires macOS");
            }
        }
    }
    if ray_recipes > 0 {
        fs::create_dir_all(ray_dir)?;
        fs::write(ray_dir.join("records.p2m"), &ray_frames)?;
    }
    Ok((report.recipes_written, ray_recipes))
}

struct Capture {
    manifest: PathBuf,
    ray_manifest: Option<PathBuf>,
    stages: usize,
    requests: usize,
    recipes: usize,
    ray_recipes: usize,
    family: Option<GpuFamily>,
}

pub(super) fn target_family(opts: &IosBundleOptions) -> Result<Option<GpuFamily>> {
    if let Some(f) = opts.gpu_family {
        return Ok(Some(f));
    }
    if let Some(dir) = &opts.bundle_shader_cache_from {
        return Ok(
            precompiled::verify_ios_if_present(dir, opts.target.shader_platform())?
                .and_then(|v| GpuFamily::apple_target(v.bundle.gpu_family)),
        );
    }
    if let Some(dir) = &opts.shader_manifest {
        if let Some(e) = Manifest::load_strict(dir)?
            .entries
            .iter()
            .find(|e| e.kind == ManifestKind::Direct3D)
        {
            return Ok(Some(e.options.min_gpu_family));
        }
    }
    if let Some(dir) = &opts.pso_manifest {
        if PortablePsoManifest::load(dir)
            .map_err(anyhow::Error::msg)?
            .entries
            .iter()
            .any(|e| precompiled::uses_dxbc_inputs(&e.recipe))
        {
            return Ok(Some(CompileOptions::default().min_gpu_family));
        }
    }
    Ok(None)
}

/// The value of [`SEALED_STATS`] that the bundled player will see.
fn sealed_statistics(game: &Path) -> Result<bool> {
    let manifest = GameManifest::load_file(game).map_err(anyhow::Error::msg)?;
    let knobs = resolve_all_for_manifest(Some(&manifest)).map_err(anyhow::Error::msg)?;
    Ok(knobs
        .iter()
        .find(|k| k.spec.name == SEALED_STATS)
        .is_some_and(|k| !matches!(k.value.trim(), "" | "0" | "false" | "no" | "off")))
}

fn capture(
    opts: &IosBundleOptions,
    root: &Path,
    work: &Path,
    statistics: bool,
) -> Result<Capture> {
    let manifest = root.join("manifest");
    super::capture::Sources {
        shaders: opts.shader_manifest.clone().into_iter().collect(),
        pipelines: opts.pso_manifest.clone().into_iter().collect(),
    }
    .inspect()?
    .require_supported()?;
    let mut family = opts.gpu_family;
    let mut requests = 0;
    if let Some(src) = &opts.shader_manifest {
        let original = Manifest::load_strict(src)?;
        if let Some(target) = family {
            requests = original.retarget(&manifest, target)?;
        } else {
            for e in original
                .entries
                .iter()
                .filter(|e| e.kind == ManifestKind::Direct3D)
            {
                ensure!(
                    *family.get_or_insert(e.options.min_gpu_family) == e.options.min_gpu_family,
                    "mixed capture families. Select --gpu-family apple7|apple8|apple9"
                );
            }
            if !original.entries.is_empty() {
                requests = Manifest::export_portable(&[src.to_owned()], &manifest)?.0;
            }
        }
    }
    if let Some(src) = &opts.pso_manifest {
        let private = work.join("stages");
        if requests > 0 {
            Manifest::export_portable(std::slice::from_ref(&manifest), &private)?;
        }
        let writer = ManifestWriter::open(&private)?;
        let ray_dir = work.join("ray-pso");
        let (recipes, ray_recipes) = export_recipes(
            src,
            &root.join(precompiled::RECIPES),
            &ray_dir,
            &writer,
            &manifest,
            &mut family,
            statistics,
        )?;
        if manifest.is_dir() {
            requests = Manifest::load_strict(&manifest)?.entries.len();
        }
        Ok(Capture {
            manifest: private,
            ray_manifest: (ray_recipes > 0).then_some(ray_dir),
            stages: writer.len(),
            requests,
            recipes,
            ray_recipes,
            family,
        })
    } else {
        ensure!(
            requests > 0,
            "empty iOS shader capture. Supply standalone requests or checked recipes"
        );
        Ok(Capture {
            manifest,
            ray_manifest: None,
            stages: requests,
            requests,
            recipes: 0,
            ray_recipes: 0,
            family,
        })
    }
}

fn cross_compile(
    opts: &IosBundleOptions,
    game: &Path,
    root: &Path,
    runner: &Path,
) -> Result<Bundle> {
    let platform = opts.target.shader_platform();
    let [major, minor, _] = os_version(&opts.deployment_target)?;
    let target = format!("{}-{major}.{minor}", platform.as_str());
    let work = TempDirGuard::create_unique("port-ios-shaders")?;
    let statistics = sealed_statistics(game)?;
    let Capture {
        manifest,
        ray_manifest,
        stages,
        requests,
        recipes,
        ray_recipes,
        family,
    } = capture(opts, root, work.path(), statistics)?;

    let build = IsolatedBuild {
        gpu_family: family,
        home: work.path().to_owned(),
        policy: CompilerPolicy::Native,
        msc: None,
        utility_export: Some(work.path().join("utilities")),
    };
    let run = |namespace: Option<&str>| {
        let mut cmd = build.runner(runner, namespace);
        if stages > 0 {
            build.request_input(&mut cmd, &manifest, namespace.is_some());
        } else {
            cmd.env("PORT_SHADER_MANIFEST", "0")
                .env("PORT_SHADER_MANIFEST_FALLBACK", "0");
        }
        // Both passes check the same destination libraries. The Mac cannot
        // open an iPhoneOS or simulator library on its own Metal device.
        cmd.env(SEALED_STATS, if statistics { "1" } else { "0" })
            .env("PORT_SHADER_TARGET", &target)
            .env("PORT_PRECOMPILED_IOS_STAGE_REPLAY", "1")
            .env("PORT_SHADER_CACHE", root)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_PSO_CACHE", work.path().join("host-pso"));
        if let Some(ref rdir) = ray_manifest {
            cmd.env("PORT_PSO_MANIFEST", rdir);
        } else {
            cmd.env("PORT_PSO_MANIFEST", "0");
        }
        let output = cmd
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
        checked_runner_prewarm_json(
            &String::from_utf8_lossy(&output.stdout),
            namespace.is_some(),
        )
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
            && (warm.tier1_new_compiles > 0 || ray_recipes > 0)
            && warm.tier1_failed == 0
            && warm.pso_total == ray_recipes
            && warm.pso_compiled == ray_recipes
            && warm.pso_failed == 0,
        "incomplete iOS shader export: {warm:?}"
    );
    let check = run(Some(ns))?;
    ensure!(
        check.shader_namespace == *ns
            && check.shader_compiler == "native"
            && check.shader_backend == "cache-only"
            && check.verify_ran
            && check.verify_passed
            && check.verify_pso_total == ray_recipes
            && check.verify_pso_hits == ray_recipes
            && check.verify_pso_misses == 0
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
    fn native_capture_and_shaderless_packages_need_no_reference_tools() -> Result<()> {
        let tmp = TempDirGuard::create_unique("mobile-policy")?;
        let mut opts = IosBundleOptions::new(PathBuf::new(), PathBuf::new(), PathBuf::new());
        let mut manifest = GameManifest::default();
        assert_eq!(package_policy(&manifest)?, CompilerPolicy::Native);
        assert!(resolve(&opts, &manifest)?.is_none());
        opts.precompile_shaders = false;
        assert!(resolve(&opts, &manifest)?.is_none());
        opts.precompile_shaders = true;
        opts.shader_manifest = Some(tmp.path().to_owned());
        assert!(matches!(resolve(&opts, &manifest)?, Some(Input::Capture)));
        opts.shader_manifest = None;
        opts.bundle_shader_cache_from = Some(tmp.path().to_owned());
        assert!(resolve(&opts, &manifest).err().unwrap().to_string().contains("loose shader cache"));
        manifest.knobs.insert("PORT_SHADER_COMPILER".into(), "msc".into());
        assert_eq!(resolve(&opts, &manifest).err().unwrap().to_string(), LOOSE_MSC);
        Ok(())
    }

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
        let list = capture(&opts, &root, &dir.join("work"), false).unwrap();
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
        let both = capture(&opts, &dir.join("both"), &dir.join("more"), false).unwrap();
        assert_eq!((both.requests, both.recipes, both.stages), (2, 1, 2));
        assert_eq!(
            Manifest::load_strict(dir.join("both/manifest"))
                .unwrap()
                .entries
                .len(),
            2
        );

        fs::write(&blob, b"wrong").unwrap();
        assert!(capture(&opts, &dir.join("bad"), &dir.join("bad-work"), false).is_err());
        fs::write(&blob, source).unwrap();
        fs::write(recipes.join("records.p2m"), &records[..records.len() - 1]).unwrap();
        assert!(capture(&opts, &dir.join("torn"), &dir.join("torn-work"), false).is_err());
    }

    #[test]
    fn mobile_work_list_handles_vulkan_recipes_without_moltenvk() {
        use dxil_metal::pso_manifest::{VulkanRecipe, VulkanStageRef};
        let tmp = TempDirGuard::create_unique("mobile-vk-inputs").unwrap();
        let dir = tmp.path();
        let recipes = dir.join("source");
        let spirv = dxil_metal::spirv_metal::sample_vulkan_compute_spirv();
        let hash = hash128(&spirv);
        write_atomic_once(&blob_path(&recipes, hash), &spirv).unwrap();
        let recipe = PsoRecipe::Vulkan {
            state: Box::new(VulkanRecipe::Compute {
                compute: VulkanStageRef {
                    spirv_hash: hash,
                    entry: "main".into(),
                    specialization: vec![],
                    optimize: true,
                    flip_y: false,
                    point_size: false,
                },
            }),
        };
        let records = encode_framed_payload(&encode_recipe(&recipe));
        fs::write(recipes.join("records.p2m"), &records).unwrap();
        let mut opts = IosBundleOptions::new(dir.into(), dir.into(), dir.join("unused"));
        opts.pso_manifest = Some(recipes);
        assert!(opts.moltenvk.is_none());
        let root = dir.join("only");
        let list = capture(&opts, &root, &dir.join("work"), false).unwrap();
        assert_eq!((list.requests, list.recipes, list.stages), (0, 1, 1));
        assert_eq!(list.family, None);
        assert!(!root.join("manifest").exists());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod mobile_tests {
    use super::*;
    use dxil_metal::{
        pso_manifest::{
            blob_path, encode_framed_payload, encode_recipe, write_atomic_once, PortableBlendDesc,
            RayStateRecipe,
        },
        CompileRequest, RootSignature, RootSignatureDesc,
    };

    fn inputs(dir: &Path) -> IosBundleOptions {
        let src = dir.join("source");
        let blob = |b: &[u8]| {
            let h = hash128(b);
            write_atomic_once(&blob_path(&src, h), b).unwrap();
            h
        };
        let cs = include_bytes!("../../../dxil-metal/tests/fixtures/dispatch_axis.cs.dxil");
        let vs = include_bytes!("../../../d3d12-metal/tests/fixtures/rov.vs.dxil");
        let ps = include_bytes!("../../../d3d12-metal/tests/fixtures/rov_plain.ps.dxil");
        let mut blend = PortableBlendDesc::default();
        blend.render_target[0].render_target_write_mask = 15;
        let root = RootSignatureDesc::covering_dxil(cs).unwrap();
        let rs_hash = blob(&root.to_rts0());
        let recipes = [
            PsoRecipe::Compute {
                rs_hash,
                cs_hash: blob(cs),
                pin_tg: false,
                immut_opt: false,
            },
            PsoRecipe::Graphics {
                rs_hash,
                vs_hash: blob(vs),
                ps_hash: Some(blob(ps)),
                blend,
                sample_mask: u32::MAX,
                input_layout: vec![],
                strip_cut: 0,
                topology_type: 3,
                rtv_formats: vec![28],
                dsv_format: 0,
                sample_count: 1,
                lazy_icb: false,
                with_icb: false,
                immut_opt: false,
                pso_opt_v2: false,
            },
        ];
        let records: Vec<u8> = recipes
            .iter()
            .flat_map(|r| encode_framed_payload(&encode_recipe(r)))
            .collect();
        fs::write(src.join("records.p2m"), records).unwrap();
        let mut opts = IosBundleOptions::new(dir.into(), dir.into(), dir.join("unused"));
        opts.pso_manifest = Some(src);
        opts.gpu_family = Some(GpuFamily::Apple7);
        opts
    }

    #[test]
    fn mesh_group_uses_original_root_and_pixel_contract() -> Result<()> {
        let t = TempDirGuard::create_unique("mobile-mesh")?;
        let opts = inputs(t.path());
        let src = opts.pso_manifest.as_ref().unwrap();
        let blob = |bytes: &[u8]| {
            let key = hash128(bytes);
            write_atomic_once(&blob_path(src, key), bytes).unwrap();
            key
        };
        let mesh = include_bytes!("../../../d3d12-metal/tests/fixtures/mesh.ms.dxil");
        let root = RootSignatureDesc::from_blob(mesh)?;
        let mut blend = PortableBlendDesc::default();
        blend.render_target[0].render_target_write_mask = 15;
        let recipe = PsoRecipe::Mesh {
            rs_hash: blob(&root.to_rts0()),
            as_hash: Some(blob(include_bytes!(
                "../../../d3d12-metal/tests/fixtures/mesh.as.dxil"
            ))),
            ms_hash: blob(mesh),
            ps_hash: Some(blob(include_bytes!(
                "../../../d3d12-metal/tests/fixtures/mesh.ps.dxil"
            ))),
            blend,
            sample_mask: u32::MAX,
            rtv_formats: vec![28],
            dsv_format: 0,
            sample_count: 1,
            with_icb: false,
            immut_opt: false,
            pso_opt_v2: false,
        };
        fs::write(
            src.join("records.p2m"),
            encode_framed_payload(&encode_recipe(&recipe)),
        )?;
        let list = capture(&opts, &t.path().join("out"), &t.path().join("work"), false)?;
        let stages = Manifest::load_strict(&list.manifest)?;
        assert_eq!(stages.entries.len(), 3);
        assert!(stages
            .entries
            .iter()
            .all(|e| e.root_signature == Some(root.canonical_hash())
                && e.options.min_gpu_family == GpuFamily::Apple7));
        Ok(())
    }

    #[test]
    fn mobile_native_stage_keys_and_recipes() -> Result<()> {
        let t = TempDirGuard::create_unique("mobile-d3d")?;
        let opts = inputs(t.path());
        let root = t.path().join("ShaderCache");
        let list = capture(&opts, &root, &t.path().join("work"), false)?;
        assert_eq!((list.requests, list.recipes, list.stages), (3, 2, 3));
        assert_eq!(
            fs::read(root.join(precompiled::RECIPES).join("records.p2m"))?,
            fs::read(t.path().join("source/records.p2m"))?
        );
        let manifest = Manifest::load_strict(&list.manifest)?;
        for e in &manifest.entries {
            let bytes = manifest.input(e)?;
            let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(
                &manifest.root_signature_blob(e.root_signature.unwrap())?,
            )?);
            let stage = e.expected_stage.unwrap();
            let mut options = CompileOptions::default();
            if stage == ShaderStage::Vertex {
                options.compatibility_flags |= dxil_metal::compat::VERTEX_POSITION_INF_TO_NAN;
            } else if stage == ShaderStage::Mesh {
                options = d3d12_metal::metal::pipeline::portable_mesh_options();
            } else if stage == ShaderStage::Fragment {
                let mut blend = dxil_metal::pso_manifest::PortableBlendDesc::default();
                blend.render_target[0].render_target_write_mask = 15;
                options = d3d12_metal::metal::pipeline::portable_pixel_options(
                    &d3d12_metal::metal::pso_manifest::blend_from_portable(blend),
                    &[28],
                    1,
                    u32::MAX,
                )
                .unwrap();
            }
            options.min_gpu_family = GpuFamily::Apple7;
            assert_eq!(
                e.key,
                CompileRequest::new(&bytes, Some(&rs), &options)
                    .stage(stage)
                    .cache_key("")
            );
        }
        for family in [GpuFamily::Apple8, GpuFamily::Apple9] {
            let dst = t.path().join(format!("{family:?}"));
            assert_eq!(manifest.retarget(&dst, family)?, 3);
            for e in Manifest::load_strict(dst)?.entries {
                assert_eq!(e.options.min_gpu_family, family);
                assert!(manifest.entries.iter().all(|old| old.key != e.key));
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires built port-runner and Xcode Metal toolchain"]
    fn native_ios_prewarm_and_verify() -> Result<()> {
        let t = TempDirGuard::create_unique("mobile-air")?;
        let opts = inputs(t.path());
        let game = t.path().join("game.toml");
        fs::write(&game, "name = \"Fixture\"\nexe = \"fixture.exe\"\n")?;
        let root = t.path().join("ShaderCache");
        fs::create_dir_all(&root)?;
        let runner = PathBuf::from(std::env::var_os("PORT_RUNNER").context("set PORT_RUNNER")?);
        let bundle = Input::Capture.prepare(&opts, &game, &root, Some(&runner))?;
        assert_eq!(bundle.bundle.gpu_family, 1007);
        let check = Bundle::verify_for(&root, Platform::Ios)?;
        d3d12_metal::metal::pso_manifest::verify_mobile_stages(&check.bundle)
            .map_err(anyhow::Error::msg)?;
        assert_eq!(check.producers.values().sum::<usize>(), 3);
        Ok(())
    }

    #[test]
    #[ignore = "requires built port-runner and Xcode Metal toolchain"]
    fn native_ios_prewarm_and_verify_vulkan() -> Result<()> {
        use dxil_metal::pso_manifest::{VulkanRecipe, VulkanStageRef};
        let t = TempDirGuard::create_unique("mobile-vk-air")?;
        let src = t.path().join("source");
        let spirv = dxil_metal::spirv_metal::sample_vulkan_compute_spirv();
        let hash = hash128(&spirv);
        write_atomic_once(&blob_path(&src, hash), &spirv).map_err(anyhow::Error::msg)?;
        let recipe = PsoRecipe::Vulkan {
            state: Box::new(VulkanRecipe::Compute {
                compute: VulkanStageRef {
                    spirv_hash: hash,
                    entry: "main".into(),
                    specialization: vec![],
                    optimize: true,
                    flip_y: false,
                    point_size: false,
                },
            }),
        };
        fs::write(
            src.join("records.p2m"),
            encode_framed_payload(&encode_recipe(&recipe)),
        )?;
        let game = t.path().join("game.toml");
        fs::write(&game, "name = \"VkFixture\"\nexe = \"vk.exe\"\n")?;
        let runner = PathBuf::from(std::env::var_os("PORT_RUNNER").context("set PORT_RUNNER")?);
        for (target, platform, label) in [
            (IosTarget::Device, Platform::Ios, "ios"),
            (IosTarget::Simulator, Platform::IosSimulator, "ios-sim"),
        ] {
            let mut opts = IosBundleOptions::new(
                t.path().into(),
                t.path().into(),
                t.path().join(format!("{label}.app")),
            );
            opts.target = target;
            opts.pso_manifest = Some(src.clone());
            assert!(opts.moltenvk.is_none());
            let root = t.path().join(format!("ShaderCache-{label}"));
            fs::create_dir_all(&root)?;
            let bundle = Input::Capture.prepare(&opts, &game, &root, Some(&runner))?;
            assert!(!bundle.bundle.moltenvk);
            assert_eq!(bundle.bundle.gpu_family, 0);
            let check = Bundle::verify_for(&root, platform)?;
            d3d12_metal::metal::pso_manifest::verify_mobile_stages(&check.bundle)
                .map_err(anyhow::Error::msg)?;
            assert_eq!(
                check
                    .producers
                    .get(dxil_metal::ShaderProducer::Naga.as_str()),
                Some(&1)
            );
        }
        Ok(())
    }

    /// `main` writes a constant vec4 to `Position` (vertex) or `Location 0` (fragment).
    fn constant_stage(model: u32) -> Vec<u8> {
        let main = u32::from_le_bytes(*b"main");
        let mut w = vec![0x0723_0203, 0x0001_0300, 0, 12, 0];
        let mut op = |code: u32, args: &[u32]| {
            w.push((args.len() as u32 + 1) << 16 | code);
            w.extend_from_slice(args);
        };
        op(17, &[1]); // Shader
        op(14, &[0, 1]); // Logical GLSL450
        op(15, &[model, 1, main, 0, 9]);
        if model == 4 {
            op(16, &[1, 7]); // OriginUpperLeft
            op(71, &[9, 30, 0]); // Location 0
        } else {
            op(71, &[9, 11, 0]); // BuiltIn Position
        }
        op(19, &[2]);
        op(33, &[3, 2]);
        op(22, &[4, 32]);
        op(23, &[5, 4, 4]);
        op(43, &[4, 6, 1f32.to_bits()]);
        op(44, &[5, 7, 6, 6, 6, 6]);
        op(32, &[8, 3, 5]);
        op(59, &[8, 9, 3]);
        op(54, &[2, 1, 0, 3]);
        op(248, &[10]);
        op(62, &[9, 7]);
        op(253, &[]);
        op(56, &[]);
        w.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    #[test]
    #[ignore = "requires built port-runner and Xcode Metal toolchain"]
    fn native_ios_bundles_vulkan_statistics_when_selected() -> Result<()> {
        use dxil_metal::pso_manifest::{VulkanRecipe, VulkanStageRef};
        let t = TempDirGuard::create_unique("mobile-vk-stats")?;
        let src = t.path().join("source");
        let stage = |model, flip_y| -> Result<VulkanStageRef> {
            let spirv = constant_stage(model);
            let spirv_hash = hash128(&spirv);
            write_atomic_once(&blob_path(&src, spirv_hash), &spirv).map_err(anyhow::Error::msg)?;
            Ok(VulkanStageRef {
                spirv_hash,
                entry: "main".into(),
                specialization: vec![],
                optimize: true,
                flip_y,
                point_size: false,
            })
        };
        let recipe = PsoRecipe::Vulkan {
            state: Box::new(VulkanRecipe::Graphics {
                vertex: stage(0, true)?,
                fragment: Some(stage(4, false)?),
                topology_class: 3,
                sample_count: 1,
                color_formats: vec![37],
                blend: vec![],
                depth_format: 0,
                stencil_format: 0,
                vertex_bindings: vec![],
                vertex_attrs: vec![],
                alpha_to_coverage: false,
                rasterizer_discard: false,
            }),
        };
        fs::write(
            src.join("records.p2m"),
            encode_framed_payload(&encode_recipe(&recipe)),
        )?;
        let runner = PathBuf::from(std::env::var_os("PORT_RUNNER").context("set PORT_RUNNER")?);
        // Two ordinary stages, then also the clipping kernel and the fragment counter.
        for (knobs, artifacts) in [("", 2), ("[knobs]\nPORT_VULKAN_SEALED_STATS = \"1\"\n", 4)] {
            // Sealing binds the game.toml next to the shader cache.
            let app = t.path().join(format!("app-{artifacts}"));
            let root = app.join("ShaderCache");
            fs::create_dir_all(&root)?;
            let game = app.join("game.toml");
            fs::write(&game, format!("name = \"VkStats\"\nexe = \"vk.exe\"\n{knobs}"))?;
            let mut opts =
                IosBundleOptions::new(t.path().into(), t.path().into(), t.path().join("ios.app"));
            opts.target = IosTarget::Device;
            opts.pso_manifest = Some(src.clone());
            Input::Capture.prepare(&opts, &game, &root, Some(&runner))?;
            let check = Bundle::verify_for(&root, Platform::Ios)?;
            assert_eq!(
                check.producers.get(dxil_metal::ShaderProducer::Naga.as_str()),
                Some(&artifacts)
            );
        }
        Ok(())
    }

    fn linked_and_ray_recipes(src: &Path) -> Result<Vec<PsoRecipe>> {
        use dxil_metal::dxbc::{self, Container, ProgramKind};
        use dxil_metal::pso_manifest::ray::{HitGroupDesc, PipelineConfig, RayExport, ShaderConfig};
        use dxil_metal::root_signature::{
            RootParameter, RootParameterKind, RootSignatureVersion,
        };
        let blob = |b: &[u8]| -> Result<u128> {
            let h = hash128(b);
            write_atomic_once(&blob_path(src, h), b).map_err(anyhow::Error::msg)?;
            Ok(h)
        };
        let sign = |b: &[u8]| -> Result<Vec<u8>> {
            let mut v = b.to_vec();
            dxbc::sign_container(&mut v).map_err(anyhow::Error::msg)?;
            Ok(v)
        };
        let mut blend = PortableBlendDesc::default();
        blend.render_target[0].render_target_write_mask = 15;

        // 1. Geometry pipeline (VS + GS + PS).
        let gs_rs = RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![RootParameter {
                visibility: 4,
                kind: RootParameterKind::Constants {
                    shader_register: 1,
                    register_space: 0,
                    num_32bit_values: 1,
                },
            }],
            static_samplers: vec![],
            flags: 1,
        };
        let gs_layout = vec![
            dxil_metal::InputElement {
                semantic_name: "position".into(),
                semantic_index: 0,
                format: 16,
                input_slot: 2,
                aligned_byte_offset: 0,
                input_slot_class: 0,
                instance_data_step_rate: 0,
            },
            dxil_metal::InputElement {
                semantic_name: "TAG".into(),
                semantic_index: 0,
                format: 62,
                input_slot: 2,
                aligned_byte_offset: u32::MAX,
                input_slot_class: 0,
                instance_data_step_rate: 0,
            },
            dxil_metal::InputElement {
                semantic_name: "Shift".into(),
                semantic_index: 0,
                format: 16,
                input_slot: 5,
                aligned_byte_offset: 0,
                input_slot_class: 1,
                instance_data_step_rate: 1,
            },
        ];
        let geom = PsoRecipe::Geometry {
            rs_hash: blob(&gs_rs.to_rts0())?,
            vs_hash: blob(include_bytes!("../../../dxil-metal/tests/fixtures/geometry/VS.dxil"))?,
            gs_hash: blob(include_bytes!(
                "../../../dxil-metal/tests/fixtures/geometry/Triangles.dxil"
            ))?,
            ps_hash: Some(blob(include_bytes!(
                "../../../dxil-metal/tests/fixtures/geometry/Color.dxil"
            ))?),
            blend,
            sample_mask: u32::MAX,
            input_layout: gs_layout,
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: vec![28],
            dsv_format: 0,
            sample_count: 1,
            immut_opt: false,
            pso_opt_v2: false,
        };

        // 2. Tessellation pipeline (VS + HS + DS + PS).
        let t_vs = sign(include_bytes!("../../../d3d12-metal/tests/fixtures/tess_tri.vs.dxil"))?;
        let t_hs = sign(include_bytes!("../../../d3d12-metal/tests/fixtures/tess_tri.hs.dxil"))?;
        let t_ds = sign(include_bytes!("../../../d3d12-metal/tests/fixtures/tess_tri.ds.dxil"))?;
        let t_ps = sign(include_bytes!("../../../d3d12-metal/tests/fixtures/tess_color.ps.dxil"))?;
        let t_rs = RootSignatureDesc::from_blob(&t_vs)?;
        let tess_layout = vec![
            dxil_metal::InputElement {
                semantic_name: "POSITION".into(),
                semantic_index: 0,
                format: 2,
                input_slot: 0,
                aligned_byte_offset: 0,
                input_slot_class: 0,
                instance_data_step_rate: 0,
            },
            dxil_metal::InputElement {
                semantic_name: "COLOR".into(),
                semantic_index: 0,
                format: 2,
                input_slot: 0,
                aligned_byte_offset: 16,
                input_slot_class: 0,
                instance_data_step_rate: 0,
            },
        ];
        let tess = PsoRecipe::Tessellation {
            rs_hash: blob(&t_rs.to_rts0())?,
            vs_hash: blob(&t_vs)?,
            hs_hash: blob(&t_hs)?,
            ds_hash: blob(&t_ds)?,
            gs_hash: None,
            ps_hash: Some(blob(&t_ps)?),
            blend,
            sample_mask: u32::MAX,
            input_layout: tess_layout,
            strip_cut: 0,
            topology_type: 4, // PATCH
            rtv_formats: vec![28],
            dsv_format: 0,
            sample_count: 1,
            immut_opt: false,
            pso_opt_v2: false,
        };

        // 3. DXR Raytracing pipeline (native single-dispatch kernel).
        let rt_lib = include_bytes!("../../../d3d12-metal/tests/fixtures/dispatch_rays.lib.dxil");
        let rt_lib_hash = blob(rt_lib)?;
        let rt_rs = Container::parse(rt_lib)?
            .library_global_root_signature()?
            .context("dispatch_rays fixture missing embedded global root")?
            .to_vec();
        let mut exports = std::collections::BTreeMap::new();
        exports.insert(
            "RayGenMain".into(),
            RayExport {
                kind: ProgramKind::RayGeneration,
                target_name: "RayGenMain".into(),
                dxil_hash: rt_lib_hash,
            },
        );
        exports.insert(
            "MissMain".into(),
            RayExport {
                kind: ProgramKind::Miss,
                target_name: "MissMain".into(),
                dxil_hash: rt_lib_hash,
            },
        );
        exports.insert(
            "ClosestHitMain".into(),
            RayExport {
                kind: ProgramKind::ClosestHit,
                target_name: "ClosestHitMain".into(),
                dxil_hash: rt_lib_hash,
            },
        );
        let mut hit_groups = std::collections::BTreeMap::new();
        hit_groups.insert(
            "HitMain".into(),
            HitGroupDesc {
                export: "HitMain".into(),
                hit_group_type: 0,
                any_hit: None,
                closest_hit: Some("ClosestHitMain".into()),
                intersection: None,
            },
        );
        let ray = PsoRecipe::Raytracing {
            state: Box::new(RayStateRecipe {
                ty: 3, // STATE_OBJECT_TYPE_RAYTRACING_PIPELINE
                shader_config: Some(ShaderConfig {
                    MaxPayloadSizeInBytes: 32,
                    MaxAttributeSizeInBytes: 8,
                }),
                pipeline_config: Some(PipelineConfig {
                    MaxTraceRecursionDepth: 1,
                    Flags: 0,
                }),
                global_rs: Some(blob(&rt_rs)?),
                exports,
                hit_groups,
                ..Default::default()
            }),
        };
        Ok(vec![geom, tess, ray])
    }

    #[test]
    fn geometry_tessellation_and_raytracing_capture_for_ios() -> Result<()> {
        let t = TempDirGuard::create_unique("mobile-linked-rt")?;
        let src = t.path().join("source");
        let recipes = linked_and_ray_recipes(&src)?;
        let records: Vec<u8> = recipes
            .iter()
            .flat_map(|r| encode_framed_payload(&encode_recipe(r)))
            .collect();
        fs::write(src.join("records.p2m"), records)?;
        let mut opts = IosBundleOptions::new(t.path().into(), t.path().into(), t.path().join("u"));
        opts.pso_manifest = Some(src);
        opts.gpu_family = Some(GpuFamily::Apple7);
        let list = capture(&opts, &t.path().join("out"), &t.path().join("work"), false)?;
        assert_eq!(list.recipes, 3);
        assert_eq!(list.ray_recipes, 1);
        assert!(list.ray_manifest.is_some());
        // 3 geometry stages + 4 tessellation stages = 7 standalone Direct3D stage requests.
        assert_eq!(list.stages, 7);
        assert_eq!(list.requests, 7);
        Ok(())
    }

    #[test]
    #[ignore = "needs PORT_RUNNER and Xcode Metal tools"]
    fn native_ios_prewarm_and_verify_d3d12_linked_and_raytracing() -> Result<()> {
        let t = TempDirGuard::create_unique("mobile-linked-rt-seal")?;
        let src = t.path().join("source");
        let recipes = linked_and_ray_recipes(&src)?;
        let records: Vec<u8> = recipes
            .iter()
            .flat_map(|r| encode_framed_payload(&encode_recipe(r)))
            .collect();
        fs::write(src.join("records.p2m"), records)?;
        let game = t.path().join("game.toml");
        fs::write(&game, "name = \"DxLinkedFixture\"\nexe = \"dx.exe\"\n")?;
        let runner = PathBuf::from(std::env::var_os("PORT_RUNNER").context("set PORT_RUNNER")?);
        for (target, platform, label) in [
            (IosTarget::Device, Platform::Ios, "ios"),
            (IosTarget::Simulator, Platform::IosSimulator, "ios-sim"),
        ] {
            let mut opts = IosBundleOptions::new(
                t.path().into(),
                t.path().into(),
                t.path().join(format!("{label}.app")),
            );
            opts.target = target;
            opts.pso_manifest = Some(src.clone());
            opts.gpu_family = Some(GpuFamily::Apple7);
            let root = t.path().join(format!("ShaderCache-{label}"));
            fs::create_dir_all(&root)?;
            let bundle = Input::Capture.prepare(&opts, &game, &root, Some(&runner))?;
            assert_eq!(bundle.bundle.gpu_family, GpuFamily::Apple7 as u32);
            let check = Bundle::verify_for(&root, platform)?;
            d3d12_metal::metal::pso_manifest::verify_mobile_stages(&check.bundle)
                .map_err(anyhow::Error::msg)?;
            assert_eq!(
                check
                    .producers
                    .get(dxil_metal::ShaderProducer::NativeDxil.as_str()),
                Some(&8),
                "expected 3 GS + 4 Tess + 1 DXR dispatch native libraries"
            );
        }
        Ok(())
    }

    #[test]
    fn incompatible_requests_are_reported_together() -> Result<()> {
        let tmp = TempDirGuard::create_unique("mobile-reasons")?;
        let mut opts = inputs(tmp.path());
        let ray = PsoRecipe::Raytracing {
            state: Box::new(RayStateRecipe {
                ty: 3,
                ..Default::default()
            }),
        };
        fs::write(
            tmp.path().join("source/records.p2m"),
            encode_framed_payload(&encode_recipe(&ray)),
        )?;
        let dir = tmp.path().join("manifest");
        let mut options = CompileOptions::default();
        options.stage_in_mode = dxil_metal::StageInMode::SeparateFunction;
        ManifestWriter::open(&dir)?.record(&CompileRequest::new(b"input", None, &options))?;
        opts.shader_manifest = Some(dir);
        let err = capture(&opts, &tmp.path().join("out"), tmp.path(), false)
            .err()
            .unwrap()
            .to_string();
        assert!(
            err.contains("Raytracing")
                && err.contains("SeparateFunction")
                && err.contains("sample_hashes"),
            "{err}"
        );
        opts.shader_manifest = None;
        opts.pso_manifest = None;
        opts.bundle_shader_cache_from = Some(tmp.path().into());
        let err = resolve(&opts, &GameManifest::parse(""))
            .err()
            .unwrap()
            .to_string();
        assert!(
            err.contains("macosx27.0.0") || err.contains("loose shader cache"),
            "{err}"
        );
        Ok(())
    }
}
