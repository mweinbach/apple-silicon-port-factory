//! Build the portable part of an SM1–3 capture for an explicit Apple SDK.
//! No Metal device, app signing, archive compiler or destination OS is needed.
use super::{export_portable_pso_bundle, JsonObj, JsonValue, PsoPrewarmOptions};
use crate::bundle_common::TempDirGuard;
use anyhow::{bail, ensure, Context, Result};
use dxil_metal::{
    manifest::{Manifest, ManifestKind},
    native, native_sm13, precompiled,
    pso_manifest::{PortablePsoManifest, PsoRecipe},
    spirv_metal::MetalTarget,
    CompiledShader, CompilerPolicy, ShaderPipeline,
};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Debug)]
pub struct Export {
    pub root: PathBuf,
    pub namespace: String,
    pub target: MetalTarget,
    pub recipes: usize,
    pub standalone: usize,
    pub libraries: usize,
}

impl Export {
    pub fn to_json_data(&self) -> JsonValue {
        JsonObj::new()
            .str("root", self.root.display().to_string())
            .str("namespace", &self.namespace)
            .str("platform", format!("{:?}", self.target.platform))
            .str(
                "minimum_os",
                format!("{}.{}", self.target.min_os.0, self.target.min_os.1),
            )
            .usize("recipes", self.recipes)
            .usize("standalone", self.standalone)
            .usize("libraries", self.libraries)
            .bool("device_verified", false)
            .bool("sealed", false)
            .build()
    }
}

/// Only explicit capture directories are accepted. In particular, do not mix
/// in another game's defaults or infer a cross-target library from a host PSO.
pub fn run(opts: &PsoPrewarmOptions) -> Result<Export> {
    ensure!(
        opts.manifest_path.is_none() && opts.game_dir.is_none() && opts.shader_cache_dir.is_none()
            && opts.pso_cache_dir.is_none() && opts.runner_override.is_none()
            && opts.jobs.is_none() && !opts.verify && !opts.verify_only
            && !opts.inspect_only && !opts.verify_blob_hashes,
        "--sm13-libraries-only takes explicit --pso-manifest and/or --shader-manifest directories, --export-bundle DIR and optional --json"
    );
    let dst = opts
        .export_bundle_dir
        .as_deref()
        .context("--sm13-libraries-only requires --export-bundle DIR")?;
    export(
        &opts.pso_manifest_dirs,
        opts.shader_manifest_dir.as_deref(),
        dst,
    )
}

/// Publish only after a strict read from the new directory. Existing content is
/// never mixed with a new target or overwritten. An optional standalone manifest
/// preserves Create*Shader calls that did not result in a draw.
pub fn export(pso: &[PathBuf], standalone: Option<&Path>, dst: &Path) -> Result<Export> {
    ensure!(
        !pso.is_empty() || standalone.is_some(),
        "supply --pso-manifest or --shader-manifest"
    );
    ensure!(
        dst.extension().is_none_or(|e| e != "app"),
        "--sm13-libraries-only exports to a separate ShaderCache directory"
    );
    // Check the final location before creating even a temporary directory.
    precompiled::ensure_unsealed_destination(dst)?;
    if dst.try_exists()? {
        ensure!(
            dst.symlink_metadata()?.is_dir() && fs::read_dir(dst)?.next().is_none(),
            "{} must be absent or empty",
            dst.display()
        );
    }
    let mut recipes = HashSet::new();
    for dir in pso {
        let m = PortablePsoManifest::load(dir).map_err(anyhow::Error::msg)?;
        ensure!(
            m.clean_tail,
            "{} has a torn or corrupt records.p2m",
            dir.display()
        );
        for e in m.entries {
            ensure!(
                matches!(e.recipe, PsoRecipe::Sm13 { .. }),
                "{} contains a {} recipe. Only SM1–3 captures are supported by --sm13-libraries-only",
                dir.display(), e.recipe.kind_name()
            );
            recipes.insert(e.key);
        }
    }
    let mut requests = HashSet::new();
    if let Some(dir) = standalone {
        for e in Manifest::load_strict(dir)?.entries {
            ensure!(
                matches!(e.kind, ManifestKind::Sm13 { .. }),
                "{} contains a non-SM1–3 shader",
                dir.display()
            );
            requests.insert(e.key);
        }
    }
    ensure!(
        !recipes.is_empty() || !requests.is_empty(),
        "empty SM1–3 capture"
    );
    ensure!(
        !ShaderPipeline::requires_precompiled(),
        "SM1–3 export requires a build host with shader compilation enabled"
    );
    if std::env::var_os("PORT_SHADER_COMPILER").is_some() {
        ensure!(
            CompilerPolicy::from_env()? == CompilerPolicy::Native,
            "--sm13-libraries-only uses PORT_SHADER_COMPILER=native"
        );
    }
    let target = native::native_target()?;

    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = parent.join(format!(
        ".sm13-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&tmp)?;
    let tmp = TempDirGuard::new(tmp);
    let root = tmp.path().join("ShaderCache");
    let copied = export_portable_pso_bundle(pso, standalone, &root)?;
    ensure!(
        copied.recipes_skipped_missing_blobs == 0 && copied.recipes_written == recipes.len(),
        "incomplete SM1–3 capture, {} recipe(s) have missing or damaged blobs",
        copied.recipes_skipped_missing_blobs
    );
    let pairs =
        PortablePsoManifest::load(root.join(precompiled::RECIPES)).map_err(anyhow::Error::msg)?;
    ensure!(
        pairs.clean_tail && pairs.entries.iter().map(|e| e.key).collect::<HashSet<_>>() == recipes,
        "exported SM1–3 recipe set differs"
    );
    let stages = standalone
        .map(|_| Manifest::load_strict(root.join("manifest")))
        .transpose()?;
    ensure!(
        stages
            .iter()
            .flat_map(|m| m.entries.iter().map(|e| e.key))
            .collect::<HashSet<_>>()
            == requests,
        "exported SM1–3 request set differs"
    );

    let pipe = ShaderPipeline::for_native_export(&root)?;
    let ns = pipe.converter_fingerprint();
    let mut libraries = HashSet::new();
    let mut check = |built: &CompiledShader, saved: &CompiledShader| -> Result<()> {
        let meta = saved.sm13_metadata()?;
        ensure!(
            built == saved
                && meta
                    .build
                    .as_ref()
                    .is_some_and(|b| b.target == target && b.namespace == ns),
            "exported SM1–3 library {:032x} differs from the requested build",
            built.key
        );
        libraries.insert(saved.key);
        Ok(())
    };
    for e in &pairs.entries {
        let PsoRecipe::Sm13 { state } = &e.recipe else {
            bail!("unexpected non-SM1–3 pair")
        };
        let build = state
            .prepare(&pipe, |h| pairs.read_blob(h))
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("building SM1–3 pair {:032x}", e.key))?;
        let saved = state
            .read(&root, ns, |h| pairs.read_blob(h))
            .map_err(anyhow::Error::msg)?;
        for (a, b) in build.iter().zip(saved.iter()) {
            check(a, b)?;
        }
    }
    if let Some(m) = stages {
        for e in &m.entries {
            let ManifestKind::Sm13 { optimize } = e.kind else {
                bail!("unexpected non-SM1–3 request")
            };
            let bytes = m.input(e)?;
            let build = e.compile_portable(&pipe, &bytes)?;
            let saved = native_sm13::read_artifact(
                &root,
                ns,
                &bytes,
                e.expected_stage.context("missing SM1–3 stage")?,
                optimize,
            )?;
            check(&build, &saved)?;
        }
    }
    fs::rename(&root, dst).with_context(|| format!("publishing {}", dst.display()))?;
    Ok(Export {
        root: dst.to_owned(),
        namespace: ns.to_owned(),
        target,
        recipes: recipes.len(),
        standalone: requests.len(),
        libraries: libraries.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dxil_metal::pso_manifest::{
        encode_framed_payload, encode_recipe, sm13::StageRequest, Sm13Recipe, RECORDS_FILE,
    };

    #[test]
    #[ignore = "requires Xcode Metal tools for PORT_SHADER_TARGET"]
    fn export_recipes_with_or_without_unpaired_requests() {
        use dxil_metal::{
            hash::hash128,
            manifest::ManifestWriter,
            pso_manifest::{blob_path, sm13::VertexFetch, write_atomic_once},
            ShaderStage,
        };
        let tmp = TempDirGuard::create_unique("sm13-export").unwrap();
        let src = tmp.path().join("capture");
        let stages = tmp.path().join("requests");
        let bytes = |words: [u32; 5]| {
            words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>()
        };
        let vs = bytes([0xfffe0101, 1, 0xc00f0000, 0x90e40002, 0xffff]);
        let ps = bytes([0xffff0101, 1, 0x800f0000, 0xa0e40003, 0xffff]);
        for input in [&vs, &ps] {
            write_atomic_once(&blob_path(&src, hash128(input)), input).unwrap();
        }
        let state = Sm13Recipe {
            vs: StageRequest {
                hash: hash128(&vs),
                optimize: true,
            },
            ps: StageRequest {
                hash: hash128(&ps),
                optimize: true,
            },
            attributes: vec![VertexFetch {
                register: 2,
                stream: 1,
                offset: 0,
                format: 1,
                stride: 8,
            }],
            target_format: 21,
            write_mask: 15,
            blend: None,
        };
        fs::write(
            src.join(RECORDS_FILE),
            encode_framed_payload(&state.payload()),
        )
        .unwrap();
        ManifestWriter::open(&stages)
            .unwrap()
            .record_sm13(&ps, ShaderStage::Fragment, false)
            .unwrap();
        let mut namespace = None;
        for (name, include) in [("pair", false), ("all", true)] {
            let dst = tmp.path().join(name);
            let report = export(
                std::slice::from_ref(&src),
                include.then_some(stages.as_path()),
                &dst,
            )
            .unwrap();
            assert_eq!(report.recipes, 1);
            assert_eq!(report.standalone, usize::from(include));
            assert_eq!(report.libraries, 2 + usize::from(include));
            assert_eq!(dst.join("manifest").exists(), include);
            assert_eq!(
                namespace.get_or_insert(report.namespace.clone()),
                &report.namespace
            );
            let pairs = PortablePsoManifest::load(dst.join(precompiled::RECIPES)).unwrap();
            let [v, p] = state
                .read(&dst, &report.namespace, |h| pairs.read_blob(h))
                .unwrap();
            for s in [v, p] {
                assert_eq!(
                    s.sm13_metadata().unwrap().build.as_ref().unwrap().target,
                    report.target
                );
            }
            assert_eq!(
                native_sm13::read_artifact(
                    &dst,
                    &report.namespace,
                    &ps,
                    ShaderStage::Fragment,
                    false
                )
                .is_ok(),
                include
            );
        }
        let dst = tmp.path().join("standalone");
        fs::create_dir(&dst).unwrap();
        let report = export(&[], Some(&stages), &dst).unwrap();
        assert_eq!(
            (report.recipes, report.standalone, report.libraries),
            (0, 1, 1)
        );
        assert_eq!(Some(&report.namespace), namespace.as_ref());
        native_sm13::read_artifact(&dst, &report.namespace, &ps, ShaderStage::Fragment, false)
            .unwrap();
        assert!(native_sm13::read_artifact(
            &dst,
            &report.namespace,
            &vs,
            ShaderStage::Vertex,
            true
        )
        .is_err());
    }

    #[test]
    fn refuses_partial_or_mixed_captures_before_discovering_tools() {
        let temp = TempDirGuard::create_unique("sm13-negative").unwrap();
        let dir = temp.path().join("capture");
        fs::create_dir(&dir).unwrap();
        let out = temp.path().join("out");
        let request = StageRequest {
            hash: 1,
            optimize: true,
        };
        let missing = PsoRecipe::Sm13 {
            state: Box::new(Sm13Recipe {
                vs: request,
                ps: request,
                attributes: vec![],
                target_format: 21,
                write_mask: 15,
                blend: None,
            }),
        };
        let other = PsoRecipe::Compute {
            rs_hash: 0,
            cs_hash: 1,
            pin_tg: false,
            immut_opt: false,
        };
        for (bytes, message) in [
            (vec![], "empty"),
            (vec![1], "torn"),
            (encode_framed_payload(&encode_recipe(&other)), "compute"),
            (encode_framed_payload(&encode_recipe(&missing)), "missing"),
        ] {
            fs::write(dir.join(RECORDS_FILE), bytes).unwrap();
            let err = export(std::slice::from_ref(&dir), None, &out)
                .unwrap_err()
                .to_string();
            assert!(err.contains(message), "{err}");
            assert!(!out.exists());
        }
        fs::create_dir(&out).unwrap();
        fs::write(out.join("keep"), b"old").unwrap();
        assert!(export(&[dir], None, &out)
            .unwrap_err()
            .to_string()
            .contains("absent or empty"));
        assert_eq!(fs::read(out.join("keep")).unwrap(), b"old");
    }

    #[test]
    fn refuses_to_stage_inside_a_sealed_package() {
        let temp = TempDirGuard::create_unique("sm13-sealed").unwrap();
        fs::write(temp.path().join(precompiled::INDEX), b"sealed").unwrap();
        let dst = temp.path().join("nested/export");
        let err = export(&[temp.path().join("input")], None, &dst).unwrap_err();
        assert!(err.to_string().contains("sealed shader bundle"), "{err}");
        assert!(!temp.path().join("nested").exists());
    }
}
